#!/usr/bin/env python3
"""c2rs.py - mechanical translator from Ghidra's C decompile dialect to Rust over `Mem`.
Tooling, not port code.

Usage: c2rs.py <func.c> [options] > out.rs
  --name RUSTNAME            name of the generated fn (default f_<addr>)
  --global NAME=TYPE         C type of a global as THIS function's decompile treats it (e.g. 0x4efac0='short *');
                             default: `int` (a 32-bit value; pointers held as ints)
  --calls FILE               call table (Python dict literal): 'FUN_x': ('rust template with {0},{1}..', [param ctypes],
                             'return ctype' or None)
  --scratch BASE             address of the scratch block for locals whose address is taken (default SCRATCH const)
  --signature 'ctype,ctype'  override parameter C types (default: as declared)
  --x87-ext 1                float10 values as a2m_x87::X80 under the port's control word crate::x87::CW (see the
                             --x87-ext block above Gen); default off
  --exit-hook 1              the game's exit hook (crate::mem::exit_at, registered with set_exit_hook) once per call
                             on every exit path, with the return value as a word; opt-in per function; default off
                             (output unchanged); hard error for a non-f_XXXXXXXX name or an x87-extended/struct return
  --fpu24 1                  the function runs with the x87 at 24-bit precision (control word 0x007f): + - * / of
                             float / double values go through a2m_x87::fast::add24 .. div24 (SQRT: add the call table
                             c2rs_calls/fpu24.py after crt.py); with --x87-ext the float10 values stay X80 operations
                             under the port's control word, which must then be the 24-bit one. Default off (f64)
  --ftree FILE               the float operator tree of this function (tools/decompile/ghidra/FloatOpTree.java):
                             chains of float + - and * / are built in the original's order; without it they are
                             read left to right as printed (the decompiler's printer drops their parentheses)

Semantics (C on 32-bit x86, as MSVC 6 compiled it):
- integer promotion: char/short/byte/ushort operands become int (sign- or zero-extended) before arithmetic;
- usual arithmetic conversions: if either operand is a 32-bit unsigned, both are unsigned;
- + - * wrap; / and % truncate toward zero (division by 0 gives 0: the original would trap - not modelled);
- << masks the count to 5 bits (x86); >> is arithmetic on int, logical on uint;
- comparison and logical operators give int 0/1; conversion to a narrower type truncates;
- pointer + n scales n by the pointee size; *(T *)E reads/writes memory of type T at address E;
- Ghidra subpieces x._O_L_ select L bytes at byte offset O; CONCATnm builds a value from parts.
Control flow is translated 1:1 (if/while/do/for/break/continue/return); gotos are rejected (remove them in the input
first). Extensions in the input: a loop may carry a label `'name: do {` / `'name: while` and `break 'name;`.
"""
import copy, hashlib
import re, sys, ast, struct
# the decompile's dec2 (RENOWHERE_DECOMP: build_game.py keeps the decompile in its cache)
import os as _os
DEC2 = _os.path.join(_os.environ.get('RENOWHERE_DECOMP', '../decomp'), 'dec2')
sys.path.insert(0, _os.path.join(_os.path.dirname(_os.path.abspath(__file__)), '..')); import genio   # path labels, LF output (a2m tools/genio.py)
sys.stdout.reconfigure(newline='\n', encoding='utf-8')   # LF output on every OS (Windows translates to CRLF)

VERSION = 'c2rs 0.1'

# ---------------- types ----------------
class T:
    """a C type: kind 'int' (size, signed), 'ptr' (to T), 'void', 'bool' (C int 0/1 from a comparison)"""
    def __init__(s, kind, size=4, signed=True, to=None, fields=None, name=None):
        s.kind, s.size, s.signed, s.to = kind, size, signed, to
        s.fields, s.name = fields, name   # kind 'struct': {field: (byte offset, T)} (a2m 2026-12-05, Win32 struct locals)
    def __repr__(s):
        return {'int': lambda: ('i' if s.signed else 'u') + str(8 * s.size), 'ptr': lambda: '*' + repr(s.to),
                'void': lambda: 'void', 'bool': lambda: 'bool', 'float': lambda: 'f' + str(8 * s.size),
                'struct': lambda: 'struct ' + str(s.name)}[s.kind]()
    def rust(s):
        # C float / double values are computed as f64 (x87 at 53-bit precision, control word 0x027f, STATE_CAPTURE.md);
        # rounding to f32 happens only when a float is stored to memory (read_lv / write_lv)
        if s.kind == 'float': return 'a2m_x87::X80' if s.size == 10 else 'f64'   # size 10: float10 under --x87-ext
        if s.kind == 'ptr': return 'u32'
        if s.kind == 'bool': return 'bool'
        if s.kind == 'void': return '()'
        return ('i' if s.signed else 'u') + str(8 * s.size)
    def is_int(s): return s.kind in ('int', 'bool')
    def elem_size(s): return 1 if s.to is None or s.to.kind == 'void' else (4 if s.to.kind == 'ptr' else s.to.size)

I32, U32, I16, U16, I8, U8 = T('int', 4, True), T('int', 4, False), T('int', 2, True), T('int', 2, False), T('int', 1, True), T('int', 1, False)
BOOL, VOID = T('bool'), T('void')
BASE = {'size_t': U32, 'LANGID': U16, 'int': I32, 'uint': U32, 'long': I32, 'ulong': U32, 'DWORD': U32, 'undefined4': U32, 'short': I16, 'ushort': U16,
        'undefined2': U16, 'char': I8, 'byte': U8, 'uchar': U8, 'undefined1': U8, 'undefined': U8, 'bool': U8, 'BOOL': I32,
        'void': VOID, 'code': VOID, 'int3': I32, 'uint3': U32,
        'undefined3': U32, 'undefined8': T('int', 8, False),   # 8 raw bytes; doubles in a given function via --localtypes
        'longlong': T('int', 8, True), 'ulonglong': T('int', 8, False),
        'float': T('float', 4), 'double': T('float', 8), 'float10': T('float', 8),
        # Win32 typedefs (2026-11-24, the level loader 0x42e7a0 and its closure); handles are opaque 32-bit values
        'CHAR': I8, 'UCHAR': U8, 'BYTE': U8, 'WORD': U16, 'UINT': U32, 'ULONG': U32, 'LONG': I32, 'INT': I32,
        'HANDLE': U32, 'HWND': U32, 'HMODULE': U32, 'HINSTANCE': U32, 'HDC': U32, 'HFILE': I32, 'LPARAM': I32,
        'WPARAM': U32, 'LRESULT': I32, 'SIZE_T': U32,
        'DWORD': U32, 'LSTATUS': I32, 'HKEY': U32, 'HGLRC': U32, 'HGDIOBJ': U32, 'HFONT': U32, 'HBITMAP': U32,   # (a2m 2026-12-05, reGranwich init)
        'LARGE_INTEGER': T('int', 8, True)}   # (a2m 2026-12-04, reGranwich: QPC users; only code that failed before changes)
# Win32 names seen in other games' decompiles (a2m 2026-12-06, additive: only code that failed before changes)
for _n, _t in (('DWORD_PTR', U32), ('UINT_PTR', U32), ('ULONG_PTR', U32), ('WCHAR', U16)):
    BASE.setdefault(_n, _t)
for _n, _to in (('LPCVOID', VOID), ('PVOID', VOID), ('LPWORD', U16), ('LPWSTR', U16), ('LPCWSTR', U16)):
    BASE.setdefault(_n, T('ptr', to=_to))
BASE['LPBYTE'] = T('ptr', to=U8); BASE['LPSECURITY_ATTRIBUTES'] = T('ptr', to=VOID); BASE['PHKEY'] = T('ptr', to=U32); BASE['LPDWORD'] = T('ptr', to=U32); BASE['LPSTR'] = T('ptr', to=I8); BASE['LPCSTR'] = T('ptr', to=I8); BASE['LPVOID'] = T('ptr', to=VOID)


def disasm(exe, start, stop):
    """objdump -d -M intel of [start, stop) in GNU objdump's format. C2RS_OBJDUMP names the tool (default objdump); an
    llvm-objdump is normalised to GNU's format (tools/objdump_compat.py)."""
    import os, subprocess
    tool = os.environ.get('C2RS_OBJDUMP', 'objdump')
    out = subprocess.run([tool, '-d', '-M', 'intel', '--start-address=0x%x' % start, '--stop-address=0x%x' % stop, exe],
                         capture_output=True, text=True, check=True).stdout
    if 'llvm' in os.path.basename(tool).lower():
        sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
        sys.path.insert(0, _os.path.dirname(_os.path.abspath(__file__)))   # the embeddable Python adds no script folder
        import objdump_compat
        out = objdump_compat.gnu_text(out)
    return out

def fn_disasm(exe, func_addr, dec_dir):
    """disasm of one function: from its entry to the next function of the decompile. C2RS_ADDRMAP = an edition name
    (tools/edition.py): the decompile has US addresses, the exe that edition's; the range is the edition's (only data
    operands are read from the listing, and data addresses are the same in every edition)."""
    import os, glob
    starts = sorted(int(os.path.basename(f)[:8], 16) for f in glob.glob(dec_dir + '/*.c') if re.match(r'[0-9a-f]{8}\.c$', os.path.basename(f)))
    ed = os.environ.get('C2RS_ADDRMAP')
    if ed:
        sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
        import edition
        m = _EDMAP.setdefault(ed, edition.AddrMap(ed))
        nu = min([a for a in starts if a > func_addr] or [func_addr + 0x4000])
        s, e = m.us2ed(func_addr), m.us2ed(nu)
        if e is not None and e - s == nu - func_addr:
            return disasm(exe, s, e)   # the same bytes as the US range (code the editions share): the same listing
        starts = sorted(x for x in (m.us2ed(a) for a in starts) if x is not None)
        func_addr = s
    nxt = min([a for a in starts if a > func_addr] or [func_addr + 0x4000])
    return disasm(exe, func_addr, nxt)

_EDMAP = {}


def parse_ctype(s):
    s = s.strip(); stars = s.count('*'); base = s.replace('*', '').strip()
    t = BASE.get(base)
    if t is None: raise SyntaxError('unknown C type ' + s)
    for _ in range(stars): t = T('ptr', to=t)
    return t

# ---------------- lexer ----------------
TOK = re.compile(r"""\s*(?:
  (?P<cmt>/\*.*?\*/|//[^\n]*) |
  (?P<fnum>\d+\.\d*(?:[eE][-+]?\d+)?|\d+[eE][-+]?\d+) |
  (?P<num>0x[0-9a-fA-F]+[uUlL]*|\d+[uUlL]*) |
  (?P<chr>'(?:\\x[0-9a-fA-F]+|\\.|[^'\\])') |
  (?P<lbl>'[A-Za-z_]\w*) |
  (?P<id>[A-Za-z_]\w*) |
  (?P<op><<=|>>=|->|\+\+|--|<<|>>|<=|>=|==|!=|&&|\|\||\+=|-=|\*=|/=|%=|&=|\|=|\^=|[-+*/%&|^~!<>=?:;,.(){}\[\]])
)""", re.S | re.X)

REL_OPS = ('<', '>', '<=', '>=', '==', '!=')


class PieceName(str):
    """the `_N_M_` field of a sub-piece token `name._N_M_` with its position: `ln` the physical line, `rank` its index
    among the piece tokens of that line (--sf-piece; site facts v5 family piece, SITE-FACTS.md)"""
    ln = rank = None


class ShiftOp(str):
    """a `>>` / `>>=` operator of the parsed source with its position: `ln` the physical line, `rank` its index among
    the shift tokens of that line, `sl` the line of its statement (--site-facts; SITE-FACTS.md)"""
    ln = rank = sl = None


class GlobalTok(str):
    """a `DAT_x` / `_DAT_x` token with its position `site` = (address, physical line, rank among the tokens of that
    global on the line): the key of its site facts v6 width row (--width-facts)"""
    site = None


class SiteReject(SyntaxError):
    """--site-facts: the function is rejected; `reason` is one of the spec's reasons (SITE-FACTS.md, rule 8)"""
    def __init__(s, reason, msg):
        SyntaxError.__init__(s, 'site facts (%s): %s' % (reason, msg)); s.reason = reason


class RelOp(str):
    """a relational operator of the parsed source with its ordinal among the source's relational operators (`idx`; None
    for code c2rs builds itself): compares and formats as the plain operator"""
    idx = None


FSYMS = ('+', '-', '*', '/', '+=', '-=', '*=', '/=')
class SymOp(str):
    """an arithmetic operator of the parsed source with its ordinal among the source's symbol tokens (+ - * / and
    their assignment forms, every such token: unary minus, pointer stars and casts included): `sidx`. The float
    operator tree (--ftree, tools/decompile/ghidra/FloatOpTree.java) is keyed by that ordinal."""
    sidx = None

def read_ftree(path, src, toks, raw=None):
    """The float operator tree of the function in `src`: {ordinal: (kind, left ordinal | None, right ordinal | None)}.
    Refused (SyntaxError) unless it was made from exactly this text and its symbol tokens are this source's.
    `raw`: the file's own text when `src` is c2rs's rewrite of it (merged locals, signed CONCATs): the tree's hash is
    the file's, and the rewrite must have left every line's symbol tokens as they were (a2m 2026-12-07)."""
    import hashlib
    rows = [l.split('\t') for l in open(path).read().split('\n') if l]
    if rows[0][0] != 'text' or rows[0][1] != hashlib.sha256((src if raw is None else raw).encode('utf-8')).hexdigest():
        raise SyntaxError('--ftree: made from another text than this input (hash differs)')
    if raw is not None and raw != src:
        per = lambda tk: [(ln, v) for k, v, ln in tk if k == 'op' and v in FSYMS]
        if per(lex(raw)) != per(toks): raise SyntaxError('--ftree: a text rewrite before parsing changed the symbol tokens of a line')
    mine = [v for k, v, _ in toks if k == 'op' and v in FSYMS]
    theirs = [r[1] for r in rows[2:]]
    if mine != theirs: raise SyntaxError('--ftree: symbol tokens do not pair (%d here, %d in the tree file)' % (len(mine), len(theirs)))
    num = lambda x: None if x == '-' else int(x)
    return {int(r[0]): (r[2], num(r[3]), num(r[4])) for r in rows[2:] if r[2] != '-'}

def reassoc(x, ft, notes):
    """Rebuilds every chain of float + - (or * /) operators in the order the original computes it (the tree file),
    instead of the left-to-right reading of text whose parentheses the decompiler's printer dropped."""
    if isinstance(x, list): return [reassoc(y, ft, notes) for y in x]
    if not isinstance(x, tuple): return x
    def cls(op): return 0 if op in ('+', '-') else 1 if op in ('*', '/') else None
    def isf(n): return isinstance(n, tuple) and len(n) == 4 and n[0] == 'bin' and isinstance(n[1], SymOp) and n[1].sidx in ft and cls(n[1]) is not None
    if not isf(x): return tuple(reassoc(y, ft, notes) for y in x)
    c = cls(x[1]); ops, args = [], []
    def flat(n):
        if isf(n) and cls(n[1]) == c: flat(n[2]); ops.append(n[1]); flat(n[3])
        else: args.append(reassoc(n, ft, notes))
    flat(x)
    idx = [o.sidx for o in ops]; pos = {k: i for i, k in enumerate(idx)}
    def build(lo, hi):   # operators lo..hi-1 over operands lo..hi
        if lo == hi: return args[lo]
        kids = set()
        for i in range(lo, hi):
            for ch in ft[idx[i]][1:]:
                if ch in pos and lo <= pos[ch] < hi: kids.add(pos[ch])
        roots = [i for i in range(lo, hi) if i not in kids]
        if len(roots) != 1: raise SyntaxError('--ftree: float chain at symbol %d has %d roots' % (idx[lo], len(roots)))
        r = roots[0]; _, le, ri = ft[idx[r]]
        if (r > lo) != (le in pos and lo <= pos[le] < r) or (r + 1 < hi) != (ri in pos and r < pos[ri] < hi):
            raise SyntaxError('--ftree: float chain at symbol %d does not follow the text order' % idx[r])
        return ('bin', ops[r], build(lo, r), build(r + 1, hi))
    new = build(0, len(ops))
    # reported only when the order really changes against the parse of the text (which keeps the text's own
    # parentheses: `a - (b - c)` is not a reorder; 2026-12-06, reGranwich's survey showed two such false reports)
    def shape(n): return '(%s%s%s)' % (shape(n[2]), n[1], shape(n[3])) if isf(n) and cls(n[1]) == c else '.'
    if shape(new) != shape(x): notes.append('float chain at symbol %d: %s (the text reads %s)' % (idx[0], shape(new), shape(x)))
    return new

def rel_ops(tk):
    """the relational operators of a token list, in source order"""
    return [v for k, v, _ in tk if k == 'op' and v in REL_OPS]


def nan_classes(tk):
    """per relational operator of a decompile made with the NaN terms kept (tools/ghidra/NanDecomp.java), in source
    order: 'T' when Ghidra guards it as `NAN(a) || NAN(b) || a op b` (the x87 compare is true on an unordered result),
    'F' for `!NAN(a) && !NAN(b) && a op b` (false on NaN), None for an operator with no NaN terms (not a float compare).
    Read from the clause right before the operator's left operand, never by parsing."""
    out = []
    stops = {'||', '&&', '|', '^', '&', '?', ':', '=', ',', ';', '{', '}'} | set(REL_OPS)
    for i, (k, v, _) in enumerate(tk):
        if not (k == 'op' and v in REL_OPS):
            continue
        j, depth = i - 1, 0
        while j >= 0:                                   # back over the left operand
            kj, vj = tk[j][0], tk[j][1]
            if kj == 'op' and vj in (')', ']'): depth += 1
            elif kj == 'op' and vj in ('(', '['):
                if depth == 0: break
                depth -= 1
            elif depth == 0 and kj == 'op' and vj in stops: break
            j -= 1
        cls = None
        if j >= 0 and tk[j][0] == 'op' and tk[j][1] in ('||', '&&'):
            e, depth = j - 1, 0                         # the clause before that || / &&
            while e >= 0:
                ke, ve = tk[e][0], tk[e][1]
                if ke == 'op' and ve in (')', ']'): depth += 1
                elif ke == 'op' and ve in ('(', '['):
                    if depth == 0: break
                    depth -= 1
                elif depth == 0 and ke == 'op' and ve in stops: break
                e -= 1
            clause = tk[e + 1:j]
            nans = [q for q in range(len(clause)) if clause[q][0] == 'id' and clause[q][1] == 'NAN']
            if nans:
                neg = [q > 0 and clause[q - 1][1] == '!' for q in nans]
                if tk[j][1] == '||' and not any(neg): cls = 'T'
                elif tk[j][1] == '&&' and all(neg): cls = 'F'
                else: cls = '?'
        out.append(cls)
    return out


def lex(src):
    # Ghidra copies a string constant into local char arrays as dword pieces: `<local> = (char  [4])<string>._4_4_;`
    # (2026-11-24): the same as Ghidra's own piece store `<local>._0_4_ = <string>._4_4_;`
    src = re.sub(r'(\w+) = \(char\s*\[(\d+)\]\)(\w+)\._(\d+)_(\d+)_;', lambda m: '%s._0_%s_ = %s._%s_%s_;' % (m.group(1), m.group(5), m.group(3), m.group(4), m.group(5)) if m.group(2) == m.group(5) else m.group(0), src)
    out, i = [], 0
    line_at = lambda pos: src.count('\n', 0, pos) + 1
    while i < len(src):
        m = TOK.match(src, i)
        if not m or m.end() == i:
            if src[i:].strip() == '': break
            raise SyntaxError('lex error at ' + repr(src[i:i + 40]))
        i = m.end()
        k = m.lastgroup
        if k == 'cmt': continue
        v = m.group(k)
        # Ghidra calling-convention keywords (2026-11-24: forced cdecl signatures print `void __cdecl FUN_x(void)`)
        if k == 'id' and v in ('__cdecl', '__stdcall', '__fastcall', '__thiscall'): continue
        ln = line_at(m.start(k))
        if k == 'num': out.append(('num', int(v.rstrip('uUlL'), 0), ln))
        elif k == 'fnum': out.append(('fnum', float(v), ln))
        elif k == 'chr':
            b = v[1:-1]
            n = int(b[2:], 16) if b.startswith('\\x') else {'\\0': 0, '\\a': 7, '\\b': 8, '\\f': 12, '\\v': 11, '\\n': 10, '\\t': 9, '\\r': 13, '\\"': 34, "\\'": 39, '\\\\': 92}.get(b, None)
            out.append(('num', n if n is not None else ord(b), ln))
        else: out.append((k, v, ln))
    out.append(('eof', None, 0))
    return out

# ---------------- parser (C subset as Ghidra prints it) ----------------
# Win32 structs used as locals by game code (a2m 2026-12-05, reGranwich WinMain closure): public Win32 ABI layouts (32-bit).
# A struct local lives in the frame (like an array); `x.f` / `p->f` read and write memory at the field's offset.
def _struct(name, size, fields):
    t = T('struct', size, False, fields={f: (o, ft) for f, (o, ft) in fields.items()}, name=name)
    return t
_POINT = _struct('tagPOINT', 8, {'x': (0, I32), 'y': (4, I32)})
_RECT = _struct('tagRECT', 16, {'left': (0, I32), 'top': (4, I32), 'right': (8, I32), 'bottom': (12, I32)})
_SIZE = _struct('tagSIZE', 8, {'cx': (0, I32), 'cy': (4, I32)})
_MSG = _struct('tagMSG', 28, {'hwnd': (0, U32), 'message': (4, U32), 'wParam': (8, U32), 'lParam': (12, I32), 'time': (16, U32), 'pt': (20, _POINT)})
_WNDCLASSA = _struct('tagWNDCLASSA', 40, {'style': (0, U32), 'lpfnWndProc': (4, U32), 'cbClsExtra': (8, I32), 'cbWndExtra': (12, I32),
    'hInstance': (16, U32), 'hIcon': (20, U32), 'hCursor': (24, U32), 'hbrBackground': (28, U32), 'lpszMenuName': (32, T('ptr', to=I8)),
    'lpszClassName': (36, T('ptr', to=I8))})
_PAINTSTRUCT = _struct('tagPAINTSTRUCT', 64, {'rgbReserved': (32, ('arr', U8, 32)), 'hdc': (0, U32), 'fErase': (4, I32), 'rcPaint': (8, _RECT), 'fRestore': (24, I32), 'fIncUpdate': (28, I32)})
_DEVMODEA = _struct('_devicemodeA', 156, {'dmDeviceName': (0, ('arr', I8, 32)), 'dmFormName': (72, ('arr', I8, 32)), 'dmSpecVersion': (32, U16), 'dmDriverVersion': (34, U16), 'dmSize': (36, U16), 'dmDriverExtra': (38, U16),
    'dmFields': (40, U32), 'dmBitsPerPel': (104, U32), 'dmPelsWidth': (108, U32), 'dmPelsHeight': (112, U32), 'dmDisplayFlags': (116, U32),
    'dmDisplayFrequency': (120, U32)})
_FILETIME = _struct('_FILETIME', 8, {'dwLowDateTime': (0, U32), 'dwHighDateTime': (4, U32)})
_BHFI = _struct('_BY_HANDLE_FILE_INFORMATION', 52, {'dwFileAttributes': (0, U32), 'ftCreationTime': (4, _FILETIME), 'ftLastAccessTime': (12, _FILETIME),
    'ftLastWriteTime': (20, _FILETIME), 'dwVolumeSerialNumber': (28, U32), 'nFileSizeHigh': (32, U32), 'nFileSizeLow': (36, U32),
    'nNumberOfLinks': (40, U32), 'nFileIndexHigh': (44, U32), 'nFileIndexLow': (48, U32)})
for _n, _t in (('tagPOINT', _POINT), ('POINT', _POINT), ('tagRECT', _RECT), ('RECT', _RECT), ('tagSIZE', _SIZE), ('SIZE', _SIZE),
               ('tagMSG', _MSG), ('MSG', _MSG), ('tagWNDCLASSA', _WNDCLASSA), ('WNDCLASSA', _WNDCLASSA), ('tagPAINTSTRUCT', _PAINTSTRUCT),
               ('PAINTSTRUCT', _PAINTSTRUCT), ('_devicemodeA', _DEVMODEA), ('DEVMODEA', _DEVMODEA), ('_FILETIME', _FILETIME), ('FILETIME', _FILETIME),
               ('_BY_HANDLE_FILE_INFORMATION', _BHFI)):
    BASE[_n] = _t
# more Win32 scalar typedefs (a2m 2026-12-05, reGranwich WinMain closure)
# HKEY as the Windows headers declare it, a pointer to struct HKEY__ { int unused; } (a2m 2026-12-05, reGranwich 0x410430:
# Ghidra reuses an HKEY slot as a char* and writes `*(undefined1 *)&key->unused`); the value is the same 32-bit word
BASE['HKEY'] = T('ptr', to=_struct('HKEY__', 4, {'unused': (0, I32)}))
BASE['PHKEY'] = T('ptr', to=BASE['HKEY'])
BASE.update({'MMRESULT': U32, 'HGLOBAL': U32, 'HCURSOR': U32, 'HICON': U32, 'HBRUSH': U32, 'HMENU': U32, 'ATOM': U16, 'COLORREF': U32,
             'HRESULT': I32, 'LCID': U32, 'HLOCAL': U32, 'HPALETTE': U32, 'WNDPROC': U32, 'FARPROC': U32, 'HWAVEOUT': U32, 'HMMIO': U32, 'MCIERROR': U32})
TYPEWORDS = set(BASE) | {'unsigned', 'signed'}

class P:
    def __init__(s, toks):
        s.t, s.i = toks, 0
        s.relord = {}                                   # token index -> ordinal of a relational operator (NaN classes)
        s.shrank, per = {}, {}                           # token index -> rank of a `>>` / `>>=` among those of its line
        for n, (k, v, ln) in enumerate(toks):
            if k == 'op' and v in REL_OPS: s.relord[n] = len(s.relord)
            if k == 'op' and v in ('>>', '>>='): s.shrank[n] = per.get(ln, 0); per[ln] = per.get(ln, 0) + 1
        s.eqrank, per = {}, {}                           # token index -> rank of a `==` / `!=` among those of its line (site facts v5, fcmp)
        for n, (k, v, ln) in enumerate(toks):
            if k == 'op' and v in ('==', '!='): s.eqrank[n] = per.get(ln, 0); per[ln] = per.get(ln, 0) + 1
        s.gsite, per = {}, {}                            # token index -> (address, line, rank among that global's tokens of the line) (v6 width)
        for n, (k, v, ln) in enumerate(toks):
            mg = re.fullmatch(r'_?DAT_([0-9a-f]{8})', v) if k == 'id' else None
            if mg: a = int(mg.group(1), 16); s.gsite[n] = (a, ln, per.get((ln, a), 0)); per[(ln, a)] = per.get((ln, a), 0) + 1
        # token index of a `_N_M_` field -> its key (line, offset, length) and ordinal among the same pieces of the line (v5
        # piece). Not the rank among all piece tokens: a text rewrite before parsing may add pieces Ghidra did not print
        s.prank, s.pcount = {}, {}
        for n, (k, v, ln) in enumerate(toks):
            mpc = re.fullmatch(r'_(\d+)_(\d+)_', v) if k == 'id' and n and toks[n - 1][1] == '.' else None
            if mpc: key = (ln, int(mpc.group(1)), int(mpc.group(2))); s.prank[n] = (key, s.pcount.get(key, 0)); s.pcount[key] = s.pcount.get(key, 0) + 1
        s.stmt_ln, s.cast_n = 0, 0
        s.symord = {}                                   # token index -> ordinal among the symbol tokens (float operator tree)
        for n, (k, v, _) in enumerate(toks):
            if k == 'op' and v in FSYMS: s.symord[n] = len(s.symord)
    def peek(s, k=0): return s.t[s.i + k]
    def nx(s): x = s.t[s.i]; s.i += 1; return x
    def eat(s, v):
        x = s.nx()
        if x[1] != v: raise SyntaxError('expected %r got %r near %r' % (v, x, s.t[s.i - 5:s.i + 5]))
    def at(s, v): return s.peek()[1] == v

    def is_type_start(s, k=0):
        x = s.peek(k)
        return x[0] == 'id' and x[1] in TYPEWORDS

    def ctype(s):
        name = s.nx()[1]; stars = 0
        while s.at('*'): s.nx(); stars += 1
        return parse_ctype(name + '*' * stars)

    def func(s):
        rt = s.ctype(); name = s.nx()[1]; s.eat('(')
        params = []
        while not s.at(')'):
            if s.at('void') and s.peek(1)[1] == ')': s.nx(); break
            if s.at('.'):   # `...`: a function Ghidra has marked variadic (see VARIADIC GENERATED FUNCTIONS in Gen.generate)
                s.nx(); s.eat('.'); s.eat('.'); s.variadic = True; break
            pt = s.ctype(); pn = s.nx()[1]; params.append((pn, pt))
            if s.at(','): s.nx()
        s.eat(')'); s.eat('{')
        decls = []
        while s.is_type_start() and s.peek(1)[0] in ('id', 'op') and not s.peek(1)[1] in ('(',):
            # declaration: type [*]name [ [n] ];
            save = s.i
            try:
                t = s.ctype(); n = s.nx()
                if n[0] != 'id': s.i = save; break
                arr = None
                if s.at('['): s.nx(); arr = s.nx()[1]; s.eat(']')
                s.eat(';'); decls.append((n[1], t, arr))
            except SyntaxError:
                s.i = save; break
        body = []
        while not s.at('}'): body.append(s.stmt())
        s.eat('}')
        return name, rt, params, decls, body

    def block(s):
        if s.at('{'):
            s.nx(); b = []
            while not s.at('}'): b.append(s.stmt())
            s.nx(); return b
        return [s.stmt()]

    def shiftop(s, tok, n):
        op = ShiftOp(tok[1]); op.ln, op.rank, op.sl = tok[2], s.shrank.get(n, 0), s.stmt_ln
        return op

    def stmt(s):
        x = s.peek()
        label = None
        if x[0] == 'lbl' and s.peek(1)[1] == ':':
            label = x[1]; s.nx(); s.nx(); x = s.peek()
        # the statement line (SITE-FACTS.md): the first token's line; for if / while / switch / for that is the keyword
        if len(x) > 2 and x[2]: s.stmt_ln = x[2]
        if x[0] == 'id' and s.peek(1)[1] == ':' and x[1] not in ('default', 'case'):
            s.nx(); s.nx(); return ('label', x[1])       # resolved by forward_gotos() or rejected
        v = x[1]
        if v == '{' and label: return ('lblock', label, s.block())   # input extension: 'name: { ... }
        if v == '{': return ('block', s.block())
        if v == ';': s.nx(); return ('block', [])
        if v == 'if':
            ln = x[2]
            s.nx(); s.eat('('); c = s.expr(); s.eat(')'); a = s.block(); b = None
            if s.at('else'): s.nx(); b = s.block()
            return ('if', c, a, b, ln)
        if v == 'while':
            s.nx(); s.eat('('); c = s.expr(); s.eat(')'); return ('while', c, s.block(), label)
        if v == 'do':
            s.nx(); b = s.block()
            s.stmt_ln = s.peek()[2]   # a do-while condition keys by the closing `while`
            s.eat('while'); s.eat('('); c = s.expr(); s.eat(')'); s.eat(';')
            return ('do', b, c, label)
        if v == 'for':
            s.nx(); s.eat('(')
            i = None if s.at(';') else s.expr(); s.eat(';')
            c = None if s.at(';') else s.expr(); s.eat(';')
            st = None if s.at(')') else s.expr(); s.eat(')')
            return ('for', i, c, st, s.block(), label)
        if v == 'return':
            ln = x[2]
            s.nx(); e = None if s.at(';') else s.expr(); s.eat(';'); return ('return', e, ln)
        if v == 'break':
            s.nx(); l = s.nx()[1] if s.peek()[0] == 'lbl' else None; s.eat(';'); return ('break', l)
        if v == 'continue': s.nx(); s.eat(';'); return ('continue',)
        if v == 'goto':
            s.nx(); n = s.nx()[1]; s.eat(';'); return ('goto', n)
        if v == 'switch':
            # ('switch', value, [(labels, stmts)], label); labels: case expressions or 'default', in source order
            s.nx(); s.eat('('); c = s.expr(); s.eat(')'); s.eat('{')
            arms = []
            while not s.at('}'):
                labels = []
                while s.at('case') or s.at('default'):
                    if s.at('case'): s.nx(); labels.append(s.cond()); s.eat(':')
                    else: s.nx(); s.eat(':'); labels.append('default')
                if not labels: raise SyntaxError('switch: statement before the first case')
                body = []
                while not (s.at('case') or s.at('default') or s.at('}')): body.append(s.stmt())
                arms.append((labels, body))
            s.nx()
            return ('switch', c, arms, label)
        ln = x[2]
        e = s.expr(); s.eat(';'); return ('expr', e, ln)

    # expressions: precedence climbing
    BIN = [['||'], ['&&'], ['|'], ['^'], ['&'], ['==', '!='], ['<', '>', '<=', '>='], ['<<', '>>'], ['+', '-'], ['*', '/', '%']]
    ASG = {'=', '+=', '-=', '*=', '/=', '%=', '&=', '|=', '^=', '<<=', '>>='}

    def expr(s):
        e = s.assign()
        while s.at(','): s.nx(); e = ('comma', e, s.assign())
        return e

    def assign(s):
        l = s.cond()
        if s.peek()[0] == 'op' and s.peek()[1] in s.ASG:
            n = s.i; tk = s.nx(); op = s.shiftop(tk, n) if tk[1] == '>>=' else tk[1]
            r = s.assign(); return ('asg', op, l, r)
        return l

    def cond(s):
        c = s.binary(0)
        if s.at('?'):
            s.nx(); a = s.expr(); s.eat(':'); b = s.cond(); return ('?:', c, a, b)
        return c

    def binary(s, lvl):
        if lvl == len(s.BIN): return s.unary()
        l = s.binary(lvl + 1)
        while s.peek()[0] == 'op' and s.peek()[1] in s.BIN[lvl]:
            n = s.i; tk = s.nx(); op = tk[1]
            if op == '>>': op = s.shiftop(tk, n)
            if op in REL_OPS:
                op = RelOp(op); op.idx = s.relord.get(s.i - 1)
                if s.i - 1 in s.eqrank: op.ln, op.rank = tk[2], s.eqrank[s.i - 1]
            elif op in ('+', '-', '*', '/'):
                op = SymOp(op); op.sidx = s.symord.get(s.i - 1)
            r = s.binary(lvl + 1); l = ('bin', op, l, r)
        return l

    def unary(s):
        x = s.peek()
        if x[1] == '(' and s.is_type_start(1):
            # cast (type *)expr ; also `(code *)` function pointer casts are rejected later
            ln, k0 = x[2], s.i
            s.nx(); t = s.ctype(); s.eat(')')
            # --site-facts: every cast's own copy of its type carries the line of its statement, its own line and a
            # serial number (the tree passes rebuild the tuples but keep the type object)
            s.cast_n += 1; t = copy.copy(t); t.sl, t.cid, t.cln = s.stmt_ln, s.cast_n, ln
            if t.kind == 'float':   # a float cast's own copy of its type carries the line and token index of its `(` (the
                # tree passes rebuild the tuples; float types are compared by kind and size only): --narrow-report
                t = T('float', t.size); t.pos = (ln, k0); t.sl, t.cid, t.cln = s.stmt_ln, s.cast_n, ln
            return ('cast', t, s.unary())
        if x[0] == 'op' and x[1] in ('-', '!', '~', '*', '&'):
            s.nx(); return ('un', x[1], s.unary())
        if x[1] in ('++', '--'):
            s.nx(); return ('preinc', x[1], s.unary())
        if x[1] == 'sizeof': raise SyntaxError('sizeof not supported')
        return s.postfix(s.primary())

    def postfix(s, e):
        while True:
            x = s.peek()
            if x[1] == '[':
                s.nx(); i = s.expr(); s.eat(']'); e = ('idx', e, i)
            elif x[1] == '(':
                s.nx(); args = []
                while not s.at(')'):
                    args.append(s.assign())
                    if s.at(','): s.nx()
                s.eat(')'); e = ('call', e, args)
            elif x[1] == '.':
                s.nx(); n = s.i; tk = s.nx(); f = tk[1]
                if n in s.prank: f = PieceName(f); f.ln, f.rank = s.prank[n]; f.cnt = s.pcount[f.ln]
                e = ('member', e, f)
            elif x[1] == '->':
                s.nx(); f = s.nx()[1]; e = ('member', ('un', '*', e), f)
            elif x[1] in ('++', '--'):
                s.nx(); e = ('postinc', x[1], e)
            else: return e

    def primary(s):
        x = s.nx()
        if x[0] == 'num': return ('num', x[1])
        if x[0] == 'fnum': return ('fnum', x[1])
        if x[0] == 'id':
            if s.i - 1 in s.gsite: g = GlobalTok(x[1]); g.site = s.gsite[s.i - 1]; return ('id', g)
            return ('id', x[1])
        if x[1] == '(':
            e = s.expr(); s.eat(')'); return e
        raise SyntaxError('unexpected %r' % (x,))

# ---------------- code generation ----------------
# ---------------- --x87-ext (opt-in, default off) ----------------
# Ghidra's float10 is an x87 register value at 80 bits. Without the flag c2rs computes it as f64 (rounded at every step).
# With `--x87-ext 1` the function keeps its float10 values as a2m_x87::X80 and computes with them as the x87 does:
# - float10 values (locals, temporaries, casts to float10, results of calls whose call-table form returns float10) are X80;
# - + - * / with a float10 operand: X80 operations under the program's control word X87_CW (a constant the port defines,
#   e.g. 0x027f); the other operand is converted exactly first (fld m64 / m32, fild);
# - (float10) of a double / float / integer: exact (X80::from_f64 / from_i32);
# - a float10 value leaves the register rounded once, X80::to_f64 / to_f32 under X87_CW, where it is stored: a store to
#   memory, an assignment to a double / float variable, a double / float call parameter (a stack argument), a return.
# - an explicit (float) / (double) cast of a float10 is decided per site by the site check: it rounds
#   (to_f32 / to_f64) where the cast's p-code op is an fst / fstp m32 / m64 whose slot is read back (a store-and-reload),
#   and keeps the X80 where it is not (e.g. `(float)pow(..) * K` compiled as an fmul of the 80-bit ST0). (float) casts
#   are --narrow-casts sites (the same ordinals); (double) casts of a float10 are a second sequence, numbered the same
#   way, reported with --x87-cast-report and allowed with --x87-casts. narrowcheck.py --x87 makes both allow lists from
#   FloatCastSites rows (cast with reload, cast80). Without the function's list (--narrow-casts / --x87-casts, '' for
#   none) the translation stops at such a cast instead of guessing;
# - a compare with a float10 operand compares the exact 80-bit values (X80::fcmp; the NaN class as for f64 compares);
#   unary minus is fchs (exact);
# - a call-table row may carry a 4th element, its x87-ext form (template, parameter ctypes, return ctype), used instead of
#   the row when the flag is on: helpers that take their arguments on the x87 stack and return ST0 at 80 bits (fcos, fsin,
#   fpatan, CRT routines translated by x87gen.py) take and return float10. Rows without one are used as they are (a float10
#   argument to a double parameter is rounded: a stack argument is an fstp qword);
# - a float10 -> integer conversion is __ftol on the 80-bit value (truncation, 64 bits, then the target's width);
# - not supported (the translation stops): a float10 in memory, ROUND of a float10, float10 operands of ?: .
# double / float arithmetic without a float10 operand stays f64 (exact under the 53-bit precision control for + - * / sqrt).
X87_CW = 'crate::x87::CW'
def fbits(v, size):
    """the bits of float value `v` stored as a float (size 4) or double (8): an fstp m32 / m64. A float10 (--x87-ext)
    is rounded once from its 80 bits under the port's control word; an f64 value as before."""
    if v[1].kind == 'float' and v[1].size == 10: return '(%s).to_f%d(%s).to_bits()' % (v[0], size * 8, X87_CW)
    return '((%s) as f%d).to_bits()' % (v[0], size * 8)
X87_T = 'a2m_x87::X80'
F80 = T('float', 10)


class Gen:
    def __init__(s, name, rt, params, decls, opts):
        s.rt = rt; s.opts = opts
        s.vars = {}                       # name -> T (Rust local)
        s.mem_locals = {}                 # name -> (address expr, T) for address-taken locals
        s.globals = opts['globals']; s.calls = opts['calls']
        s.params = params
        for pn, pt in params: s.vars[pn] = pt
        s.decls = decls
        s.tmp = 0
        s.arrays = set()                  # array locals: a bare use is their address (C array decay)

    # values are (rust_expr, T); T.kind 'bool' means a Rust bool
    def as_int(s, v):
        e, t = v
        if t.kind == 'bool': return ('((%s) as i32)' % e, I32)
        if t.kind == 'ptr': return (e, U32)
        return v

    def promote(s, v):
        e, t = s.as_int(v)
        if t.size < 4: return ('(%s as i32)' % e, I32)
        return (e, t)

    # ---- --site-facts (SITE-FACTS.md v2): per-site facts the decompile text loses ----
    def cast_fact(s, t, inner):
        """A printed cast between a float and a non-float value is a conversion or a bit copy into a slot reused with
        another type; the rows of its statement (line, direction) say which, and must all say the same. Returns the bit
        copy, or None: a conversion (today's path) or a cast that is no site (no float side, a 10-byte side,
        `(int)ROUND(x)`)."""
        if t.kind in ('bool', 'void', 'struct') or not hasattr(t, 'cid'): return None
        v = s.ex(inner); vt = v[1]
        if vt.kind in ('void', 'struct'): return None
        tf, vf = t.kind == 'float', vt.kind == 'float'
        if tf == vf: return None
        if (tf and t.size == 10) or (vf and vt.size == 10):
            sf = s.opts['sf']   # no site: a conversion on the x87 path. On a --sf-hand-lines line it may be what a 4/8-byte row means
            if t.sl in sf['byhand']: sf['byhand_x87'].setdefault((t.sl, 'f2i' if vf else 'i2f', 4 if t.kind == 'ptr' else t.size), set()).add(t.cid)
            return None
        if vf and v[0].startswith('crate::gen::c_round('): return None   # (int)ROUND(x): an inline fistp, not a cast site
        d = 'f2i' if vf else 'i2f'
        # v3: inside the statement's (line, direction) group a site is keyed by its target size as printed: certain
        # here, because this is a printed cast and its type resolved (an unknown type name does not parse at all)
        osz = 4 if t.kind == 'ptr' else t.size
        sf = s.opts['sf']; grp = (t.sl, d); key = (t.sl, d, osz)
        sf['cast_seen'].setdefault(grp, {}).setdefault(osz, set()).add(t.cid)
        rows = sf['cast'].get(grp, {}).get(osz)
        if rows is None: return None                         # counted; check_site_facts() says count or size
        kinds = {r[0] for r in rows}
        if len(kinds) != 1 and sf.get('dry'): return None
        if len(kinds) != 1:
            hand = sf['cast_hand'].get(key)
            if not hand:   # reported after the counts: a size split that differs is the more exact reason (`size`)
                sf['pending'].append('conversions and bit copies among the %s casts to %d bytes of the statement at line %d' % (d, osz, t.sl))
                return None
            order = sorted(sf['cast_cids'].get(grp, {}).get(osz, ()))   # text order of the sites of this key
            if t.cid not in order or order.index(t.cid) not in hand:
                raise SiteReject('disagreement', 'no hand row for the %s cast %d (to %d bytes) of the statement at line %d' % (d, order.index(t.cid) if t.cid in order else -1, osz, t.sl))
            kinds = {hand[order.index(t.cid)]}
        if kinds == {'cast-conv'}: s.sf_is_conv = True; return None
        isz = {r[1] for r in rows if r[0] == 'cast-bits'}
        if isz != {osz}:
            raise SiteReject('size', 'a bit copy to %d bytes on line %d from %s bytes' % (osz, t.cln, '/'.join(str(x) for x in sorted(isz))))
        if d == 'f2i':   # the value is a 4-byte (8-byte) float in the original: round to that width, then its bits
            bits = fbits(v, osz)
            if t.kind == 'ptr': return (bits, t)
            if t.kind != 'int': raise SiteReject('size', 'a bit copy of a float to %r on line %d' % (t, t.cln))
            return ('(%s as %s)' % (bits, t.rust()), t)
        iv = s.as_int(v)
        if osz == 4:
            out = '(f32::from_bits((%s) as u32) as f64)' % iv[0]
            if s.opts.get('sf_raw_pack'): s.__dict__.setdefault('raw_bits', {})[out] = iv[0]   # its bits, for a raw slot
            return (out, T('float', 4))
        return ('f64::from_bits((%s) as u64)' % iv[0], T('float', 8))

    def sf_boundary(s, v, to, where, what=''):
        """SITE-FACTS.md v4, rule 3b: a float / non-float boundary that the text prints no cast for. P-code has no hidden
        numeric conversion, so the machine moves the bits. Returns the bit copy as (expr, T) at a stack argument
        (`where` 'arg') and a plain assignment ('assign'); rejects at a return and a call result (`proto`: ST0 against
        EAX, a prototype conflict) and on a size that is not the slot's; None when there is no boundary or the option
        is off."""
        if 'cast' not in s.opts.get('sf', ()): return None
        t = v[1]
        if to.kind not in ('float', 'int', 'ptr') or t.kind not in ('float', 'int', 'ptr') or (to.kind == 'float') == (t.kind == 'float'): return None
        if where in ('return', 'call result'):
            raise SiteReject('proto', 'a %s value at a %s typed %s, without a printed cast' % (t.rust(), where, to.rust()))
        ssz, dsz = (4 if t.kind == 'ptr' else t.size), (4 if to.kind == 'ptr' else to.size)
        if 10 in (ssz, dsz): raise SiteReject('x87', 'a float10 at an uncast %s boundary' % where)
        if dsz not in (4, 8) or (t.kind != 'float' and ssz != dsz):
            raise SiteReject('size', 'an uncast %s boundary from %d to %d bytes' % (where, ssz, dsz))
        # census row (--site-report): place, statement line, what (callee and argument index, or the assigned name),
        # direction, sizes, the two types as c2rs has them
        s.opts['sf']['copied'].append((where, getattr(s, 'sf_ln', None) or 0, what, 'f2i' if t.kind == 'float' else 'i2f', ssz, dsz, t.rust(), to.rust()))
        raw = getattr(s, 'raw_bits', {}).get(v[0]) if s.opts.get('sf_raw_pack') else None
        if raw is not None and t.kind == 'float' and dsz == 4 and where == 'assign':
            # --sf-raw-pack: a value the cast-bits row made from integer bits goes into a non-float slot as those bits
            # (a float round trip would canonicalise NaN patterns); a name also used as a float value refuses
            name = getattr(s, 'lhs_name', None) or what
            if name in s.opts.get('raw_pack_mixed', ()) or name == 'memory':
                # refused: the site keeps today's translation, with a note (a name used both ways, or no C name)
                s.opts.setdefault('raw_pack_notes', []).append('%s (line %s): also used as a float value, kept as today' % (name, getattr(s, 'cur_sl', '?')))
                raw = None
        if raw is not None and t.kind == 'float' and dsz == 4 and where == 'assign':
            return ('((%s) as u32 as %s)' % (raw, to.rust()), to) if to.kind != 'ptr' else ('((%s) as u32)' % raw, to)
        if t.kind == 'float':   # c2rs holds a float value wider: rounded to the slot's float width, then its bits
            bits = '((%s) as f%d).to_bits()' % (v[0], 8 * dsz)
            return (bits, to) if to.kind == 'ptr' else ('(%s as %s)' % (bits, to.rust()), to)
        iv = s.as_int(v)
        if dsz == 4: return ('(f32::from_bits((%s) as u32) as f64)' % iv[0], T('float', 4))
        return ('f64::from_bits((%s) as u64)' % iv[0], T('float', 8))

    def shift_fact(s, op, va, pa, pb):
        """A `>>` token is an arithmetic or a logical shift whatever type the text prints; the row at the token's
        position says which, and at which width. Where that is what the printed type gives anyway, the text emitted is
        today's."""
        sf = s.opts['sf']; pos = (op.ln, op.rank)
        sf['shift_seen'].add(pos); sf['shift_stmt'].setdefault(op.sl, set()).add(pos)
        row = sf['shift'].get(pos)
        if row is None: raise SiteReject('position', 'no shift row for the `>>` token %d of line %d' % (op.rank, op.ln))
        arith, w = row[0] == 'shift-arith', row[1]
        today = '%s.wrapping_shr(%s)' % (pa[0], pb[0])
        pt = pa[1]
        # today's text is right when the promoted type shifts the way the machine does at that width, or when the
        # operand is a narrower value of the row's width and signedness (extended by the promotion, so the wide
        # shift of it equals the narrow one)
        if pt.kind == 'int' and ((pt.signed == arith and w == pt.size)
                                 or (va[1].kind == 'int' and va[1].size == w and w < pt.size and va[1].signed == arith)):
            return (today, pt)
        if w not in (1, 2, 4, 8) or pt.kind != 'int': raise SiteReject('size', 'a shift of %d bytes on line %d' % (w, op.ln))
        wt = ('i' if arith else 'u') + str(8 * w)
        return ('((%s as %s).wrapping_shr(%s) as %s)' % (pa[0], wt, pb[0], pt.rust()), pt)

    def conv(s, v, to):
        """value v converted to C type `to` (truncation / extension as C does)"""
        e, t = v
        if 'cast' in s.opts.get('sf', ()) and v is not getattr(s, 'sf_explicit', None) and (to.kind == 'float') != (t.kind == 'float') \
                and to.kind in ('float', 'int', 'ptr') and t.kind in ('float', 'int', 'ptr') and 10 not in (to.size, t.size):
            # a conversion between a float and a non-float value that no printed cast asks for, at a place rule 3b does
            # not cover (an operand, an indirect or variadic call, another argument count): the text does not say
            # which operation or slot is meant
            s.opts['sf']['implied'].append('%s <- %s' % (to.rust(), e[:60]))
        if to.kind == 'bool': return s.truth(v)
        if t.kind == 'bool': e, t = '((%s) as i32)' % e, I32
        if (to.kind == 'float' and to.size == 10) or (t.kind == 'float' and t.size == 10): return s.x87_conv((e, t), to)
        if to.kind == 'float':
            if t.kind == 'float': return (e, to)             # stays in the x87 register: no rounding
            return ('((%s) as f64)' % e, to)                  # fild: exact for 32-bit integers
        if t.kind == 'float' and e.startswith('crate::gen::c_round(') and e.endswith(')') and to.kind != 'ptr' and to.rust() in ('i32', 'i16'):
            # (int)ROUND(x) / (short)ROUND(x) is an inline fistp dword / word: out of range or NaN -> integer indefinite
            return ('crate::gen::c_fist%s(%s)' % (to.rust()[1:], e[len('crate::gen::c_round('):-1]), to)
        if t.kind == 'float':                                 # float -> integer: __ftol / fistp (truncation)
            # A cast to a 64-bit integer keeps all 64 bits, as __ftol's fistp qword does (NaN or outside the 64-bit
            # range: the integer indefinite 0x8000000000000000). Default since stage 2 (a2m 2026-12-07; stage 1 was the
            # opt-in --f2l64 1). --f2l64 0 gives the old form: through c_f2i like the 32-bit casts, which keeps the right
            # low half but sign-extends it into the high half (wrong in EDX from 2^31 up); only for comparing old trees.
            if s.opts.get('f2l64', True) and to.kind == 'int' and to.size == 8:
                return ('(({ let x: f64 = %s; if x.is_nan() || x >= 9.223372036854775807e18 || x < -9.223372036854775808e18 { i64::MIN } else { x.trunc() as i64 } }) as %s)' % (e, to.rust()), to)
            if to.kind == 'int' and to.size == 8: s.opts['f2l_old'] = s.opts.get('f2l_old', 0) + 1   # counted: see main()
            return ('(crate::gen::c_f2i(%s) as %s)' % (e, to.rust() if to.kind != 'ptr' else 'u32'), to)
        rt = to.rust() if to.kind != 'ptr' else 'u32'
        ft = t.rust() if t.kind != 'ptr' else 'u32'
        if rt == ft: return (e, to)
        return ('(%s as %s)' % (e, rt), to)

    def x87_conv(s, v, to):
        """conv() when either side is float10 (--x87-ext, see the block above Gen)"""
        e, t = v
        if to.kind == 'float' and to.size == 10:
            if t.kind == 'float' and t.size == 10: return (e, to)
            if t.kind == 'float': return ('%s::from_f64(%s)' % (X87_T, e), to)   # fld m64 / m32: exact
            if t.kind == 'int' and t.size == 4 and t.signed: return ('%s::from_i32(%s)' % (X87_T, e), to)   # fild m32
            if t.kind == 'int' and t.size < 8: return ('%s::from_f64((%s) as f64)' % (X87_T, e), to)   # fild of the widened value: exact
            raise SyntaxError('--x87-ext: (float10) of %r (%s) is not supported' % (t, e))
        if to.kind == 'float' and to.size == 8: return ('(%s).to_f64(%s)' % (e, X87_CW), to)   # fstp m64 (store rounding)
        if to.kind == 'float': return ('((%s).to_f32(%s) as f64)' % (e, X87_CW), to)          # fstp m32
        if to.kind == 'int' and e.startswith('crate::gen::c_round('):
            raise SyntaxError('--x87-ext: ROUND of a float10 (%s) is not supported' % e)
        if to.kind == 'int':
            # float10 -> integer: __ftol (a2m 2026-12-07): fistp qword of the 80-bit value with the rounding control
            # set to truncate, whatever the program's own rounding control is; outside the 64-bit range or NaN: the
            # integer indefinite. A narrower target takes the low part, as the caller of __ftol does with EAX.
            return ('((%s).to_i64(a2m_x87::Cw(%s.0 | 0x0c00)) as %s)' % (e, X87_CW, to.rust()), to)
        raise SyntaxError('--x87-ext: float10 to %r (%s) is not supported' % (to, e))

    def x87_cast(s, e, t, v):
        """an explicit (float) / (double) cast of a float10 (--x87-ext): the site check decides (see the block above Gen)"""
        seq, allow = ('narrow', '--narrow-casts') if t.size == 4 else ('x87c', '--x87-casts')
        if seq not in s.opts:
            raise SyntaxError('--x87-ext: (%s) of a float10 needs the site check: give %s (the allowed ordinals, or \'\' for none)'
                              % ('float' if t.size == 4 else 'double', allow))
        ids = s.__dict__.setdefault(seq + '_ids', {})
        k_site = ids.setdefault(id(e), len(ids))   # one ordinal sequence with the f64 narrowing casts (narrow_ids)
        fire = s.opts[seq] == 'all' or k_site in s.opts[seq]
        if k_site == len(ids) - 1 and k_site not in s.opts.setdefault(seq + '_seen', set()):
            s.opts[seq + '_seen'].add(k_site)
            s.opts.setdefault(seq + '_rows', []).append((k_site,) + getattr(t, 'pos', (0, 0)) + (int(fire),))
            s.opts.setdefault(seq + '_f80', set()).add(k_site)
        if not fire: return v   # no store-and-reload: the register keeps 80 bits
        return s.x87_conv(v, t)   # fst / fstp m32 / m64, then the reload

    def x87_bin(s, op, va, vb):
        """a binary operator with a float10 operand (--x87-ext): X80 operations, exact compares"""
        fa, fb = s.conv(va, F80)[0], s.conv(vb, F80)[0]
        if op in REL_OPS:
            cls = s.opts.get('nancls', {}).get(getattr(op, 'idx', None))
            if cls not in ('T', 'F'):
                raise SyntaxError('float compare %r (operator %s) has no x87 NaN class: give --nan, or a --nanclass override' % (op, getattr(op, 'idx', None)))
            return ('(%s).fcmp(%s, %d, %s)' % (fa, fb, REL_OPS.index(op), 'true' if cls == 'T' else 'false'), BOOL)
        if op in ('+', '-', '*', '/'):
            return ('(%s).%s(%s, %s)' % (fa, {'+': 'add', '-': 'sub', '*': 'mul', '/': 'div'}[op], fb, X87_CW), F80)
        raise SyntaxError('float10 operator ' + op)

    def truth(s, v):
        e, t = v
        if t.kind == 'bool': return (e, BOOL)
        if t.kind == 'float':   # an implicit x87 test of a float: no site seen yet; its NaN rule would need the asm (review D2)
            raise SyntaxError('float used as a truth value (%s): its x87 NaN result is not known; add an explicit compare' % e)
        return ('(%s != 0)' % e, BOOL)

    def arith_pair(s, a, b):
        a, b = s.promote(a), s.promote(b)
        if a[1].size == 8 or b[1].size == 8:     # 64-bit (longlong) arithmetic
            t = T('int', 8, a[1].signed and b[1].signed) if not (a[1].size == 8 and b[1].size == 8) else (
                T('int', 8, a[1].signed and b[1].signed))
            if a[1].size == 8 and b[1].size != 8: t = a[1]
            if b[1].size == 8 and a[1].size != 8: t = b[1]
            return s.conv(a, t), s.conv(b, t), t
        if not a[1].signed or not b[1].signed:
            return s.conv(a, U32), s.conv(b, U32), U32
        return a, b, I32

    def div_sign(s, op, divisor, a, b, t):
        """--div-asm 1 (a2m 2026-12-23): Ghidra prints INT_SDIV and INT_DIV both as `/` and no cast on an undefined-typed
        operand; `undefined4 * int / int` then reads as unsigned here (reGranwich 0x440360: idiv in the original, a wrong
        slide direction). A 32-bit division by a non-constant is an idiv or a div in x86, so a function whose code has
        only one of the two decides the sign. Both kinds, or neither (a helper, a power of two), leave the typed reading;
        a constant divisor may be a multiply idiom and is not touched. Each change is noted on stderr."""
        kinds = s.opts.get('div_kinds')
        if t.size != 4 or divisor[0] == 'num' or not kinds or len(kinds) != 1: return a, b, t
        want = I32 if 'idiv' in kinds else U32
        if want.signed == t.signed: return a, b, t
        s.opts.setdefault('div_notes', []).append('%s %s -> %s' % (op, t.rust(), want.rust()))
        return s.conv(a, want), s.conv(b, want), want

    def fconst(s, x):
        """The exact value of a float literal: 0.0 / 1.0 (fldz / fld1) as written; otherwise the float constant of
        this function's asm (f32 / f64 operands in the exe's data) closest to the printed digits."""
        if x in (0.0, 1.0): return x
        if abs(x - 3.4028234663852886e+38) <= 1e-6 * 3.4e38: return 3.4028234663852886e+38   # FLT_MAX: an exact f32 (`mov dword [x],0x7f7fffff`; 2026-11-24, 0x425f10)
        if 0 < x < 1.1754943508222875e-38:   # an f32 denormal: Ghidra's reading of a small INTEGER stored to a float
            return struct.unpack('<f', struct.pack('<I', round(x / 1.401298464324817e-45)))[0]   # (`mov dword [x], 1`)
        best = None
        for c in s.opts.get('fconsts', ()):   # by magnitude: `* -0.75` is parsed as -(0.75) against the constant -0.75
            c = abs(c)
            if c != 0 and abs(c - x) <= 1e-6 * c and (best is None or abs(c - x) < abs(best - x)): best = c
        if best is None:
            # (a2m 2026-12-10) a float stored or pushed as a 32-bit IMMEDIATE with a full mantissa (`mov dword [x],0x3f666666`
            # = 0.9f, `push 0x40490fdb` = pi as f32): asm_float_consts takes immediates only when their low byte is 0
            # (an arbitrary integer must not become a float constant). Here the test is exact instead: the literal,
            # rounded to f32, IS the immediate's bit pattern. Ghidra prints an f32 constant with enough digits to
            # round-trip, so this holds for a float immediate and practically never for an unrelated integer.
            for w in s.opts.get('fimm32', ()):
                for sx in (x, -x):
                    try: b = struct.pack('<f', sx)
                    except OverflowError: continue
                    if b == struct.pack('<I', w) and (w >> 23) & 0xff not in (0, 0xff): return abs(struct.unpack('<f', b)[0])
            raise SyntaxError('float literal %r: no matching constant in the asm' % x)
        return best

    def global_type(s, name):
        if name in s.globals: return s.globals[name]
        return I32

    def site_type(s, name):
        """(--width-facts, site facts v6) the type of this token's access: a mixed-width global's token takes the width
        of the instruction its row cites (width_audit checked it against the asm); every other token its global's type"""
        ws = s.opts.get('width_site')
        f = ws.get(getattr(name, 'site', None)) if ws else None
        t = s.global_type(name)
        if f is None or f[0] == 'width-kept' or f[2] == t.size: return t
        return {(1, 'sx'): I8, (1, 'zx'): U8, (2, 'sx'): I16, (2, 'zx'): U16, (1, '-'): U8, (2, '-'): U16, (4, 'sx'): I32, (4, 'zx'): U32, (4, '-'): I32}[(f[2], f[3])]

    def global_addr(s, name):
        m = re.match(r'_?(?:DAT|PTR_DAT|PTR)_([0-9a-f]{8})(?:_(\d+))?$', name)
        if not m:   # Ghidra's PTR_<pointee label>_<address> (2026-11-24: PTR_s_..._004ad380, a pointer to a string)
            mp = re.match(r'_?PTR_(?:\w*_)?([0-9a-f]{8})$', name)
            if mp: return int(mp.group(1), 16)
        if not m: raise SyntaxError('unknown identifier ' + name)
        if m.group(2) and name not in s.globals:   # Ghidra's piece name DAT_x_n (byte n of x): its type must be given
            raise SyntaxError('global piece %s needs --global %s=TYPE' % (name, name))
        return int(m.group(1), 16) + int(m.group(2) or 0)

    # lvalue descriptors: ('var', name, T) or ('mem', addr_expr, T) or ('sub', base_lv, off, T)
    def lvalue(s, e):
        k = e[0]
        if k == 'id':
            n = e[1]
            if n in s.mem_locals: a, t = s.mem_locals[n]; return ('mem', a, t)
            if n in s.vars: return ('var', n, s.vars[n])
            if re.match(r'_?(DAT|PTR_DAT)_', n) or re.match(r'_?PTR_(?:\w*_)?[0-9a-f]{8}$', n): return ('mem', '0x%xu32' % s.global_addr(n), s.site_type(n))
            ms = re.match(r's_\w*_([0-9a-f]{8})$', n)   # a string constant's bytes (pieces of it, 2026-11-24)
            if ms: return ('mem', '0x%xu32' % int(ms.group(1), 16), U8)
            raise SyntaxError('unknown variable ' + n)
        if k == 'un' and e[1] == '*':
            p = s.ex(e[2])
            if p[1].kind != 'ptr': raise SyntaxError('deref of non-pointer %r' % (e,))
            return ('mem', p[0], p[1].to)
        if k == 'idx':
            return s.lvalue(('un', '*', ('bin', '+', e[1], e[2], 'idx')))   # tagged: element-size scaling
        if k == 'member':
            m = re.match(r'_(\d+)_(\d+)_$', e[2])
            if not m:
                # a named field of a struct object in memory (a2m 2026-12-05)
                base = s.lvalue(e[1])
                if base[0] != 'mem' or base[2].kind != 'struct' or e[2] not in base[2].fields: raise SyntaxError('member ' + e[2])
                fo, ft = base[2].fields[e[2]]
                a = '%s.wrapping_add(%d)' % (base[1], fo) if fo else base[1]
                if isinstance(ft, tuple): return ('arrmem', a, ft[1])   # an array field: its address (decays)
                return ('mem', a, ft)
            off, ln = int(m.group(1)), int(m.group(2))
            base = s.lvalue(e[1])
            t = {1: U8, 2: U16, 4: U32}.get(ln)
            if t is None: t = U32  # 3-byte subpieces handled as masked u32
            # a piece of a constant-address global: the asm at that exact address gives its sign (movsx / movzx)
            mb = re.match(r'0x([0-9a-f]+)u32$', base[1]) if base[0] == 'mem' else None
            if mb and ln in (1, 2):
                g = s.globals.get('DAT_%08x' % (int(mb.group(1), 16) + off))
                if g is not None and g.kind == 'int' and g.size == ln: t = g
            # a piece of a parameter: the sign its stack load uses (asm_param_signs, 2026-11-24)
            mp = re.match(r'param_(\d+)$', base[1]) if base[0] == 'var' else None
            sg = None
            if mp and ln in (1, 2) and any(pn == base[1] for pn, _ in s.params):
                # the parameter's first stack word: 1 + the earlier parameters' sizes in words (an 8-byte one takes two)
                w0 = 1
                for pn, pt in s.params:
                    if pn == base[1]: break
                    w0 += max(1, (pt.size + 3) // 4)
                sg = s.opts.get('param_signs', {}).get((w0 + off // 4, off % 4, ln))
                if sg is not None: t = {(1, True): I8, (1, False): U8, (2, True): I16, (2, False): U16}[(ln, sg)]
            if s.opts.get('sf_piece') and ln in (1, 2) and 'sf' in s.opts and not getattr(s, 'piece_write', False):
                # --sf-piece (site facts v5, family piece): the extension the machine applies to this printed piece
                # READ: INT_SEXT signed, INT_ZEXT unsigned, another use (plain) the width as it is. Keyed by (line,
                # offset, length) and the ordinal among those; no row, or another number of rows than tokens, refuses
                sf = s.opts['sf']; key = getattr(e[2], 'ln', None)
                if 'piece' not in sf.get('fams', ()): raise SiteReject('no text row', 'a piece token and no text row lists the family `piece`')
                rows = sf['piece'].get(key)
                if key is None or not rows: raise SiteReject('piece', 'no piece row for _%d_%d_ of line %s' % (off, ln, key and key[0]))
                if len(rows) != e[2].cnt: raise SiteReject('piece', 'line %d prints _%d_%d_ %d times, %d piece rows' % (key[0], off, ln, e[2].cnt, len(rows)))
                row = (rows[e[2].rank],)
                if row[0] == 'piece-mixed':   # signed and unsigned (or signed and a call / store) direct users: today's read, noted
                    s.opts.setdefault('piece_notes', []).append('_%d_%d_ of line %d: mixed signed/unsigned users, kept as today' % (off, ln, key[0]))
                elif row[0] != 'piece-plain':
                    want = {(1, True): I8, (1, False): U8, (2, True): I16, (2, False): U16}[(ln, row[0] == 'piece-sext')]
                    if sg is not None and sg != (row[0] == 'piece-sext'):
                        raise SiteReject('disagreement', 'the piece row of _%d_%d_ of line %d says %s, the parameter scan the other sign' % (off, ln, key[0], row[0]))
                    t = want
            return ('sub', base, off, ln, t)
        if k == 'cast':   # (T)lvalue as an lvalue: reinterpret (rare); only for same-size int types
            lv = s.lvalue(e[2])
            if lv[0] == 'mem': return ('mem', lv[1], e[1])
            return lv
        raise SyntaxError('not an lvalue: %r' % (e,))

    def read_lv(s, lv):
        if lv[0] == 'var': return (lv[1], lv[2])
        if lv[0] == 'mem':
            t = lv[2]
            if t.kind == 'ptr': return ('mem.u32(%s)' % lv[1], t)
            if t.kind == 'void': raise SyntaxError('void read')
            if t.kind == 'float' and t.size == 10: raise SyntaxError('--x87-ext: a float10 in memory (%s) is not supported' % lv[1])
            if t.kind == 'float': return ('(mem.f%d(%s) as f64)' % (8 * t.size, lv[1]), t)
            if t.rust() == 'i8': return ('(mem.u8(%s) as i8)' % lv[1], t)
            return ('mem.%s(%s)' % (t.rust(), lv[1]), t)
        if lv[0] == 'sub':
            _, base, off, ln, t = lv
            if base[0] == 'mem':
                if ln == 3:
                    return ('(mem.u32(%s.wrapping_add(%d)) & 0xffffff)' % (base[1], off), U32)
                return ('mem.%s(%s.wrapping_add(%d))' % (t.rust(), base[1], off), t)
            bv = s.read_lv(base)
            # an 8-byte base (undefined8 / longlong, e.g. a `<param>._4_2_` piece) shifts as u64, not as u32
            if bv[1].kind == 'float':   # a piece of a float variable: its bits (module 4: doubles written in 32-bit halves, fild/fistp slots)
                if bv[1].size == 10: raise SyntaxError('--x87-ext: a byte piece of a float10 variable is not supported')
                v = fbits(bv, 8 if bv[1].size == 8 else 4)
            else:
                v = s.conv(bv, T('int', 8, False))[0] if (bv[1].kind == 'int' and bv[1].size == 8) else s.conv(bv, U32)[0]
            mask = (1 << (8 * ln)) - 1
            return ('(((%s >> %d) & 0x%x) as %s)' % (v, 8 * off, mask, t.rust()), t)   # parenthesised: a following .method() (module 4)

    def write_lv(s, lv, v):
        """statement string writing value v (already a (expr, T)) to lv, converted to its type"""
        m = re.fullmatch(r'__c2rs_nan_bits_store_only!\((0x[0-9a-f]{8}u32)\)', v[0])
        if m:   # (site facts v5) a NaN-shaped constant stored to a float-typed place: the bits, as the machine stores them
            if lv[0] != 'mem' or lv[2].kind != 'float' or lv[2].size != 4: raise SyntaxError('NaN constant stored to something that is not an f32 in memory')
            return 'mem.set_u32(%s, %s);' % (lv[1], m.group(1))
        # rule 3b is asked only where the code below would otherwise CONVERT the value (the older rules for uncast
        # copies come first and keep their text: with the option on, an accepted function changes only where it was
        # wrong)
        def boundary(v, to):
            b = s.sf_boundary(v, to, 'call result' if getattr(s, 'sf_rhs_call', False) else 'assign', lv[1][:40] if lv[0] == 'var' else 'memory')
            return v if b is None else b
        if lv[0] == 'var':
            t = lv[2]
            if t.kind == 'float' and t.size == 4 and (re.match(r'(local_|[a-z]+Stack_)[0-9a-f]+$', lv[1]) or lv[1] in s.opts.get('f32vars', ())):
                # (--f32vars: register-named locals the asm spills to a 4-byte stack slot, read from the asm per function)
                # a Ghidra STACK local (local_XX: the asm keeps it in a stack slot): every store is a 4-byte fstp,
                # rounded to f32; register values (fVarN) stay f64
                return '%s = ((%s) as f32 as f64);' % (lv[1], s.conv(boundary(v, t), t)[0])
            if t.kind == 'float' and v[1].kind == 'int' and v[1].size == t.size and t.size in (4, 8):
                # an uncast integer of the same width assigned to a float variable: a bit reinterpretation (Ghidra prints
                # numeric conversions as casts; e.g. `<x> = CONCAT44(<x>._4_4_, <int>)` on a double)
                bits = s.conv(v, T('int', t.size, False))[0]
                return '%s = (f%d::from_bits(%s) as f64);' % (lv[1], 8 * t.size, bits)
            mf = re.fullmatch(r'\(mem\.f32\((0x[0-9a-f]+u32)\) as f64\)', v[0])
            # class fix (2026-11-24, `<int> = (&<global>)[*(byte *)(...)]`, asm: mov): the same for an
            # indexed f32 load (any address expression, one balanced load)
            if not mf and v[0].startswith('(mem.f32(') and v[0].endswith(') as f64)'):
                inner, depth, ok = v[0][len('(mem.f32('):-len(') as f64)')], 0, True
                for ch in inner:
                    depth += (ch == '(') - (ch == ')')
                    if depth < 0: ok = False; break
                if ok and depth == 0: mf = re.match(r'(.*)', inner, re.S)
            if mf and v[1].kind == 'float' and v[1].size == 4 and t.kind in ('int', 'ptr') and (t.kind == 'ptr' or t.size == 4):
                # an uncast f32 global assigned to a dword variable: a bit copy, as for stores (2026-11-18 rule); module 4
                # `<uint> = <global>` (asm: mov eax,[addr]); a numeric conversion would carry a cast
                return '%s = mem.u32(%s) as %s;' % (lv[1], mf.group(1), 'u32' if t.kind == 'ptr' else t.rust())
            return '%s = %s;' % (lv[1], s.conv(boundary(v, lv[2]), lv[2])[0])
        if lv[0] == 'mem':
            t = lv[2]
            if t.kind == 'float' and t.size == 10: raise SyntaxError('--x87-ext: a float10 in memory (%s) is not supported' % lv[1])
            if t.kind == 'float':   # fstp to memory: rounded to the stored width (RC = nearest)
                fv = s.conv(boundary(v, t), t)[0]
                if re.search(r'\(mem[,)]', fv):
                    return '{ let __a = %s; let __v = %s; mem.set_f%d(__a, __v as f%d); }' % (lv[1], fv, 8 * t.size, 8 * t.size)
                return 'mem.set_f%d(%s, (%s) as f%d);' % (8 * t.size, lv[1], fv, 8 * t.size)
            tt = U32 if t.kind == 'ptr' else U8 if t.rust() == 'i8' else t
            mf = re.fullmatch(r'\(mem\.f32\((0x[0-9a-f]+u32)\) as f64\)', v[0])
            # class fix (2026-11-24, `<int> = (&<global>)[*(byte *)(...)]`, asm: mov): the same for an
            # indexed f32 load (any address expression, one balanced load)
            if not mf and v[0].startswith('(mem.f32(') and v[0].endswith(') as f64)'):
                inner, depth, ok = v[0][len('(mem.f32('):-len(') as f64)')], 0, True
                for ch in inner:
                    depth += (ch == '(') - (ch == ')')
                    if depth < 0: ok = False; break
                if ok and depth == 0: mf = re.match(r'(.*)', inner, re.S)
            if mf and v[1].kind == 'float' and v[1].size == 4 and t.size == 4:
                # an uncast f32 global stored to a dword slot: Ghidra prints every float->int conversion as a cast,
                # so this is a plain dword copy (`mov ecx,[G]; mov [D],ecx`), bits kept
                return 'mem.set_%s(%s, mem.%s(%s));' % (tt.rust(), lv[1], tt.rust(), mf.group(1))
            if v[1].kind == 'float' and v[1].size == 10 and tt.kind == 'int' and tt.size == 4:   # --x87-ext: fstp DWORD of a float10
                return 'mem.set_%s(%s, (%s).to_f32(%s).to_bits() as %s);' % (tt.rust(), lv[1], v[0], X87_CW, tt.rust())
            raw = getattr(s, 'raw_bits', {}).get(v[0]) if s.opts.get('sf_raw_pack') else None
            if raw is not None and v[1].kind == 'float' and tt.kind == 'int' and tt.size == 4:
                # --sf-raw-pack: the value a cast-bits row made from integer bits, stored to a dword slot as those bits
                # (no f32 -> f64 -> f32 round trip, which canonicalises NaN patterns); a name also used as a float refuses
                name = getattr(s, 'lhs_name', None)
                if name is None or name in s.opts.get('raw_pack_mixed', ()):
                    # refused: the site keeps today's translation, with a note (a name used both ways, or no C name)
                    s.opts.setdefault('raw_pack_notes', []).append('%s (line %s): %s, kept as today' % (name or lv[1][:40], getattr(s, 'cur_sl', '?'), 'no C name' if name is None else 'also used as a float value'))
                    raw = None
            if raw is not None and v[1].kind == 'float' and tt.kind == 'int' and tt.size == 4:
                return 'mem.set_%s(%s, ((%s) as u32) as %s);' % (tt.rust(), lv[1], raw, tt.rust())
            if v[1].kind == 'float' and tt.kind == 'int' and tt.size == 4:
                # any uncast float stored to a dword slot is an `fstp DWORD`: the f32 bits (generalised 2026-11-23, module 4
                # `<global>[k] = <float>` into an undefined4 array; Ghidra prints numeric conversions as casts)
                return 'mem.set_%s(%s, ((%s) as f32).to_bits() as %s);' % (tt.rust(), lv[1], s.conv(v, T('float', 8))[0], tt.rust())
            val = s.conv(boundary(v, tt), tt)[0]
            if re.search(r'\(mem[,)]', val):   # the value calls a function that takes mem: evaluate it first (one borrow at a time)
                # (address first, as in the plain form; where the address itself reads memory the call may change,
                # the order must be checked against the asm: so far only constant addresses take this path)
                return '{ let __a = %s; let __v = %s; mem.set_%s(__a, __v); }' % (lv[1], val, tt.rust())
            return 'mem.set_%s(%s, %s);' % (tt.rust(), lv[1], val)
        if lv[0] == 'sub':
            _, base, off, ln, t = lv
            if base[0] == 'mem':
                if ln == 3:   # 3-byte piece: low 2 bytes, then the third (little endian)
                    return ('{ let __a = (%s).wrapping_add(%d); let __v = %s; mem.set_u16(__a, __v as u16); '
                            'mem.set_u8(__a.wrapping_add(2), (__v >> 16) as u8); }' % (base[1], off, s.conv(v, U32)[0]))
                val = s.conv(v, t)[0]
                if re.search(r'\(mem[,)]', val):   # class fix (a2m 2026-12-04, reGranwich): as the plain store above, one borrow at a time
                    return '{ let __a = (%s).wrapping_add(%d); let __v = %s; mem.set_%s(__a, __v); }' % (base[1], off, val, t.rust())
                return 'mem.set_%s(%s.wrapping_add(%d), %s);' % (t.rust(), base[1], off, val)
            bt = base[2]
            cur = s.conv(s.read_lv(base), U32)[0]
            mask = ((1 << (8 * ln)) - 1) << (8 * off)
            nv = '((%s & 0x%x) | (((%s as u32) << %d) & 0x%x))' % (cur, 0xffffffff ^ mask, s.conv(v, U32)[0], 8 * off, mask)
            return s.write_lv(base, (nv, U32))

    def ex(s, e):
        """expression -> (rust_expr, T); side effects inside blocks"""
        k = e[0]
        if k == 'fnum':   # a float literal: the exact constant of the asm (fconst), not Ghidra's printed digits
            return ('f64::from_bits(0x%016xu64)' % struct.unpack('<Q', struct.pack('<d', s.fconst(e[1])))[0], T('float', 8))
        if k == 'num':
            n = e[1]
            if n > 0xffffffff:   # a 64-bit constant (2026-11-24, 0x41e950 `& 0xffffff00ffffffff`)
                return ('0x%xu64' % n, T('int', 8, False))
            return (('0x%x' % n) + ('u32' if n > 0x7fffffff else 'i32') if n > 9 else str(n) + ('u32' if n > 0x7fffffff else 'i32'),
                    U32 if n > 0x7fffffff else I32)
        if k == 'id':
            n = e[1]
            if n in ('true', 'false'): return (n, BOOL)
            if n in s.arrays:
                a, t = s.mem_locals[n]; return (a, T('ptr', to=t))
            if n in s.vars or n in s.mem_locals or re.match(r'_?(DAT|PTR_DAT)_', n) or re.match(r'_?PTR_(?:\w*_)?[0-9a-f]{8}$', n):
                return s.read_lv(s.lvalue(e))
            m = re.match(r'(?:FUN|LAB)_([0-9a-f]{8})$', n)
            if m:   # a function (or a code label: a callback inside a function) used as a value (its address, e.g. a callback table entry; 2026-11-24, 0x425b50)
                return ('0x%su32' % m.group(1).lstrip('0'), T('ptr', to=VOID))
            m = re.match(r's_\w*_([0-9a-f]{8})$', n)
            if m:   # Ghidra's name of a string literal in the exe's data: the name is the string's address (char *)
                return ('0x%su32' % m.group(1).lstrip('0'), T('ptr', to=I8))
            m = re.fullmatch(r'NAN_BITS_([0-9a-f]{8})', n)
            if m:   # a NaN-shaped constant with its bits from the site facts (nan_value_bits): only valid as the source of an f32 store to memory, which writes the bits (write_lv); a NaN carried through float conversions need not keep its payload
                return ('__c2rs_nan_bits_store_only!(0x%su32)' % m.group(1), T('float', 4))
            m = re.fullmatch(r'(\w+)_exref', n)
            if m:   # (a2m 2026-12-10) the ADDRESS of an import used as a value (Ghidra: <import name>_exref), e.g. a
                # library function handed to another call as a callback. The port's host gives every such entry a
                # token; the per-game table (--exref) maps the import name to it. Fail closed: no table, or a name
                # that is not in it, stops the function.
                tab = s.opts.get('exref')
                if tab is None: raise SyntaxError('import address %s: no --exref table given' % n)
                if m.group(1) not in tab: raise SyntaxError('import address %s: not in the --exref table' % n)
                return ('0x%xu32' % tab[m.group(1)], T('ptr', to=VOID))
            raise SyntaxError('unknown identifier ' + n)
        if k == 'cast':
            t = e[1]
            if 'cast' in s.opts.get('sf', ()):
                s.sf_is_conv = False
                r = s.cast_fact(t, e[2])
                if r is not None: return r
            # --sf-conv-wins 1: a cast whose rows all say `cast-conv` is a conversion; the class fixes below, which guess a bit
            # copy from the look of the code, are not asked (seen in another game's code: `fild [edx-8]` after `add edx,8`)
            proven = getattr(s, 'sf_is_conv', False) and s.opts.get('sf_conv_wins')
            s.sf_is_conv = False
            # class fix (2026-11-18): a memory load cast at once to a narrower integer, `(short)*(int *)p`, reads only
            # the low bytes (little-endian: same address); the full-width read touched bytes the code never uses
            # (reader-check false positives at 0x434cd0, 0x44e400, 0x436ff0)
            if t.kind == 'int' and t.size in (1, 2) and (e[2][0] in ('idx',) or (e[2][0] == 'un' and e[2][1] == '*')):
                try: lv = s.lvalue(e[2])
                except SyntaxError: lv = None
                if lv and lv[0] == 'mem' and lv[2].kind == 'int' and lv[2].size > t.size:
                    return s.read_lv(('mem', lv[1], t))
            # class fix (2026-11-23, 0x40fc00, found by fnsweep): `(float)((uint)F | K)` with a float F is a bit operation on
            # the stored float word (asm: mov eax,[x]; or al,K; mov [x],eax), not a float -> int -> float conversion
            x = e[2]
            if not proven and t.kind == 'float' and x[0] == 'bin' and x[1] in ('|', '&', '^') and x[2][0] == 'cast' \
                    and x[2][1].kind == 'int' and x[2][1].size == 4:
                fv = s.ex(x[2][2])
                if fv[1].kind == 'float':
                    kv = s.conv(s.ex(x[3]), U32)
                    return ('(f32::from_bits(((%s) as f32).to_bits() %s (%s)) as f64)' % (fv[0], x[1], kv[0]), T('float', 4))
            # class fix (2026-11-24, see asm_fi_disps): `(float)p[k]` of a 4-byte integer load at a displacement no fi*
            # instruction of the function uses is a bit copy of a float field
            # (plain globals excluded, 2026-11-24: a float conversion of the global 0x7bd964 in 0x40d1a0 is a real fild of a stack copy the
            # compiler makes with mov, so the global's own address never appears in an fi* operand)
            if not proven and t.kind == 'float' and t.size == 4 and x[0] != 'id' and s.fieldbits(x):
                lv = s.lvalue(x)
                return ('(f32::from_bits(mem.u32(%s)) as f64)' % lv[1], T('float', 4))
            # class fix (2026-11-23, a hang): `(double)CONCAT44(<x>._4_4_, n)` stores n into the low dword of
            # a double slot (asm: mov [esp+x],reg), a bit reinterpretation; a numeric conversion made the loop count garbage
            if not proven and t.kind == 'float' and t.size == 8 and x[0] == 'call' and x[1][0] == 'id' and x[1][1] == 'CONCAT44':
                return ('f64::from_bits(%s)' % s.ex(x)[0], T('float', 8))
            v = s.ex(e[2])
            s.sf_explicit = v   # --site-facts: the conversion of this value below is the printed cast, not an implied one
            # class fix (2026-12-05, reGranwich 0x408990 / 0x408d00): the compiler reuses a pointer parameter's stack slot
            # for a float (fstp DWORD [esp+param]); Ghidra prints `p = (float *)<float expr>` and `(float)p`. A numeric
            # conversion between a pointer and a float never occurs in C, so both are the f32 bits of the slot
            if t.kind == 'ptr' and v[1].kind == 'float': return (fbits(v, 4), t)
            if t.kind == 'float' and t.size == 4 and v[1].kind == 'ptr': return ('(f32::from_bits(%s) as f64)' % v[0], T('float', 4))
            if t.kind == 'ptr': return (s.conv(v, U32)[0], t)
            if t.kind == 'void': return v
            if t.kind == 'float' and v[1].kind == 'float' and t.size == 10: return s.conv(v, t)   # --x87-ext: (float10) of a value
            if t.kind == 'float' and v[1].kind == 'float' and v[1].size == 10: return s.x87_cast(e, t, v)   # --x87-ext: site check
            # --narrow-casts (opt-in, default off; 2026-12-06): an EXPLICIT narrowing cast in the
            # text, (float) of a double / float10 value, is a real f32 rounding where the original goes through a 4-byte
            # slot (fst/fstp m32 then reload; the x87 oracle showed it). Implicit conversions keep the x87-register rule.
            # Sites are numbered in parse order per function (0, 1, ...); 'all' or a comma list of the allowed ordinals,
            # which a port takes from the site check (a store to a 4-byte operand at the cast's defining op).
            if t.kind == 'float' and t.size == 4 and v[1].kind == 'float' and v[1].size > 4 and 'narrow' in s.opts:
                ids = s.__dict__.setdefault('narrow_ids', {})
                k_site = ids.setdefault(id(e), len(ids))   # stable when an expression is translated more than once
                fire = s.opts['narrow'] == 'all' or k_site in s.opts['narrow']
                if k_site == len(ids) - 1 and k_site not in s.opts.setdefault('narrow_seen', set()):
                    s.opts['narrow_seen'].add(k_site)
                    s.opts.setdefault('narrow_rows', []).append((k_site,) + getattr(t, 'pos', (0, 0)) + (int(fire),))
                if fire:
                    return ('((%s) as f32 as f64)' % v[0], t)
            return s.conv(v, t)
        if k == 'un':
            op = e[1]
            if op == '*': return s.read_lv(s.lvalue(e))
            if op == '&':
                x = e[2]
                mc = re.match(r'(?:FUN|LAB)_([0-9a-f]{8})$', x[1]) if x[0] == 'id' else None
                if mc: return ('0x%su32' % mc.group(1).lstrip('0'), T('ptr', to=VOID))   # &code: its address (2026-11-24)
                if x[0] == 'id' and (re.match(r'_?(DAT|PTR_DAT)_', x[1]) or re.match(r'_?PTR_(?:\w*_)?[0-9a-f]{8}$', x[1])):
                    return ('0x%xu32' % s.global_addr(x[1]), T('ptr', to=s.global_type(x[1])))
                if x[0] == 'id' and x[1] in s.mem_locals:
                    a, t = s.mem_locals[x[1]]; return (a, T('ptr', to=t))
                lv = s.lvalue(x)
                if lv[0] == 'mem': return (lv[1], T('ptr', to=lv[2]))
                raise SyntaxError('& of %r' % (x,))
            v = s.ex(e[2])
            if op == '!': return ('(!%s)' % s.truth(v)[0], BOOL)
            v = s.promote(v)
            if v[1].kind == 'float' and v[1].size == 10 and op == '-': return ('(%s).fchs(%s)' % (v[0], X87_CW), v[1])   # --x87-ext
            if v[1].kind == 'float' and op == '-': return ('(-%s)' % v[0], v[1])
            if op == '-': return ('%s.wrapping_neg()' % v[0], v[1])
            if op == '~': return ('(!%s)' % v[0], v[1])   # parenthesised: a following .method() must not bind first (2026-11-23, 0x407970 ~x + 1)
        if k == 'bin':
            op, a, b = e[1], e[2], e[3]
            if op in ('&&', '||'):
                return ('(%s %s %s)' % (s.truth(s.ex(a))[0], op, s.truth(s.ex(b))[0]), BOOL)
            va, vb = s.ex(a), s.ex(b)
            if op in ('==', '!=') and (va[1].kind == 'float' or vb[1].kind == 'float') and s.opts.get('sf') is not None and getattr(op, 'ln', None) is not None:
                # (site facts v5, family fcmp) the text prints a float compare where the machine compares the BITS of
                # the operands (P-code INT_EQUAL / INT_NOTEQUAL: `mov eax,[x]; cmp eax,ecx`). No x87 compare happens,
                # so no NaN class applies, and -0.0 differs from 0.0. The row at the token's position says so.
                row = s.opts['sf']['fcmp'].get((op.ln, op.rank))
                if row is not None:
                    s.opts['sf']['fcmp_seen'].add((op.ln, op.rank)); sz = row[0]
                    if (op == '==') != (row[1] == 'INT_EQUAL'): raise SiteReject('disagreement', 'the fcmp row of token %d of line %d says %s, the text prints %s' % (op.rank, op.ln, row[1], op))
                    def bits(v):
                        if v[1].kind != 'float': return s.conv(v, T('int', sz, False))[0]
                        if v[1].size == 10: raise SiteReject('x87', 'a bit compare of a 10-byte float on line %d' % op.ln)
                        # a value c2rs holds wider than the compared slot is rounded to the slot's float width first (as rule 7); a narrower one cannot fill the slot
                        if v[1].size < sz and not re.fullmatch(r'\(?-?[0-9.]+(?:e-?[0-9]+)?(?:f64)?\)?', v[0]): raise SiteReject('size', 'a bit compare of %d bytes with an operand of %d bytes on line %d' % (sz, v[1].size, op.ln))
                        mf = re.fullmatch(r'\(mem\.f32\((.*)\) as f64\)', v[0]) if sz == 4 else None
                        if mf and mf.group(1).count('(') == mf.group(1).count(')'): return 'mem.u32(%s)' % mf.group(1)   # the stored bits themselves (a float round trip would quiet a signalling NaN)
                        return fbits(v, sz)
                    return ('(%s %s %s)' % (bits(va), op, bits(vb)), BOOL)
            if (va[1].kind == 'float' and va[1].size == 10) or (vb[1].kind == 'float' and vb[1].size == 10): return s.x87_bin(op, va, vb)   # --x87-ext
            if va[1].kind == 'float' or vb[1].kind == 'float':   # x87 arithmetic: f64 (53-bit precision)
                F = T('float', 8); fa, fb = s.conv(va, F)[0], s.conv(vb, F)[0]
                if op in ('==', '!=', '<', '>', '<=', '>='):
                    # x87 compare (review 2026-11-30 D2): its result on an unordered (NaN) operand is the original's, from the
                    # decompile made with the NaN terms kept (--nan); a compare with no known class stops the translation
                    cls = s.opts.get('nancls', {}).get(getattr(op, 'idx', None))
                    if cls not in ('T', 'F'):
                        raise SyntaxError('float compare %r (operator %s) has no x87 NaN class: give --nan, or a --nanclass override' % (op, getattr(op, 'idx', None)))
                    return ('crate::gen::c_fcmp(%s, %s, %d, %s)' % (fa, fb, REL_OPS.index(op), 'true' if cls == 'T' else 'false'), BOOL)
                if op in ('+', '-', '*', '/'):
                    # --fpu24 1 (a2m 2026-12-07): the original runs with the x87 control word at 24-bit precision
                    # (0x007f), which rounds the result of every add / subtract / multiply / divide (and fsqrt: the call
                    # table c2rs_calls/fpu24.py for SQRT) to a 24-bit significand, keeping the wide exponent range.
                    # Loads, sign changes, compares and conversions are not rounded. The operands here are f64 values
                    # (exact for the helpers); a float10 operand never comes here with --x87-ext (x87_bin: the X80
                    # operation under the port's control word). Default off: f64 (53-bit).
                    if s.opts.get('fpu24'):
                        return ('a2m_x87::fast::%s24(%s, %s)' % ({'+': 'add', '-': 'sub', '*': 'mul', '/': 'div'}[op], fa, fb), F)
                    return ('(%s %s %s)' % (fa, op, fb), F)
                raise SyntaxError('float operator ' + op)
            # `&DAT_x + n`: Ghidra writes this form for UNTYPED (byte) symbols and scales n itself (`+ i * 4`,
            # `+ id * 0x10`); the element type of x seen in the asm applies only to the index form (&DAT_x)[i]
            # class fix (2026-11-24, `&<global> + i * 5` with the global an undefined4 = 20 bytes): when the
            # decompiler declares the symbol with a sized type (--ghidra-types), n counts elements of that size
            written = len(e) == 4   # not the lowered form of an index expression (&DAT_x)[i]
            gsz = s.opts.get('gsize', {})
            def addr_elem(x):
                n = x[2][1].lstrip('_'); k = gsz.get(n, 1)
                return T('ptr', to={1: U8, 2: U16, 4: U32, 8: T('int', 8, False)}[k])
            if written and op in ('+', '-') and a[0] == 'un' and a[1] == '&' and a[2][0] == 'id' and re.match(r'_?DAT_', a[2][1]):
                va = (va[0], addr_elem(a))
            if written and op == '+' and b[0] == 'un' and b[1] == '&' and b[2][0] == 'id' and re.match(r'_?DAT_', b[2][1]):
                vb = (vb[0], addr_elem(b))
            # pointer arithmetic
            if op in ('+', '-') and va[1].kind == 'ptr' and vb[1].kind != 'ptr':
                n = s.conv(s.promote(vb), U32)[0]; sz = va[1].elem_size()
                f = 'wrapping_add' if op == '+' else 'wrapping_sub'
                return ('%s.%s(%s.wrapping_mul(%d))' % (va[0], f, n, sz), va[1])
            if op == '+' and vb[1].kind == 'ptr':
                return s.ex(('bin', '+', b, a))
            if op == '-' and va[1].kind == 'ptr' and vb[1].kind == 'ptr':
                return ('((%s.wrapping_sub(%s) as i32) / %d)' % (va[0], vb[0], va[1].elem_size()), I32)
            if op in ('==', '!=', '<', '>', '<=', '>='):
                if va[1].kind == 'ptr' or vb[1].kind == 'ptr':
                    return ('(%s %s %s)' % (s.conv(va, U32)[0], op, s.conv(vb, U32)[0]), BOOL)
                # class fix (2026-11-24, `<param>[k] == -1` with the parameter an undefined2 *): Ghidra writes the
                # x86 `cmp word/byte, -1` as a narrow unsigned operand against a negative literal; promoted, it could never
                # be equal. ==/!= of an unsigned 8/16-bit operand and a negative literal compares at that width.
                if op in ('==', '!='):
                    for x, lit, vx in ((va, b, vb), (vb, a, va)):
                        if x[1].kind == 'int' and not x[1].signed and x[1].size in (1, 2) and lit[0] == 'un' and lit[1] == '-' and lit[2][0] == 'num':
                            nt = I16 if x[1].size == 2 else I8
                            return ('((%s as %s) as i32 %s %s)' % (x[0], nt.rust(), op, s.promote(vx)[0]), BOOL)
                pa, pb, t = s.arith_pair(va, vb)
                return ('(%s %s %s)' % (pa[0], op, pb[0]), BOOL)
            if op in ('<<', '>>'):
                pa = s.promote(va); pb = s.conv(s.promote(vb), U32)
                if op == '>>' and 'shift' in s.opts.get('sf', ()) and isinstance(op, ShiftOp):
                    return s.shift_fact(op, va, pa, pb)
                f = 'wrapping_shl' if op == '<<' else 'wrapping_shr'
                if isinstance(op, ShiftOp) and s.opts.get('shift_report'):   # report only: what this right shift is
                    # zx: a narrower unsigned operand, zero-extended by the promotion; nn: masked by a non-negative
                    # constant (`(x & 0x60) >> 5`). Either value is never negative, so sar and shr agree there.
                    how = 'sar' if (pa[1].kind == 'int' and pa[1].signed) else 'shr'
                    if va[1].kind == 'int' and not va[1].signed and va[1].size < 4: how = 'zx'
                    elif a[0] == 'bin' and a[1] == '&' and any(x[0] == 'num' and isinstance(x[1], int) and 0 <= x[1] < 0x80000000 for x in (a[2], a[3])): how = 'nn'
                    s.opts.setdefault('shift_rows', {})[(op.ln, op.rank)] = how   # rank as ShiftSites.java: among all `>>`/`>>=` of the line
                return ('%s.%s(%s)' % (pa[0], f, pb[0]), pa[1])
            pa, pb, t = s.arith_pair(va, vb)
            if op in ('/', '%') and s.opts.get('div_asm'): pa, pb, t = s.div_sign(op, b, pa, pb, t)
            if op == '+': return ('%s.wrapping_add(%s)' % (pa[0], pb[0]), t)
            if op == '-': return ('%s.wrapping_sub(%s)' % (pa[0], pb[0]), t)
            if op == '*': return ('%s.wrapping_mul(%s)' % (pa[0], pb[0]), t)
            if op == '/': return ('c_div_%s(%s, %s)' % (t.rust(), pa[0], pb[0]), t)
            if op == '%': return ('c_rem_%s(%s, %s)' % (t.rust(), pa[0], pb[0]), t)
            if op in ('&', '|', '^'): return ('(%s %s %s)' % (pa[0], op, pb[0]), t)
            raise SyntaxError('op ' + op)
        if k == '?:':
            c = s.truth(s.ex(e[1]))[0]; a = s.ex(e[2]); b = s.ex(e[3])
            if any(x[1].kind == 'float' and x[1].size == 10 for x in (a, b)): raise SyntaxError('--x87-ext: float10 operands of ?: are not supported')
            pa, pb, t = s.arith_pair(a, b)
            return ('(if %s { %s } else { %s })' % (c, pa[0], pb[0]), t)
        if k == 'asg':
            st = s.asg_stmt(e)
            lv = s.lvalue(e[2])
            return ('{ %s %s }' % (st, s.read_lv(lv)[0]), s.read_lv(lv)[1])
        if k == 'comma':
            st = s.stmt_of_expr(e[1])
            v = s.ex(e[2])
            return ('{ %s %s }' % (st, v[0]), v[1])
        if k == 'member':
            lv = s.lvalue(e)
            if lv[0] == 'arrmem': return (lv[1], T('ptr', to=lv[2]))
            return s.read_lv(lv)
        if k == 'idx':
            return s.read_lv(s.lvalue(e))
        if k == 'call': return s.call(e)
        if k in ('preinc', 'postinc'):
            lv = s.lvalue(e[2]); cur = s.read_lv(lv)
            one = ('1i32', I32)
            if cur[1].kind == 'ptr': nv = ('%s.wrapping_%s(%d)' % (cur[0], 'add' if e[1] == '++' else 'sub', cur[1].elem_size()), cur[1])
            else:
                pa, pb, t = s.arith_pair(cur, one)
                nv = ('%s.wrapping_%s(%s)' % (pa[0], 'add' if e[1] == '++' else 'sub', pb[0]), t)
            s.tmp += 1; tv = '_t%d' % s.tmp
            if k == 'preinc': return ('{ %s %s }' % (s.write_lv(lv, nv), s.read_lv(lv)[0]), cur[1])
            return ('{ let %s = %s; %s %s }' % (tv, cur[0], s.write_lv(lv, nv), tv), cur[1])
        raise SyntaxError('expr %r' % (e,))

    def call(s, e):
        f = e[1]
        if f[0] == 'cast': f = f[2]
        if f == ('id', 'NAN') and len(e[2]) == 1:
            # `NAN(x)`, the unordered test of a decompile made with the NaN terms kept (P-code FLOAT_NAN): only with
            # --nan-explicit, where the input is such a text. x is unordered with itself exactly when it is a NaN.
            if not s.opts.get('nan_explicit'): raise SyntaxError('NAN(x) in the input: a decompile with the NaN terms kept needs --nan-explicit')
            v = s.ex(e[2][0])
            if v[1].kind != 'float': raise SyntaxError('NAN() of a value that is not a float')
            if v[1].size == 10: return ('!(%s).fcmp(%s, %d, false)' % (s.conv(v, F80)[0], s.conv(v, F80)[0], REL_OPS.index('==')), BOOL)
            return ('(%s).is_nan()' % s.conv(v, T('float', 8))[0], BOOL)
        # a call through a cast function pointer in the exe's data (2026-11-24, the loader's mode-dependent callback at
        # 0x4ac118): the cast inside the
        # dereference is dropped, and PTR_<label>_<addr> names count like PTR_<addr>
        if f[0] == 'un' and f[1] == '*' and f[2][0] == 'cast': f = ('un', '*', f[2][2])
        if f[0] == 'un' and f[1] == '*' and f[2][0] == 'id' and re.match(r'_?(?:DAT|PTR(?:_\w+?)?)_[0-9a-f]{8}$', f[2][1]):   # PTR_: typed GL slots (module 4)
            # `(*DAT_x)(args)`: a call through a function pointer in the exe's data (the renderer's back-end table
            # 0x4b1a74..0x4b1aa4): the host's `indirect` hook, by contract writing nothing the simulation reads
            # arguments as the stack words the caller pushes (class fix 2026-11-23, module 4 GL slots): a float argument
            # is rounded to f32 (`(x as f32).to_bits()`; before, the f64 bits were truncated), a double takes two words
            words = []
            # a GL slot with a known prototype (--glslots / --glprotos, module 4): each argument converted to the declared
            # parameter type, as the C compiler did (literals like 1.0 are doubles in C; glClearColor takes floats)
            proto = s.opts.get('glproto', {}).get(int(f[2][1][-8:], 16))
            for ai, x in enumerate(e[2]):
                v = s.ex(x)
                pt = proto[ai] if proto and ai < len(proto) else None
                if pt == 'float':
                    # an integer memory load handed to a float GL parameter that no fi* instruction converts is the word's
                    # own bits (`push dword [0x6235e0]`: the fade's float words, 2026-11-24 logo screens drew at z = -1e9)
                    if v[1].kind == 'int' and v[1].size == 4 and s.fieldbits(x):
                        if 'cast' in s.opts.get('sf', ()): s.sf_boundary(v, T('float', 4), 'arg', 'slot %s#%d (asm agrees)' % (f[2][1], ai))
                        words.append('(%s) as u32' % v[0]); continue
                    if 'cast' in s.opts.get('sf', ()) and v[1].kind in ('int', 'ptr'):
                        # rule 3b at a slot with a declared prototype (the prototype is the call table of this call):
                        # an integer value handed to a float parameter without a printed cast is its bits. Where the
                        # asm evidence was asked for and says a fi* instruction converts that load, the two disagree.
                        if s.opts.get('fi_disps') is not None and x[0] in ('idx', 'un', 'id'):
                            raise SiteReject('asm conflict', 'argument %d of the slot %s: no printed cast, but the asm rule does not call it a bit copy' % (ai, f[2][1]))
                        b = s.sf_boundary(v, T('float', 4), 'arg', 'slot %s#%d' % (f[2][1], ai))
                        words.append('(%s) as u32' % s.as_int(v)[0]); continue
                    words.append('((%s) as f32).to_bits()' % (s.conv(v, T('float', 8))[0] if v[1].kind == 'float' else '(%s) as f64' % s.conv(v, I32)[0]))
                    continue
                if pt == 'double':
                    dv = s.conv(v, T('float', 8))[0] if v[1].kind == 'float' else '(%s) as f64' % s.conv(v, I32)[0]
                    words += ['((%s) as f64).to_bits() as u32' % dv, '(((%s) as f64).to_bits() >> 32) as u32' % dv]
                    continue
                if pt in ('uint', 'int', 'ptr', 'byte') and v[1].kind == 'float':
                    raise SyntaxError('float argument %d to an integer GL parameter (slot %s)' % (ai, f[2][1]))
                if v[1].kind == 'float' and v[1].size == 8:
                    words += ['((%s) as f64).to_bits() as u32' % v[0], '(((%s) as f64).to_bits() >> 32) as u32' % v[0]]
                elif v[1].kind == 'float':
                    words.append(fbits(v, 4))
                else:
                    words.append(s.conv(s.as_int(v), U32)[0])
            args = ', '.join(words)
            return ('crate::kinds::indirect(mem, sim, out, 0x%su32, &[%s])' % (f[2][1][-8:].lstrip('0'), args), U32)
        # a COM method call `(**(code **)(*OBJ + OFF))(OBJ, args)` (2026-11-24, module 5 DirectSound): the host's
        # com_call(object pointer, vtable offset, the stack words incl. `this`); the host implements the methods by offset
        if f[0] == 'un' and f[1] == '*' and f[2][0] == 'un' and f[2][1] == '*':
            g = f[2][2]
            while g[0] == 'cast': g = g[2]
            # slot 0 (QueryInterface) is printed without the offset: `(**(code **)*OBJ)(OBJ, args)` (2026-12-05)
            if g[0] == 'un' and g[1] == '*': g = ('bin', '+', g, ('num', 0))
            if g[0] == 'bin' and g[1] == '+' and g[3][0] == 'num' and g[2][0] == 'un' and g[2][1] == '*':
                objv = s.conv(s.as_int(s.ex(g[2][2])), U32)[0]
                words = []
                for x in e[2]:
                    v = s.ex(x)
                    if v[1].kind == 'float' and v[1].size == 8:
                        words += ['((%s) as f64).to_bits() as u32' % v[0], '(((%s) as f64).to_bits() >> 32) as u32' % v[0]]
                    elif v[1].kind == 'float':
                        words.append(fbits(v, 4))
                    else:
                        words.append(s.conv(s.as_int(v), U32)[0])
                return ('out.com_call(mem, %s, 0x%xu32, &[%s])' % (objv, g[3][1], ', '.join(words)), U32)
            # a call through a function pointer held in a struct field `(**(code **)(E))(args)` (2026-12-06, a menu
            # item's callback at +0x8c): E is the pointer's address at run time; the same dispatch as `(*DAT_x)(args)`
            # (crate::kinds::indirect: generated code by address, else the host), stack words as for the COM form
            words = []
            for x in e[2]:
                v = s.ex(x)
                if v[1].kind == 'float' and v[1].size == 8:
                    words += ['((%s) as f64).to_bits() as u32' % v[0], '(((%s) as f64).to_bits() >> 32) as u32' % v[0]]
                elif v[1].kind == 'float':
                    words.append(fbits(v, 4))
                else:
                    words.append(s.conv(s.as_int(v), U32)[0])
            pv = s.conv(s.as_int(s.ex(g)), U32)[0]
            return ('crate::kinds::indirect(mem, sim, out, %s, &[%s])' % (pv, ', '.join(words)), U32)
        if f[0] != 'id': raise SyntaxError('indirect call %r' % (f,))
        name = f[1]
        m = re.match(r'CONCAT(\d)(\d)$', name)
        if m:   # CONCATnm(hi, lo): hi's low n bytes above lo's low m bytes
            n, mm = int(m.group(1)), int(m.group(2))
            hi = s.conv(s.as_int(s.ex(e[2][0])), U32)[0]; lo = s.conv(s.as_int(s.ex(e[2][1])), U32)[0]
            tot = n + mm; t = {1: U8, 2: U16, 4: U32}.get(tot, U32)
            if tot == 8:   # CONCAT44 and the like: a 64-bit value (module 4: doubles assembled from 32-bit halves)
                v = '((((%s as u64) & 0x%x) << %d) | ((%s as u64) & 0x%x))' % (hi, (1 << (8 * n)) - 1, 8 * mm, lo, (1 << (8 * mm)) - 1)
                return (v, T('int', 8, False))
            v = '(((%s & 0x%x) << %d) | (%s & 0x%x))' % (hi, (1 << (8 * n)) - 1, 8 * mm, lo, (1 << (8 * mm)) - 1)
            return ('(%s as %s)' % (v, t.rust()), t)
        if name == 'CARRY4':   # CARRY4(a, b): carry out of the unsigned 32-bit addition a + b
            a_ = s.conv(s.as_int(s.ex(e[2][0])), U32)[0]; b_ = s.conv(s.as_int(s.ex(e[2][1])), U32)[0]
            return ('(%s).overflowing_add(%s).1' % (a_, b_), BOOL)
        m = re.match(r'SUB(\d)(\d)$', name)
        if m:   # SUBnm(x, k): m bytes of the n-byte x starting at byte k
            mm = int(m.group(2)); k2 = e[2][1]
            if k2[0] != 'num': raise SyntaxError('SUB offset')
            x = s.conv(s.as_int(s.ex(e[2][0])), U32)[0]; t = {1: U8, 2: U16, 4: U32}[mm]
            return ('((%s >> %d) as %s)' % (x, 8 * k2[1], t.rust()), t)
        if name not in s.calls: raise SyntaxError('no call table entry for ' + name)
        ent = s.calls[name]
        if s.opts.get('x87ext') and len(ent) > 3: ent = ent[3]   # --x87-ext: the row's x87 form (float10 arguments / result)
        tmpl, ptypes, rtype = ent[:3]
        args = []
        # class fix (2026-11-24, module 4 0x424ef0(double, double) called as (x, 0x9ca890, 0x9ca894) and
        # (0, 0, 0x9999999a, 0x3ff19999)): when a call has more arguments than the callee's parameters, a double parameter
        # whose argument is not already a float takes two stack words (low, high) and gets their bits
        ea = list(e[2])
        if len(ea) > len(ptypes) and 'double' in ptypes:
            regroup, j = [], 0
            for i, pt in enumerate(ptypes):
                if j >= len(ea): break
                if pt == 'double' and len(ea) - j > len(ptypes) - i and s.ex(ea[j])[1].kind != 'float':
                    regroup.append(('cast', T('float', 8), ('call', ('id', 'CONCAT44'), [ea[j + 1], ea[j]]))); j += 2
                else:
                    regroup.append(ea[j]); j += 1
            e = (e[0], e[1], regroup + ea[j:])
        # variadic entries (2026-11-24, the loader's sprintf / fprintf): ptypes ending in '...' take the fixed ones as
        # usual; the rest become the stack words of a C vararg call (`{va}` = &[u32]): floats are promoted to double
        # and pushed as two words (low, high), everything else as one word
        if ptypes and ptypes[-1] == '...':
            fixed = ptypes[:-1]; words = []
            for a in e[2][len(fixed):]:
                v = s.ex(a)
                if v[1].kind == 'float':
                    b = '(%s).to_bits()' % s.conv(v, T('float', 8))[0]
                    words += ['(%s as u32)' % b, '((%s >> 32) as u32)' % b]
                else:
                    words.append(s.conv(v, U32)[0])
            va = '&[%s]' % ', '.join(words)
            e = (e[0], e[1], e[2][:len(fixed)]); ptypes = fixed
            tmpl = tmpl.replace('{va}', va.replace('{', '{{').replace('}', '}}'))
        for i, a in enumerate(e[2]):
            v = s.ex(a)
            pt = parse_ctype(ptypes[i]) if i < len(ptypes) else v[1]
            if len(e[2]) == len(ptypes):   # rule 3b: only where the printed arguments are the prototype's parameters
                b = s.sf_boundary(v, pt, 'arg', '%s#%d' % (name, i))
                if b is not None: v = b
            if pt.kind == 'float' and pt.size == 4 and not tmpl.startswith('crate::helpers::x87'):
                args.append('((%s) as f32 as f64)' % s.conv(v, pt)[0])   # a float argument is pushed as 4 bytes (f32)
            else:
                args.append(s.conv(v, pt)[0])
        try: code = tmpl.format(*args)
        except IndexError: raise SyntaxError('call %s: %d argument(s) for the template %r (Ghidra dropped arguments?)' % (name, len(args), tmpl))
        return (code, parse_ctype(rtype) if rtype else VOID)

    def fieldbits(s, x, store=False):
        """x is a 4-byte integer memory load at a constant displacement that no fi* instruction uses (asm_fi_disps)"""
        fi = s.opts.get('fi_disps')
        if fi is None or x[0] not in ('idx', 'un', 'id'): return False
        if x[0] == 'un' and x[1] != '*': return False
        if x[0] == 'id' and not re.match(r'_?DAT_', x[1]): return False
        try: lv = s.lvalue(x)
        except SyntaxError: return False
        if lv[0] != 'mem' or lv[2].kind not in ('int', 'ptr') or (lv[2].kind == 'int' and lv[2].size != 4): return False
        # MSVC converts an unsigned 32-bit value with a 64-bit stack temporary (mov [esp+x],v; mov [esp+x+4],0;
        # fild QWORD [esp+x]), so no fi* uses the field's displacement: an unsigned load in a function with fild QWORD is
        # a conversion (2026-11-24, module 5 0x401000 `(float)*(uint *)(fmt + 8)`)
        if not store and lv[2].kind == 'int' and not lv[2].signed and s.opts.get('fild_qword'): return False
        d = None
        if x[0] == 'id': d = s.global_addr(x[1])
        elif x[0] == 'idx' and x[2][0] == 'num': d = 4 * x[2][1]
        elif x[0] == 'un':
            y = x[2]
            while y[0] == 'cast': y = y[2]
            if y[0] == 'bin' and y[1] == '+' and y[3][0] == 'num':
                # pointer arithmetic counts elements: scale by the pointee size (2026-12-05, reGranwich 0x404c30
                # `*(int *)(param_1 + 10)` with a short* param_1 is byte displacement 20, a fild there; unscaled it
                # looked like a field no fi* uses and became a bit copy)
                try: pt = s.ex(y[2])[1]
                except SyntaxError: pt = None
                el = pt.elem_size() if pt is not None and pt.kind == 'ptr' else 1
                d = y[3][1] * el
            elif y[0] == 'id' and y[1] in s.vars: d = 0
        # a store also needs an fstp / fst DWORD at that displacement (2026-11-24: `(int)ROUND(x)` is fistp to a stack
        # temp + mov, 0x40f150)
        return d is not None and d not in fi and (not store or d in s.opts.get('fst_disps', ()))

    def asg_stmt(s, e):
        op, l, r = e[1], e[2], e[3]
        # class fix (2026-11-24, see asm_fi_disps): `p[k] = (int)(float expr)` at a displacement no fi* instruction
        # (fistp) uses is an fstp of a float field of an int-typed object: a bit store of the f32
        if op == '=' and r[0] == 'cast' and r[1].kind == 'int' and r[1].size == 4 and not (r[2][0] == 'call' and r[2][1] == ('id', 'ROUND')) and s.fieldbits(l, store=True):
            v = s.ex(r[2])
            if v[1].kind == 'float':
                return 'mem.set_u32(%s, %s);' % (s.lvalue(l)[1], fbits(v, 4))
        s.piece_write = True   # --sf-piece: the place written needs no sign (its own piece rows are not consulted)
        try: lv = s.lvalue(l)
        finally: s.piece_write = False
        s.lhs_name = l[1] if l[0] == 'id' else None   # --sf-raw-pack: the C name of the slot (mixed-use check)
        if op == '=':
            s.sf_rhs_call = r[0] == 'call'   # rule 3b: a call result is not a plain value (ST0 against EAX)
            try: return s.write_lv(lv, s.ex(r))
            finally: s.sf_rhs_call = False
        b = op[:-1]
        if isinstance(op, ShiftOp): b = ShiftOp(b); b.ln, b.rank, b.sl = op.ln, op.rank, op.sl   # `>>=` keeps its site
        cur_e = l
        return s.write_lv(lv, s.ex(('bin', b, cur_e, r)))

    def stmt_of_expr(s, e):
        if e[0] == 'asg': return s.asg_stmt(e)
        if e[0] == 'comma': return s.stmt_of_expr(e[1]) + ' ' + s.stmt_of_expr(e[2])
        if e[0] in ('preinc', 'postinc'): return 'let _ = %s;' % s.ex(e)[0]
        v = s.ex(e)
        return ('let _ = %s;' % v[0]) if v[1].kind != 'void' else '%s;' % v[0]

    def stmts(s, body, ind, loopctx=None):
        out = []
        for st in body: out += s.stmt(st, ind, loopctx)
        return out

    def stmt(s, st, ind, loopctx):
        p = '    ' * ind; k = st[0]
        if isinstance(st[-1], int): s.cur_sl = st[-1]   # the statement's line, for notes (--sf-raw-pack)
        if (s.opts.get('trace') or (isinstance(st[-1], int) and st[-1] in s.opts.get('stale_lines', ()))) and k in ('if', 'expr', 'return'):
            return [p + 'crate::gen::tr(0x%s, %d);' % (s.opts['fid'], st[-1])] + s.stmt_untraced(st, ind, loopctx)
        return s.stmt_untraced(st, ind, loopctx)

    def stmt_untraced(s, st, ind, loopctx):
        p = '    ' * ind; k = st[0]
        if k in ('expr', 'return') and isinstance(st[-1], int): s.sf_ln = st[-1]   # --site-report: the statement's line
        elif k == 'if' and len(st) > 4 and isinstance(st[4], int): s.sf_ln = st[4]
        if k == 'block': return s.stmts(st[1], ind, loopctx)
        if k == 'lblock':   # labeled block (from forward gotos): `break 'label` leaves it
            return [p + '%s: {' % st[1]] + s.stmts(st[2], ind + 1, loopctx) + [p + '}']
        if k == 'expr': return [p + s.stmt_of_expr(st[1])]
        # --goto-fallback (a2m 2026-12-07): backward gotos as `continue` of a wrapping loop, and the label-state dispatch
        if k == 'gloop':
            return [p + '%s: loop {' % st[1]] + s.stmts(st[2], ind + 1, loopctx) + [p + '    break %s;' % st[1], p + '}']
        if k == 'gcont': return [p + 'continue %s;' % st[1]]
        if k == 'gjump':
            return [p + "break 'gd;"] if st[1] is None else [p + "{ __gpc = %d; continue 'gd; }" % st[1]]
        if k == 'gdispatch':
            out = [p + 'let mut __gpc: u32 = 0;', p + "#[allow(unreachable_code)] 'gd: loop {", p + '    match __gpc {']
            for i, b in enumerate(st[1]):
                # --goto-states 1: each state reports itself to the coverage set (crate::gen::tr, line 900000 + state)
                cov = [p + '            crate::gen::tr(0x%s, %d);' % (s.opts.get('fid', '0'), 900000 + i)] if s.opts.get('goto_states') else []
                out += [p + '        %d => {' % i] + cov + s.stmts(b, ind + 3, None) + [p + '        }']
            return out + [p + '        _ => unreachable!(),', p + '    }', p + '}']
        if k == 'if':
            out = [p + 'if %s {' % s.truth(s.ex(st[1]))[0]] + s.stmts(st[2], ind + 1, loopctx)
            if st[3] is not None:
                out += [p + '} else {'] + s.stmts(st[3], ind + 1, loopctx)
            return out + [p + '}']
        if k == 'while':
            # always labeled: an unlabeled break/continue may not cross a labeled block (tail_dup / forward gotos)
            if st[3]: ll = st[3]
            else: s.tmp += 1; ll = "'w%d" % s.tmp
            return [p + ll + ': while %s {' % s.truth(s.ex(st[1]))[0]] + s.stmts(st[2], ind + 1, ('while', ll)) + [p + '}']
        if k == 'do':
            # do { body } while (c); -> loop { 'body: { body } if !c { break } }  (continue = break 'body)
            s.tmp += 1; bl = "'b%d" % s.tmp
            ll = st[3] or "'l%d" % s.tmp
            tail = [] if st[2] == ('id', 'true') else [p + '    if !%s { break; }' % s.truth(s.ex(st[2]))[0]]
            return ([p + ll + ': loop {', p + '    %s: {' % bl] + s.stmts(st[1], ind + 2, ('do', bl, ll)) +
                    [p + '    }'] + tail + [p + '}'])
        if k == 'for':
            s.tmp += 1; bl = "'b%d" % s.tmp
            ll = st[5] or "'l%d" % s.tmp
            out = []
            if st[1] is not None: out.append(p + s.stmt_of_expr(st[1]))
            out.append(p + ll + ': loop {')
            if st[2] is not None: out.append(p + '    if !%s { break; }' % s.truth(s.ex(st[2]))[0])
            out += [p + '    %s: {' % bl] + s.stmts(st[4], ind + 2, ('do', bl, ll)) + [p + '    }']
            if st[3] is not None: out.append(p + '    ' + s.stmt_of_expr(st[3]))
            return out + [p + '}']
        if k == 'switch':
            # C semantics with fallthrough: arms run in source order once one matched (or, for the default arm, when
            # no case matches); `break` leaves the labeled block; `continue` belongs to the enclosing loop
            s.tmp += 1; lab = "'sw%d" % s.tmp; sv = '__s%d' % s.tmp; mv = '__m%d' % s.tmp
            v, t = s.ex(st[1])
            if t.kind == 'bool': v, t = s.conv((v, t), I32)
            cases = [s.conv(s.ex(l), t)[0] for labels, _ in st[2] for l in labels if l != 'default']
            anyc = ' || '.join('%s == %s' % (sv, c) for c in cases) or 'false'
            out = [p + '%s: {' % lab, p + '    let %s = %s;' % (sv, v), p + '    let mut %s = false;' % mv]
            for labels, body in st[2]:
                conds = ['%s == %s' % (sv, s.conv(s.ex(l), t)[0]) for l in labels if l != 'default']
                if 'default' in labels: conds.append('!(%s)' % anyc)
                out.append(p + '    if %s || %s {' % (mv, ' || '.join(conds)))
                out.append(p + '        %s = true;' % mv)
                out += s.stmts(body, ind + 2, ('switch', lab, loopctx))
                out.append(p + '    }')
            return out + [p + '}']
        if k == 'return':
            if st[1] is None: return [p + 'return;']
            rv = s.ex(st[1]); s.sf_boundary(rv, s.rt, 'return', 'return')   # rule 3b: a boundary at a return rejects (proto)
            return [p + 'return %s;' % s.conv(rv, s.rt)[0]]
        if k == 'break':
            if st[1]: return [p + 'break %s;' % st[1]]
            if loopctx and loopctx[0] == 'switch': return [p + 'break %s;' % loopctx[1]]   # out of the switch
            if loopctx and loopctx[0] == 'do': return [p + 'break %s;' % loopctx[2]]   # out of the do/for loop
            if loopctx and loopctx[0] == 'while': return [p + 'break %s;' % loopctx[1]]
            return [p + 'break;']
        if k == 'continue':
            while loopctx and loopctx[0] == 'switch': loopctx = loopctx[2]   # continue belongs to the enclosing loop
            if loopctx and loopctx[0] == 'do': return [p + 'break %s;' % loopctx[1]]
            if loopctx and loopctx[0] == 'while': return [p + 'continue %s;' % loopctx[1]]
            return [p + 'continue;']
        raise SyntaxError('stmt %r' % (st,))

    def find_addr_taken(s, body):
        found = set()
        def walk(x):
            if isinstance(x, tuple):
                if x and x[0] == 'un' and x[1] == '&' and isinstance(x[2], tuple) and x[2][0] == 'id':
                    found.add(x[2][1])
                for y in x: walk(y)
            elif isinstance(x, list):
                for y in x: walk(y)
        walk(body)
        return found

    def combined_views(s, body):
        """Ghidra's combined stack variables (a2m 2026-12-07): `_local_NN` / `_xStack_NN` with no declaration of its own is
        the storage at local_NN's stack slot seen at another width (e.g. `_local_18 = CONCAT22(hi, lo)` writes local_18
        and the short above it in one go). Returns {name: view type}. The width is DERIVED, never guessed: every plain
        assignment to the view must agree on one width (CONCATab = a + b bytes, an integer cast = its size); a view that
        is only read must be read under integer casts (little-endian: the cast's width is then exact for those bytes).
        A view whose width does not follow is left out, and the function fails on it as before."""
        declared = {n for n, _t, _a in s.decls} | {pn for pn, _ in s.params}
        VIEW = r'_((?:local_|[a-z]+Stack_)[0-9a-f]+)$'
        wr = {}; rd = {}; bare = set(); seen = set()
        def width(e):
            if e[0] == 'call' and isinstance(e[1], tuple) and e[1][0] == 'id':
                m = re.match(r'CONCAT(\d)(\d)$', e[1][1])
                if m: return int(m.group(1)) + int(m.group(2))
            if e[0] == 'cast' and e[1].kind == 'int': return e[1].size
            return None
        def isview(e):
            return isinstance(e, tuple) and len(e) == 2 and e[0] == 'id' and isinstance(e[1], str) and re.match(VIEW, e[1]) \
                and e[1] not in declared and e[1][1:] in declared
        def walk(x):
            if isinstance(x, list):
                for y in x: walk(y)
                return
            if not isinstance(x, tuple) or not x: return
            if x[0] == 'asg' and len(x) == 4 and isview(x[2]):
                seen.add(x[2][1])
                if x[1] == '=': wr.setdefault(x[2][1], set()).add(width(x[3]))
                else: bare.add(x[2][1])
                walk(x[3]); return
            if x[0] == 'cast' and len(x) == 3 and isview(x[2]):
                seen.add(x[2][1])
                if x[1].kind == 'int': rd.setdefault(x[2][1], set()).add(x[1].size)
                else: bare.add(x[2][1])
                return
            if isview(x): seen.add(x[1]); bare.add(x[1]); return
            for y in x: walk(y)
        walk(body)
        out = {}
        for n in seen:
            w = None
            if n in wr:
                if len(wr[n]) == 1 and None not in wr[n]: w = next(iter(wr[n]))
            elif n not in bare and n in rd: w = max(rd[n])
            if w in (2, 4, 8) and (n not in rd or max(rd[n]) <= w): out[n] = T('int', w, False)
        return out

    def generate(s, name, body):
        taken = s.find_addr_taken(body)
        views = s.combined_views(body)
        if views: taken = set(taken) | {n[1:] for n in views}   # the covered locals go into the frame, laid out by offset
        lt = s.opts.get('localtypes', {})
        s.decls = [(n, parse_ctype(lt[n]) if n in lt else t, arr) for n, t, arr in s.decls]
        lines = []
        # Stack locals live in a frame of their own on the scratch stack (crate::gen::Frame): Ghidra's local_XX
        # are at stack offset -XX, so neighbours keep their layout (a decompile can pass the address of one local as a
        # vector of three); other address-taken locals and arrays go below them.
        def sz(t, arr): return (t.size if t.kind in ('int', 'struct') else 4) * (int(arr) if arr else 1)
        stackmax = 0
        # class fix (2026-11-24: a callee fills a stack object through its address and Ghidra splits the object into an
        # array, a <x>Stack_NN and a further local): Ghidra's <x>Stack_NN names are stack offsets too, so they share the frame layout
        SR = r'(?:local_|[a-z]+Stack_)([0-9a-f]+)$'
        for n, t, arr in s.decls:
            m = re.match(SR, n)
            if m: stackmax = max(stackmax, int(m.group(1), 16))
        top = (stackmax + 3) & ~3
        off = top
        framed = False
        for n, t, arr in s.decls:
            if arr: s.arrays.add(n)
            m = re.match(SR, n)
            if t.kind == 'struct': taken = set(taken) | {n}   # struct locals always live in the frame (a2m 2026-12-05)
            if m and (n in taken or arr or any(x in taken or a or tt.kind == 'struct' for x, tt, a in s.decls if re.match(SR, x))):
                s.mem_locals[n] = ('__f.0.wrapping_add(0x%x)' % (top - int(m.group(1), 16)), t); framed = True
            elif n in taken or arr:
                s.mem_locals[n] = ('__f.0.wrapping_add(0x%x)' % off, t); off += (sz(t, arr) + 3) & ~3; framed = True
            else:
                s.vars[n] = t
                # (a2m 2026-12-10) --fpu24: Ghidra's in_FPUControlWord (the x87 control word at entry, read by FNSTCW) is
                # the word the option stands for (0x007f; the port's constant with --x87-ext), not the 0 of an unbound
                # placeholder. A function that tests the word and loads the 24-bit one (the FLDCW is not in the
                # decompile) then finds it already set: the mode is static, see ISSUES.md. Without the option: 0.
                if n == 'in_FPUControlWord' and s.opts.get('fpu24') and t.kind != 'float' and t.size == 2:
                    lines.append('    let mut %s: %s = %s;' % (n, t.rust(), '(crate::x87::CW.0 as %s)' % t.rust() if s.opts.get('x87ext') else '0x007f')); continue
                lines.append('    let mut %s: %s = %s;' % (n, t.rust(), 'false' if t.kind == 'bool' else (X87_T + '::zero()' if t.size == 10 else '0.0') if t.kind == 'float' else '0'))
        # class fix (2026-11-23, module 4: 0x414590 / 0x414b40 take &param_N): when a parameter's address is taken, all
        # parameters get a block in the frame laid out as on the caller's stack (4 bytes each, 8 for double), filled on
        # entry; the code then reads and writes them there (the address of a parameter is often used as a vector of parameters)
        for vn, vt in views.items():   # the view shares its base local's frame slot (little-endian memory)
            if vn[1:] in s.mem_locals: s.mem_locals[vn] = (s.mem_locals[vn[1:]][0], vt)
        # VARIADIC GENERATED FUNCTIONS (a2m 2026-12-10; opt-in: only a function whose header ends in `...`, i.e. one
        # marked variadic in the decompiler's project). Its Rust signature gets `va: &[u32]` after the fixed
        # parameters: the further stack words of the call, as the caller pushed them (a double is two words). The
        # parameter block is always laid out in the frame as on the caller's stack and the va words follow it, so the
        # code can walk its arguments by address. Ghidra names the first variable argument as a stack local with a
        # positive offset (`iStack0000000c`: offset 0xc from the return address): such a local is the frame word at
        # that offset of the block. A va list longer than VA_MAX words is a panic, not a silent cut.
        variadic = s.opts.get('variadic'); VA_MAX = 64
        if variadic or any(pn in taken for pn, _ in s.params):
            pinit = []; pbase = off
            for pn, pt in s.params:
                w = 8 if (pt.kind == 'float' and pt.size == 8) else 4
                s.mem_locals[pn] = ('__f.0.wrapping_add(0x%x)' % off, pt)
                a = '__f.0.wrapping_add(0x%x)' % off
                if pt.kind == 'float' and pt.size == 8: pinit.append('    mem.set_f64(%s, %s);' % (a, pn))
                elif pt.kind == 'float': pinit.append('    mem.set_f32(%s, %s as f32);' % (a, pn))
                elif pt.kind == 'ptr': pinit.append('    mem.set_u32(%s, %s);' % (a, pn))
                else: pinit.append('    mem.set_u32(%s, (%s as i64 as u32));' % (a, pn))
                off += w
            if variadic:
                pinit.append('    assert!(va.len() <= %d, "variadic call with {} words: raise VA_MAX in c2rs", va.len());' % VA_MAX)
                pinit.append('    for (__i, __w) in va.iter().enumerate() { mem.set_u32(__f.0.wrapping_add(0x%x + 4 * __i as u32), *__w); }' % off)
                for n, t, arr in s.decls:
                    m = re.match(r'[a-z]+Stack0000([0-9a-f]{4})$', n)
                    if m and int(m.group(1), 16) >= 4:
                        s.mem_locals[n] = ('__f.0.wrapping_add(0x%x)' % (pbase + int(m.group(1), 16) - 4), t); s.vars.pop(n, None)
                        lines[:] = [l for l in lines if not l.startswith('    let mut %s: ' % n)]
                off += 4 * VA_MAX
            framed = True
            lines += pinit
        if framed:
            # the frame is zeroed on entry: a local the C code reads before writing (the original's stack garbage,
            # e.g. a local that two small vector functions store before writing it) is 0 in the port, independent of earlier calls
            fs = (off + 15) & ~15
            lines.insert(0, '    let __f = crate::gen::Frame::new(0x%x); crate::gen::frame_enter(mem, __f.0, 0x%x);' % (fs, fs))
        # diagnostics: the generated-function call stack (crate::gen::where_now)
        if re.match(r'f_[0-9a-f]{8}$', name):
            # entry guard (call stack for diagnostics) and the harness's entry hook (memory dump when armed; no-op else)
            # the entry hook also gets the call's arguments as words (leftover-read table: per-call slot of an argument)
            argw = ', '.join('(%s as u32)' % pn if pt.kind != 'float' else '(%s as f32).to_bits()' % pn for pn, pt in s.params)
            lines.insert(0, '    let __g = crate::gen::Enter::new(0x%x); crate::mem::dump_at(mem, 0x%x, &[%s]);' % (int(name.split('_')[-1], 16), int(name.split('_')[-1], 16), argw))
        else:
            lines.insert(0, '    let __g = crate::gen::Enter::new(0);')
        exit_hook = s.opts.get('exit_hook') and re.match(r'f_[0-9a-f]{8}$', name)
        if s.opts.get('exit_hook') and not exit_hook:
            raise SystemExit('c2rs: --exit-hook needs a generated function name f_XXXXXXXX (got %s)' % name)
        body_lines = s.stmts(body, 1)
        sig = ', '.join(['mut %s: %s' % (pn, (pt.rust() if pt.kind != 'ptr' else 'u32')) for pn, pt in s.params] + (['va: &[u32]'] if s.opts.get('variadic') else []))
        ret = '' if s.rt.kind == 'void' else ' -> ' + s.rt.rust()
        hdr = ['/// Generated by %s from %s (Ghidra decompile, NA 1.6). Do not edit: fix the tool.' % (VERSION, s.opts['src']),
               '#[allow(unused_mut, unused_variables, unused_parens, unused_assignments, non_snake_case, unused_labels, unreachable_code)]',
               'pub fn %s(mem: &mut Mem, sim: &Sim, out: &mut dyn OutsideB%s)%s {' % (name, (', ' + sig) if sig else '', ret)]
        if s.rt.kind != 'void':
            body_lines.append('    #[allow(unreachable_code)] Default::default() // C falls off the end: undefined; not reached in the decompile')
        if exit_hook:
            # --exit-hook 1 (a2m 2026-12-07): the game's exit hook (crate::mem::exit_at, registered with
            # set_exit_hook) runs exactly once per call on every exit path. The body runs in an immediately called
            # closure, so every `return` (early, from goto-fallback blocks, after a tail call) and the fall-through leave
            # through one point; the hook gets the return value as a word and cannot change what the caller receives.
            # A call that never returns (noreturn) never exits, so no hook runs for it.
            fa = int(name.split('_')[-1], 16)
            rt = s.rt
            if rt.kind == 'float' and rt.size == 10:
                raise SystemExit('c2rs: --exit-hook: %s returns an x87 extended value; not supported (hard error, no partial wrap)' % name)
            if rt.kind == 'struct':
                raise SystemExit('c2rs: --exit-hook: %s returns a struct; not supported (hard error, no partial wrap)' % name)
            if rt.kind == 'void': rw = '0u32'
            elif rt.kind == 'float': rw = '(__r as f32).to_bits()'
            elif rt.kind == 'bool': rw = '(__r as u32)'
            else: rw = '(__r as u32)'
            lines.append('    let __r%s = (|| %s {' % ('' if rt.kind != 'void' else ': ()', ret.strip() or '-> ()'))
            lines += ['    ' + l for l in body_lines]
            lines.append('    })();')
            lines.append('    crate::mem::exit_at(mem, 0x%x, %s);' % (fa, rw))
            if rt.kind != 'void': lines.append('    __r')
        else:
            lines += body_lines
        return '\n'.join(hdr + lines + ['}'])

def stale_stores(src):
    """Class fix (2026-11-18): stores of stack locals that the original copies with (partly) uninitialised bytes.
    A 4-byte local that is never assigned, or only as `L = CONCAT22(L._2_2_, x)` (keeps its own high half), or
    `L = CONCAT22(x, L._0_2_)` (keeps its low half), and is stored whole (`<lvalue> = L;`) carries stack garbage in
    those bytes (0x4081c0, 0x408260, 0x408b00). Returns [(line, lo, hi)] for those store lines (1-based)."""
    lines = src.split('\n'); out = []
    for m in re.finditer(r'^\s+(?:undefined4|int|uint|dword)\s+(local_[0-9a-f]+);$', src, re.M):
        L = m.group(1)
        asg = [l for l in lines if re.match(r'\s*%s\s*=(?!=)' % L, l)]
        joined = '\n'.join(lines)
        if not asg: lo, hi = 0, 4
        elif all(re.search(r'%s\s*=\s*CONCAT22\(%s\._2_2_' % (L, L), l) for l in asg) or ('%s._2_2_' % L in joined and len(asg) == joined.count('%s = CONCAT22(%s._2_2_' % (L, L))): lo, hi = 2, 4
        elif all(re.search(r'%s\._0_2_\)' % L, l) for l in asg): lo, hi = 0, 2
        else: continue
        for i, l in enumerate(lines):
            if re.match(r'\s*[^=;]*[\]\)][^=;]*=\s*%s;\s*$' % L, l) or re.match(r'\s*\*[^=;]*=\s*%s;\s*$' % L, l):
                out.append((i + 1, lo, hi))
    return out

def merge_split_locals(src, notes):
    """Class fix (2026-11-18, 0x44c170): Ghidra splits one stack object into a local array and the scalar locals after
    it (an `int` array of 3 followed by an undefined4 = one 6-dword object a callee fills through the array). When the array's
    address escapes (bare name as a call argument / assignment, or &name), the same-size 4-byte scalars that follow it
    without a gap (Ghidra local_<offset> naming) are merged into the array, so they live in frame memory as in the
    original and a callee's writes reach them. Returns the rewritten source; each merge is noted."""
    four = {'int', 'uint', 'undefined4', 'dword'}
    decl = {m.group(2): (m.group(1), m.group(3), m.group(0)) for m in re.finditer(r'^\s+(\w+)\s+(local_[0-9a-f]+)\s*(\[\d+\])?;\n', src, re.M)}
    for name, (ty, arr, line) in list(decl.items()):
        if not arr or ty not in four: continue
        if not re.search(r'[(,=]\s*%s\s*[,)]|&%s\b|=\s*%s\s*;' % (name, name, name), src): continue
        n = int(arr[1:-1]); off = int(name[6:], 16); k = n; merged = []
        while True:
            nxt = 'local_%x' % (off - 4 * k)
            if nxt not in decl or decl[nxt][1] or decl[nxt][0] not in four: break
            merged.append((nxt, k)); k += 1
        if not merged: continue
        src = src.replace(line, line.replace('[%d]' % n, '[%d]' % k), 1)
        for nm, idx in merged:
            src = src.replace(decl[nm][2], '\n', 1)   # keep the line count (trace and stale-store line numbers)
            src = re.sub(r'\b%s\b' % nm, '%s[%d]' % (name, idx), src)
        notes.append('merged split locals %s into %s[%d]' % (','.join(m for m, _ in merged), name, k))
    return src

def asm_global_types(exe, func_addr, dec_dir):
    """C types of the scalar globals this function touches, read from its machine code: operand size from
    'BYTE/WORD/DWORD PTR ds:0x..', signedness from movsx (signed) / movzx (unsigned); a plain mov leaves a 1- or
    2-byte global unsigned and a 4-byte one int. Returns ({name: T}, [notes]). Pointer-typed globals (element
    type) cannot be seen here: give them with --global."""
    import subprocess, os, glob
    out = fn_disasm(exe, func_addr, dec_dir)
    seen = {}
    lines = out.split('\n')
    def follow_sign(k, reg):
        # a plain 1/2-byte load `mov reg, [global]`: the sign shows when reg is widened later (movsx/movzx of reg)
        # within the next few instructions, before reg is written again
        for ln in lines[k + 1:k + 8]:
            m3 = re.search(r':\t[0-9a-f ]+\t(\w+)\s+([^,]+),?(.*)$', ln)
            if not m3: continue
            mn3, dst, src = m3.group(1), m3.group(2).strip(), m3.group(3).strip()
            if mn3 in ('movsx', 'movzx') and src == reg: return mn3
            if mn3 in ('cmp', 'test', 'push') or mn3.startswith('j'): continue   # read the register, do not write it (2026-11-25)
            if dst == reg or dst == ('e' + reg if len(reg) == 2 and reg[1] == 'x' else None): return None
        return None
    def float_spill(k, reg):
        slot = None
        for ln in lines[k + 1:k + 24]:
            m3 = re.search(r':\t[0-9a-f ]+\t(\w+)\s+([^,]+),?(.*)$', ln)
            if not m3: continue
            mn3, dst, src = m3.group(1), m3.group(2).strip(), m3.group(3).strip()
            if mn3 in ('call', 'ret') or mn3.startswith('j'): return False
            if slot is None:
                if mn3 == 'mov' and src == reg and re.match(r'DWORD PTR \[esp\+0x[0-9a-f]+\]$', dst): slot = dst; continue
                if dst == reg: return False
            else:
                if dst == slot and mn3.startswith('f'): return mn3[:2] != 'fi' and mn3 not in ('fst', 'fstp', 'fist', 'fistp')
                if dst == slot: return False   # slot overwritten before any x87 read
        return False
    for k, line in enumerate(lines):
        m = re.search(r':\t[0-9a-f ]+\t(\w+)\s+.*?(BYTE|WORD|DWORD|QWORD) PTR ds:0x([0-9a-f]+)', line)
        if not m:
            # indexed access to a global array: `WORD PTR [eax*2+0x4b39e0]`, `[ecx+0x4ae4a8]` (data/bss addresses only)
            m = None if os.environ.get('C2RS_NOIDX') else re.search(r':\t[0-9a-f ]+\t(\w+)\s+.*?(BYTE|WORD|DWORD) PTR \[[^\]]*\+0x((?:4[5-9a-f]|[5-9][0-9a-f])[0-9a-f]{4})\]', line)
        if not m:
            # moffs forms (opcodes a0-a3) print without a size: `mov ds:0x..,eax` / `mov ax,ds:0x..`; size = register
            m2 = re.search(r':\t[0-9a-f ]+\t(mov)\s+(?:ds:0x([0-9a-f]+),(e?[a-d]x|[a-d]l)|(e?[a-d]x|[a-d]l),ds:0x([0-9a-f]+))\s*$', line)
            if not m2: continue
            reg = m2.group(3) or m2.group(4); a = int(m2.group(2) or m2.group(5), 16)
            mn, sz = 'mov', ('DWORD' if reg.startswith('e') else 'BYTE' if reg.endswith('l') else 'WORD')
        else:
            mn, sz, a = m.group(1), m.group(2), int(m.group(3), 16)
        d = seen.setdefault(a, {'size': set(), 'sx': False, 'zx': False})
        d['size'].add({'BYTE': 1, 'WORD': 2, 'DWORD': 4, 'QWORD': 8}[sz])
        # (--width-facts, site facts v6, 2026-12-10) every access instruction: address, bytes, sign of a narrow read,
        # read / write, direct (ds:) or indexed; the width audit matches the facts' instructions against these
        mi = re.match(r'\s*([0-9a-f]+):', line)
        if mi:
            ops = line.split('\t')[-1].split(None, 1); dst = ops[1].split(',')[0] if len(ops) > 1 else ''
            memdst = 'ds:0x' in dst or ('PTR [' in dst and '+0x' in dst)
            wr = memdst and mn not in ('cmp', 'test', 'push')
            rd = not memdst or mn not in ('mov',)
            # the instruction's own sign: movsx / imul / idiv read the operand signed, movzx / mul / div unsigned
            sgn = 'sx' if mn in ('movsx', 'imul', 'idiv') else 'zx' if mn in ('movzx', 'mul', 'div') else '-'
            if mn == 'mov' and sz in ('BYTE', 'WORD') and not memdst:
                mreg = re.search(r'\tmov\s+([a-d][xlh]|[sd]i|bp),', line)
                fs = follow_sign(k, mreg.group(1)) if mreg else None
                sgn = 'sx' if fs == 'movsx' else 'zx' if fs == 'movzx' else '-'
            d.setdefault('ins', []).append((int(mi.group(1), 16), {'BYTE': 1, 'WORD': 2, 'DWORD': 4, 'QWORD': 8}[sz], sgn, wr, rd, 'ds:0x' in line))
        if mn == 'movsx': d['sx'] = True
        if mn == 'movzx': d['zx'] = True
        if mn.startswith('f') and not mn.startswith('fi') and mn not in ('fnstcw', 'fldcw', 'fnstsw', 'fstcw', 'fstsw'):
            d['flt'] = True   # an x87 float operand: the global is a float / double
        if mn == 'mov' and sz == 'DWORD' and os.environ.get('C2RS_NOSPILL') is None:
            # a dword copied through a register to a stack slot that an x87 op then reads (`mov ecx,[G]; mov [esp+X],ecx;
            # fcomp DWORD PTR [esp+X]`): the global holds an f32 bit pattern although no x87 op names it
            mreg = re.search(r'\tmov\s+(e[a-d]x|e[sd]i|ebp),(?:DWORD PTR )?ds:0x', line)
            if mreg and float_spill(k, mreg.group(1)): d['flt'] = True; d['spill'] = True
        if mn == 'mov' and sz in ('BYTE', 'WORD'):
            # (class fix 2026-11-25: also the indexed form `mov ax,WORD PTR [eax+0x4b3460]`; 0x44c270 read a zone id
            # that way and widened it with movsx as a table index, found by the fresh-Ghidra check)
            mreg = re.search(r'\tmov\s+([a-d][xlh]|[sd]i|bp),(?:(?:BYTE|WORD) PTR )?(?:ds:0x|\[[^\]]*\+0x)', line)
            if mreg:
                fs = follow_sign(k, mreg.group(1))
                if fs == 'movsx': d['sx'] = True
                if fs == 'movzx': d['zx'] = True
    types, notes = {}, []
    asm_global_types.ins = {a: d.get('ins', []) for a, d in seen.items()}   # (--width-facts) the access instructions per global
    for a, d in sorted(seen.items()):
        if len(d['size']) != 1: notes.append('0x%x accessed with sizes %s: left to the default/--global' % (a, sorted(d['size']))); continue
        sz = d['size'].pop()
        if d['sx'] and d['zx']: notes.append('0x%x both movsx and movzx' % a)
        if sz < 4 and not d['sx'] and not d['zx']: notes.append('0x%x %d-byte, sign not seen (unsigned assumed)' % (a, sz))
        signed = d['sx'] or (sz == 4 and not d['zx'])
        if d.get('spill'): notes.append('0x%x: dword copied to a stack slot read by x87: float' % a)
        if d.get('flt') and sz in (4, 8):
            types['DAT_%08x' % a] = T('float', sz); types['_DAT_%08x' % a] = T('float', sz); continue
        # 8-byte integer globals (2026-11-24: 0x4b1918, the QPC frequency LARGE_INTEGER, read by fild qword)
        t = {(1, True): I8, (1, False): U8, (2, True): I16, (2, False): U16, (4, True): I32, (4, False): U32, (8, True): T('int', 8, True), (8, False): T('int', 8, False)}[(sz, signed)]
        types['DAT_%08x' % a] = t; types['_DAT_%08x' % a] = t
    return types, notes

def asm_fi_disps(exe, func_addr, dec_dir):
    """Class fix (2026-11-24, module 4 0x4124b0, the colour arguments read from the global 0x52fcc0 + 0x13 * 4): the memory displacements
    (`[reg+d]` -> d, `ds:a` -> a) this function's x87 integer instructions (fild, fiadd, fimul, fistp ...) use. Ghidra
    prints `(float)p[k]` both for a conversion (fild) and for a bit copy of a float field of an int-typed object (mov /
    push / fld); on this x87-only code a conversion always needs an fi* instruction, so a displacement none of them
    uses marks a bit copy."""
    import subprocess, os, glob
    out = fn_disasm(exe, func_addr, dec_dir)
    ds, fs = set(), set()
    for op in re.findall(r':\t[0-9a-f ]+\tfstp?\s+DWORD PTR (\S+)', out):   # f32 stores (the bit-store side)
        m = re.match(r'ds:0x([0-9a-f]+)$', op)
        if m: fs.add(int(m.group(1), 16)); continue
        m = re.search(r'([+-])0x([0-9a-f]+)\]$', op)
        fs.add((int(m.group(2), 16) * (1 if m.group(1) == '+' else -1)) if m else 0)
    global _FILD_QWORD
    _FILD_QWORD = bool(re.search(r'\tfild\s+QWORD PTR', out))
    # a field copied through a register into a stack temporary that an fi* instruction then reads (`mov eax,[ebx+0x8];
    # mov [esp+0x10],eax; ... fimul DWORD PTR [esp+0x10]`, 2026-11-24 module 5 0x401000): the field's displacement counts
    # as converted too (followed within the function's linear code: register -> last field load, stack temp -> field)
    reg_d, tmp_d, via = {}, {}, set()
    for line in out.split('\n'):
        m = re.search(r':\t[0-9a-f ]+\tmov\s+(e[a-d]x|e[sd]i|ebp),DWORD PTR \[(?!esp)\w+([+-]0x[0-9a-f]+)?\]', line)
        if m: reg_d[m.group(1)] = int(m.group(2) or '0', 16); continue
        m = re.search(r':\t[0-9a-f ]+\tmov\s+DWORD PTR \[esp\+0x([0-9a-f]+)\],(e[a-d]x|e[sd]i|ebp)$', line)
        if m:   # a temporary written with anything else no longer holds the field
            if m.group(2) in reg_d: tmp_d[int(m.group(1), 16)] = reg_d[m.group(2)]
            else: tmp_d.pop(int(m.group(1), 16), None)
            continue
        # a register written by any other instruction (`xor edx,edx; mov dl,[esi+0x4]`, also a call's eax / ecx / edx) no longer holds
        # the field: a colour byte converted through the same register made the float position before it look converted (2026-12-23,
        # reGranwich 0x424020: the snow's lines at 1.1e9)
        m = re.search(r':\t[0-9a-f ]+\t(\w+)\s*([^,\s]*)', line)
        if m and m.group(1) == 'call':
            for r in ('eax', 'ecx', 'edx'): reg_d.pop(r, None)
        elif m and m.group(1) not in ('push', 'cmp', 'test') and not m.group(1).startswith(('j', 'f')):
            r = re.fullmatch(r'e?([abcd])[xlh]|e?(si|di|bp)', m.group(2))
            if r: reg_d.pop('e' + (r.group(1) + 'x' if r.group(1) else r.group(2)), None)
        m = re.search(r':\t[0-9a-f ]+\tfi\w+\s+\w+ PTR \[esp\+0x([0-9a-f]+)\]', line)
        if m and int(m.group(1), 16) in tmp_d: via.add(tmp_d[int(m.group(1), 16)])
    for op in re.findall(r':\t[0-9a-f ]+\tfi\w+\s+\w+ PTR (\S+)', out):
        if op.startswith('[esp'): continue   # a stack temporary, not a field at that displacement (its field, if any, is in `via`; 2026-12-23)
        m = re.match(r'ds:0x([0-9a-f]+)$', op)
        if m: ds.add(int(m.group(1), 16)); continue
        m = re.search(r'([+-])0x([0-9a-f]+)\]$', op)
        ds.add((int(m.group(2), 16) * (1 if m.group(1) == '+' else -1)) if m else 0)
    return ds | via, fs

def prologue_depth(lines):
    """(depth, ebp) of the body: register pushes, `sub esp`, `mov ebp,esp`, plus a callee-saved push MSVC deferred into
    the code (Time Busters 0x4347c0: `push esi` at instruction 23, 2026-12-05): the first push of ebx/ebp/esi/edi not
    saved yet counts when the register is restored in an epilogue, i.e. it is in a run of pops that ends with
    `[add esp,N;] ret` (MSVC pops the deferred one first: `pop esi; pop edi; pop ebp; pop ebx; add esp,0x2d4; ret`)."""
    ops = [(m.group(1), m.group(2).strip()) for m in lines]
    epi = set()
    for i, (mn, o) in enumerate(ops):
        if mn != 'ret': continue
        j = i - 1
        if j >= 0 and ops[j][0] == 'add' and ops[j][1].startswith('esp,'): j -= 1
        while j >= 0 and ops[j][0] == 'pop': epi.add(ops[j][1]); j -= 1
    delta, ebp, saved, body_done = 0, None, set(), False
    for mn, o in ops:
        if mn == 'push' and o in ('ebx', 'ebp', 'esi', 'edi') and o not in saved and (not body_done or o in epi):
            saved.add(o); delta += 4; continue
        if body_done: continue
        if mn == 'sub' and o.startswith('esp,') and o.split(',')[1].startswith('0x'): delta += int(o.split(',')[1], 16); continue
        if mn == 'mov' and o == 'ebp,esp': ebp = -delta; continue
        body_done = True
    return delta, ebp


def asm_local_signs(exe, func_addr, dec_dir, names=frozenset()):
    """Class fix (a level-loader `(int)CONCAT11(hi, lo)` of two stack bytes is a
    MOVSX in the original, c2rs zero-extended it): {(entry-relative offset, size): True signed | False} of every
    `movsx|movzx r, BYTE|WORD PTR [esp+d]` (or [ebp+d]) at the body's steady stack depth - after the prologue's
    register pushes and `sub esp`. (A running esp count in address order miscounts around early-return epilogues and
    deferred cdecl `add esp`; a load inside a call's argument pushes then finds no local and changes nothing.) A slot
    loaded both ways is left out. `names`: the entry-relative offsets of the decompile's named locals (they correct
    the depth, see below). The sweep tools/signsweep.py uses the same rule."""
    out = fn_disasm(exe, func_addr, dec_dir)
    lines = [m for m in (re.search(r':\t[0-9a-f ]+\t(\w+)\s*(.*)$', l) for l in out.split('\n')) if m]
    delta, ebp = prologue_depth(lines)
    body, seen = delta, {}
    for m in lines:
        mn, ops = m.group(1), m.group(2).strip()
        mm = re.match(r'(?:BYTE|WORD) PTR \[(esp|ebp)([+-]0x[0-9a-f]+)?\]$', ops.split(',', 1)[1].strip()) if mn in ('movsx', 'movzx') and ',' in ops else None
        if mm:
            d = int(mm.group(2) or '0', 16)
            off = d - body if mm.group(1) == 'esp' else (d + ebp if ebp is not None else None)
            if off is not None: seen.setdefault((off, 1 if 'BYTE' in ops else 2), set()).add(mn == 'movsx')
    return {k: v.pop() for k, v in seen.items() if len(v) == 1}


def signed_concats(csrc, signs, notes):
    """`(int|uint)CONCAT11(hi, lo)` with lo a stack local (local_X / xStack_X, or element [i] of one) whose 2-byte
    slot the original loads with MOVSX becomes `(int)(short)CONCAT11(hi, lo)`: Ghidra prints both loads the same way
    (asm_local_signs). Same line count."""
    def rep(m):
        off = -int(m.group(3), 16) + int(m.group(4) or 0)
        if signs.get((off, 2)) is True:
            notes.append('CONCAT11 at stack %d sign-extended (movsx)' % off)
            return '(int)(short)CONCAT11(%s' % m.group(2)
        return m.group(0)
    # (2026-12-09, reNowhere parity CC3A: the low byte printed with a cast, `(byte)uStack_33e`, escaped the pattern)
    return re.sub(r'\((int|uint)\)CONCAT11\(((?:[^,()]|\([^()]*\))+,\s*(?:\((?:byte|char|uchar|undefined1)\)\s*)?(?:local|[a-z]{1,3}Stack)_([0-9a-f]+)(?:\[(\d+)\])?\s*\))', rep, csrc)


def asm_param_signs(exe, func_addr, dec_dir):
    """Class fix (2026-11-24, a shadow-corner function's `(int)<param>._2_2_`): Ghidra's pieces of a parameter
    (`param_N._O_L_`, L = 1 or 2) carry no sign, but the code loads them with movsx or movzx from the stack. Follows esp
    through the function's code in address order (push / pop / sub esp / add esp; an ebp frame from `push ebp; mov ebp,
    esp`) and maps every `movsx|movzx r, BYTE|WORD PTR [esp+d]` / `[ebp+d]` to (N, O, L) of the incoming arguments
    (param_N at entry esp + 4 * N). Returns {(N, O, L): True (signed) | False}; a piece loaded both ways is left out."""
    import subprocess, os, glob
    out = fn_disasm(exe, func_addr, dec_dir)
    delta, ebp, seen = 0, None, {}
    for line in out.split('\n'):
        m = re.search(r':\t[0-9a-f ]+\t(\w+)\s*(.*)$', line)
        if not m: continue
        mn, ops = m.group(1), m.group(2).strip()
        mm = re.match(r'(?:BYTE|WORD) PTR \[(esp|ebp)([+-]0x[0-9a-f]+)?\]$', ops.split(',', 1)[1].strip()) if mn in ('movsx', 'movzx') and ',' in ops else None
        if mm:
            d = int(mm.group(2) or '0', 16)
            off = d - delta if mm.group(1) == 'esp' else (d + ebp if ebp is not None else None)   # esp is delta bytes below the entry esp
            n = 1 if 'BYTE' in ops else 2
            if off is not None and off >= 4:
                key = ((off - 4) // 4 + 1, (off - 4) % 4, n)
                seen.setdefault(key, set()).add(mn == 'movsx')
        if mn == 'push': delta += 4
        elif mn == 'pop': delta -= 4
        elif mn == 'sub' and ops.startswith('esp,'):
            v = ops.split(',')[1]
            if v.startswith('0x'): delta += int(v, 16)
        elif mn == 'add' and ops.startswith('esp,'):
            v = ops.split(',')[1]
            if v.startswith('0x'): delta -= int(v, 16)
        elif mn == 'mov' and ops == 'ebp,esp': ebp = -delta   # [ebp+d] = entry esp + d + ebp
    return {k: v.pop() for k, v in seen.items() if len(v) == 1}

def pe_data_off(d, va):
    """File offset of virtual address va if it lies in the initialised part of the exe's .rdata or .data section
    (the first min(virtual size, raw size) bytes), else None. Read from the PE section table, so it holds for any exe;
    for Lost in Time's bugs.exe these are the ranges this code had built in (0x45c000+0x12e7, 0x45e000+0x53a00)."""
    pe = struct.unpack_from('<I', d, 0x3c)[0]; n = struct.unpack_from('<H', d, pe + 6)[0]
    base = struct.unpack_from('<I', d, pe + 52)[0]; o = pe + 24 + struct.unpack_from('<H', d, pe + 20)[0]
    for _ in range(n):
        if d[o:o + 8].rstrip(b'\0') in (b'.rdata', b'.data'):
            vs, rva, rs, ro = struct.unpack_from('<4I', d, o + 8)
            if base + rva <= va < base + rva + min(vs, rs): return va - base - rva + ro
        o += 40
    return None

def asm_div_kinds(listing):
    """{'idiv', 'div'}: which 32-bit integer divisions a function's code has (an 8/16-bit one is not a C division of ints)"""
    lines = listing.split('\n') if isinstance(listing, str) else listing
    out = set()
    for l in lines:
        m = re.search(r'\b(idiv|div)\s+(?:DWORD PTR|e[a-z]{2}\b)', l if isinstance(l, str) else ' '.join(str(x) for x in l))
        if m: out.add(m.group(1))
    return out


def asm_float_consts(exe, func_addr, dec_dir):
    """Values of the f32 / f64 constants this function's x87 instructions read from the exe's data (fld / fmul / fadd /
    fcomp ... DWORD|QWORD PTR ds:addr inside .rdata / .data): the exact values of the decompile's float literals."""
    import subprocess, os, glob
    out = fn_disasm(exe, func_addr, dec_dir)
    d = open(exe, 'rb').read()
    vals = set()
    for mn, sz, a in re.findall(r':\t[0-9a-f ]+\t(f\w+)\s+(DWORD|QWORD) PTR ds:0x([0-9a-f]+)', out):
        if mn.startswith('fi'): continue
        a = int(a, 16)
        off = pe_data_off(d, a)   # (a2m 2026-12-06) from the exe's own section table; was Lost in Time's two ranges
        if off is None: continue
        vals.add(struct.unpack_from('<f', d, off)[0] if sz == 'DWORD' else struct.unpack_from('<d', d, off)[0])
    # float bit patterns stored as integer immediates (`mov DWORD PTR [x],0xc1200000` = -10.0; module 4, 0x40be10): a
    # literal of the decompile may be one of them (only normal, finite values with few mantissa bits)
    # also pushed immediates (module 4: GL arguments `push 0x46240400` = 10497.0f GL_REPEAT), and an immediate as the high
    # word of a double whose low word is 0 (`push 0x40790000; push 0` = 400.0)
    for imm in re.findall(r'\t(?:mov\s+(?:DWORD PTR [^,]+|e[a-ds][xip]),|push\s+)0x([0-9a-f]{8})\b', out):
        w = int(imm, 16)
        if w & 0xff == 0:
            v = struct.unpack('<f', struct.pack('<I', w))[0]
            if v == v and v not in (float('inf'), float('-inf')) and 1e-30 < abs(v) < 1e30: vals.add(v)
        dv = struct.unpack('<d', struct.pack('<Q', w << 32))[0]
        if dv == dv and dv not in (float('inf'), float('-inf')) and 1e-30 < abs(dv) < 1e30 and w & 0xffff == 0: vals.add(dv)
    return sorted(vals)

def asm_imm32(exe, func_addr, dec_dir):
    """Every 32-bit immediate this function's code stores to memory, loads into a register or pushes (bit patterns
    that may be f32 constants; fconst accepts one only when a literal rounds to exactly that pattern)."""
    out = fn_disasm(exe, func_addr, dec_dir)
    return sorted({int(i, 16) for i in re.findall(r'\t(?:mov\s+(?:DWORD PTR [^,]+|e[a-ds][xip]),|push\s+)0x([0-9a-f]{8})\b', out)})

def to_lists(x):
    """the parser builds statement lists as Python lists already; tuples stay tuples (copy for in-place edits)"""
    if isinstance(x, list): return [to_lists(y) for y in x]
    if isinstance(x, tuple): return tuple(to_lists(y) for y in x)
    return x

def strip_labels(x):
    """labels with no goto left (all resolved) are dropped"""
    if isinstance(x, list): return [strip_labels(y) for y in x if not (isinstance(y, tuple) and y and y[0] == 'label')]
    if isinstance(x, tuple): return tuple(strip_labels(y) for y in x)
    return x

def contains_goto(x, name):
    if isinstance(x, tuple):
        if len(x) == 2 and x[0] == 'goto' and x[1] == name: return True
        return any(contains_goto(y, name) for y in x)
    if isinstance(x, list): return any(contains_goto(y, name) for y in x)
    return False

def forward_gotos(stmts, whole):
    """Forward gotos to a label in the same statement list become `break 'label` out of a labeled block that runs
    from the first statement containing such a goto up to the label - only when EVERY goto to that label lies inside
    those statements (checked against the whole function). Applied to every statement list, innermost first."""
    def rec(x):
        if isinstance(x, tuple): return tuple(rec(y) for y in x)
        if isinstance(x, list): return forward_gotos(x, whole)
        return x
    stmts = [rec(st) for st in stmts]
    changed = True
    while changed:
        changed = False
        for i, st in enumerate(stmts):
            if not (isinstance(st, tuple) and st[0] == 'label'): continue
            name = st[1]
            js = [j for j in range(i) if contains_goto(stmts[j], name)]
            total = count_gotos(whole, name)
            inside = sum(count_gotos(stmts[j], name) for j in range(i))
            if not js or inside != total: continue
            j = js[0]
            body = [replace_goto(y, name) for y in stmts[j:i]]
            stmts = stmts[:j] + [('lblock', "'" + name, body)] + stmts[i + 1:]
            changed = True
            break
    return stmts

def backward_gotos(stmts, whole):
    """--goto-fallback, exact rule: a label whose gotos ALL lie in the statements after it in the same statement list
    (at any depth) becomes a loop around those statements that runs once (`'L: loop { ...; break 'L; }`); the gotos
    become `continue 'L`. The mirror image of forward_gotos(). Innermost lists first."""
    def rec(x):
        if isinstance(x, tuple): return tuple(rec(y) for y in x)
        if isinstance(x, list): return backward_gotos(x, whole)
        return x
    stmts = [rec(st) for st in stmts]
    changed = True
    while changed:
        changed = False
        for i, st in enumerate(stmts):
            if not (isinstance(st, tuple) and st[0] == 'label'): continue
            name = st[1]
            js = [j for j in range(i + 1, len(stmts)) if contains_goto(stmts[j], name)]
            total = count_gotos(whole, name)
            inside = sum(count_gotos(stmts[j], name) for j in js)
            if not js or inside != total: continue
            j = js[-1]
            def cont(x):
                if isinstance(x, tuple):
                    if len(x) == 2 and x[0] == 'goto' and x[1] == name: return ('gcont', "'" + name)
                    return tuple(cont(y) for y in x)
                if isinstance(x, list): return [cont(y) for y in x]
                return x
            stmts = stmts[:i] + [('gloop', "'" + name, [cont(y) for y in stmts[i + 1:j + 1]])] + stmts[j + 1:]
            changed = True
            break
    return stmts

def goto_dispatch(body, targets):
    """--goto-fallback, general rule for the gotos left over: the function body becomes a label-state machine
    (`'gd: loop { match __gpc { n => { ... } } }`). Only statements that CONTAIN a target label are taken apart into
    states (if / loops / switch / blocks, with C's break, continue and case fallthrough as state jumps); every other
    statement stays as it is inside one state. Every state ends in an explicit jump."""
    targets = set(targets); states = []; lmap = {}; blk = {}; gmap = {}
    def new(): states.append([]); return len(states) - 1
    def lab(n):
        if n not in lmap: lmap[n] = new()
        return lmap[n]
    def tainted(x):
        if isinstance(x, tuple):
            if len(x) == 2 and x[0] == 'label' and x[1] in targets: return True
            return any(tainted(y) for y in x)
        if isinstance(x, list): return any(tainted(y) for y in x)
        return False
    J = lambda n: ('gjump', n)
    def fixl(l, brk, cont, inloop, insw): return [fix(y, brk, cont, inloop, insw) for y in l]
    def fix(st, brk, cont, inloop, insw):
        """a statement kept whole: its jumps that leave it for a lowered construct become state jumps"""
        k = st[0]
        if k == 'goto': return J(lab(st[1])) if st[1] in targets else st
        if k == 'break':
            if st[1] is not None: return J(blk[st[1]]) if st[1] in blk else st
            return J(brk) if not inloop and not insw and brk is not False else st
        if k == 'continue': return J(cont) if not inloop and cont is not False else st
        if k == 'gcont': return J(gmap[st[1]]) if st[1] in gmap else st
        if k == 'block': return ('block', fixl(st[1], brk, cont, inloop, insw))
        if k in ('lblock', 'gloop'): return (k, st[1], fixl(st[2], brk, cont, inloop, insw))
        if k == 'if': return ('if', st[1], fixl(st[2], brk, cont, inloop, insw), None if st[3] is None else fixl(st[3], brk, cont, inloop, insw), st[4])
        if k == 'while': return ('while', st[1], fixl(st[2], brk, cont, True, False), st[3])
        if k == 'do': return ('do', fixl(st[1], brk, cont, True, False), st[2], st[3])
        if k == 'for': return ('for', st[1], st[2], st[3], fixl(st[4], brk, cont, True, False), st[5])
        if k == 'switch': return ('switch', st[1], [(ls, fixl(b, brk, cont, inloop, True)) for ls, b in st[2]], st[3])
        return st
    def lower(stmts, cur, exit, brk, cont):
        for st in stmts:
            k = st[0]
            if k == 'label' and st[1] in targets:
                n = lab(st[1]); states[cur].append(J(n)); cur = n; continue
            if not tainted(st):
                states[cur].append(fix(st, brk, cont, False, False)); continue
            if k == 'block':
                nxt = new(); lower(st[1], cur, nxt, brk, cont); cur = nxt
            elif k == 'lblock':
                nxt = new(); blk[st[1]] = nxt; lower(st[2], cur, nxt, brk, cont); cur = nxt
            elif k == 'gloop':
                h = new(); nxt = new(); gmap[st[1]] = h; states[cur].append(J(h)); lower(st[2], h, nxt, brk, cont); cur = nxt
            elif k == 'if':
                a = new(); nxt = new(); b = new() if st[3] is not None else nxt
                states[cur].append(('if', st[1], [J(a)], [J(b)], st[4]))
                lower(st[2], a, nxt, brk, cont)
                if st[3] is not None: lower(st[3], b, nxt, brk, cont)
                cur = nxt
            elif k == 'while':
                h = new(); b = new(); nxt = new()
                if st[3]: blk[st[3]] = nxt
                states[cur].append(J(h)); states[h].append(('if', st[1], [J(b)], [J(nxt)], 0))
                lower(st[2], b, h, nxt, h); cur = nxt
            elif k == 'do':
                b = new(); c = new(); nxt = new()
                if st[3]: blk[st[3]] = nxt
                states[cur].append(J(b)); lower(st[1], b, c, nxt, c)
                states[c].append(('if', st[2], [J(b)], [J(nxt)], 0)); cur = nxt
            elif k == 'for':
                h = new(); b = new(); stp = new(); nxt = new()
                if st[5]: blk[st[5]] = nxt
                if st[1] is not None: states[cur].append(('expr', st[1], 0))
                states[cur].append(J(h))
                states[h].append(J(b) if st[2] is None else ('if', st[2], [J(b)], [J(nxt)], 0))
                lower(st[4], b, stp, nxt, stp)
                if st[3] is not None: states[stp].append(('expr', st[3], 0))
                states[stp].append(J(h)); cur = nxt
            elif k == 'switch':
                arms = [new() for _ in st[2]]; nxt = new()
                if st[3]: blk[st[3]] = nxt
                states[cur].append(('switch', st[1], [(ls, [J(a)]) for (ls, _), a in zip(st[2], arms)], None))
                states[cur].append(J(nxt))   # no case matched and no default
                for i, (ls, b) in enumerate(st[2]):
                    lower(b, arms[i], arms[i + 1] if i + 1 < len(arms) else nxt, nxt, cont)   # fallthrough to the next arm
                cur = nxt
            else:
                raise SyntaxError('goto fallback: a label inside a %s statement' % k)
        states[cur].append(J(exit))
    lower(body, new(), None, False, False)
    return [('gdispatch', states)]

def count_gotos(x, name):
    if isinstance(x, tuple):
        if len(x) == 2 and x[0] == 'goto' and x[1] == name: return 1
        return sum(count_gotos(y, name) for y in x)
    if isinstance(x, list): return sum(count_gotos(y, name) for y in x)
    return 0

def replace_goto(x, name):
    if isinstance(x, tuple):
        if len(x) == 2 and x[0] == 'goto' and x[1] == name: return ('break', "'" + name)
        return tuple(replace_goto(y, name) for y in x)
    if isinstance(x, list): return [replace_goto(y, name) for y in x]
    return x

def gen_call_entry(addr, dec_dir):
    import os
    here = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'c2rs_in', addr + '.c')   # prepared input wins
    d3 = os.environ.get('C2RS_DEC3')   # module 4 (render_gen.sh): the re-decompile's signatures win where it has the callee
    d3fns = os.environ.get('C2RS_DEC3_FNS', '').split()   # only the functions the caller takes from the re-decompile
    if not os.path.exists(here) and d3 and addr in d3fns and os.path.exists('%s/%s.c' % (d3, addr)): here = '%s/%s.c' % (d3, addr)
    src = open(here if os.path.exists(here) else '%s/%s.c' % (dec_dir, addr)).read()
    # (a2m 2026-12-06) only the callee's header is read: lexing its whole body made every caller fail when one callee
    # had a construct the lexer does not know (a string literal). Comments first: a header comment may hold a brace.
    _h = re.sub(r'/\*.*?\*/', '', src, flags=re.S); _k = _h.find('{')
    if _k >= 0: src = _h[:_k] + '{ }'
    toks = lex(src); p = P(toks)
    rt = p.ctype(); p.nx(); p.eat('(')
    ps = []; va = False
    while not p.at(')'):
        if p.at('void') and p.peek(1)[1] == ')': p.nx(); break
        if p.at('.'): va = True; break   # `...`: the callee is variadic (its definition takes `va: &[u32]`)
        t = p.ctype(); p.nx(); ps.append(t)
        if p.at(','): p.nx()
    # a float10 (only with --x87-ext: without it the type is a double) stays one: the callee's definition takes / returns X80
    cty = lambda t: 'uint' if t.kind == 'ptr' else ('float' if t.size == 4 else 'float10' if t.size == 10 else 'double') if t.kind == 'float' else {'i32': 'int', 'u32': 'uint', 'i16': 'short', 'u16': 'ushort', 'i8': 'char', 'u8': 'byte', 'i64': 'longlong', 'u64': 'ulonglong'}[t.rust()]
    tmpl = 'crate::gen::f_%s(mem, sim, out%s%s)' % (addr, ''.join(', {%d}' % i for i in range(len(ps))), ', {va}' if va else '')
    return (tmpl, [cty(t) for t in ps] + (['...'] if va else []), None if rt.kind == 'void' else cty(rt))

def ends_in_jump(stmts):
    """The statement list ends in an unconditional goto/return/break/continue (code after it is unreachable)."""
    return bool(stmts) and isinstance(stmts[-1], tuple) and stmts[-1][0] in ('goto', 'return', 'break', 'continue')

def breaks_reach(copy, dest_path):
    """Every labeled `break 'L` in copy targets a labeled block defined inside copy or enclosing the destination
    (dest_path: the goto's path); else the copy would break to a block it is not in."""
    r = repr(copy)
    need = set(re.findall(r"\('break', \"('\w+)\"\)", r))
    have = set(re.findall(r"\('lblock', \"('\w+)\"", r))
    for st in dest_path:
        if st[0] == 'field' and st[1][0] == 'lblock': have.add(st[1][1])
        if st[0] == 'field' and st[1][0] in ('while', 'do', 'for'):
            lab = st[1][-1] if st[1][0] != 'for' else st[1][5]
            if isinstance(lab, str): have.add(lab)
    return need <= have

def tail_dup(body):
    """Gotos into another branch: if the goto and the label's block both end their branches (nothing follows them up
    to their common enclosing statement, and only if/else and plain blocks lie on both paths), replacing the goto by a
    copy of the statements after the label is exact. Applied until nothing changes; returns the new body."""
    def paths(x, target, path, out):
        # path: list of (list_obj_id, list, index) from the root
        if isinstance(x, list):
            for i, st in enumerate(x):
                p2 = path + [(x, i)]
                if st == target or (isinstance(st, tuple) and st == target): out.append(p2)
                walk_stmt(st, target, p2, out)
    def walk_stmt(st, target, path, out):
        if not isinstance(st, tuple): return
        for k, y in enumerate(st):
            if isinstance(y, list): paths(y, target, path + [('field', st, k)], out)
    def check(path):
        # every list position on the path must be the last element; enclosing statements only if/block/lblock
        for j, step in enumerate(path):
            if step[0] == 'field':
                st = step[1]
                if st[0] not in ('if', 'block', 'lblock'): return False
                continue
            lst, i = step
            last = len(lst) - 1
            # trailing labels with no code after them do not count
            while last > i and isinstance(lst[last], tuple) and lst[last][0] == 'label': last -= 1
            if i != last: return False
        return True
    changed = True
    while changed:
        changed = False
        labels = set(re.findall(r"\('label', '(\w+)'\)", repr(body)))
        for name in sorted(labels):
            gl = []; paths(body, ('label', name), [], gl)
            gg = []; paths(body, ('goto', name), [], gg)
            if len(gl) != 1 or not gg: continue
            lp = gl[0]
            llist, li = lp[-1]
            # terminated continuation: collected outward from the label through if/block statements only, it ends in
            # an unconditional goto/return (nothing after it is reachable) and has no break/continue: then ANY goto to
            # the label may be replaced by the copy (exact; the copy's own goto is resolved in a later round)
            tcopy = []
            for st in reversed(lp):
                if st[0] == 'field':
                    if st[1][0] not in ('if', 'block', 'lblock'): break
                    continue
                lst, i = st
                tcopy += strip_labels([c for c in lst[i + 1:] if not (isinstance(c, tuple) and c[0] == 'label')])
                if ends_in_jump(tcopy): break
            def breakable(path):   # the innermost loop or switch on a path (what an unlabeled break leaves)
                for st in reversed(path):
                    if st[0] == 'field' and st[1][0] in ('while', 'do', 'for', 'switch'): return st[1]
                return None
            # a continuation ending in the switch's own `break` is also exact when every goto lies in the SAME switch
            # with no loop in between (the break then leaves the same switch), e.g. shared case tails
            sw = breakable(lp)
            brk_ok = (bool(tcopy) and tcopy[-1] == ('break', None) and sw is not None and sw[0] == 'switch'
                      and all(breakable(gp) is sw for gp in gg)
                      and not re.search(r"\('(break|continue)'", repr(tcopy[:-1])))
            if (tcopy and (tcopy[-1][0] in ('goto', 'return') or brk_ok) and "('goto', '%s')" % name not in repr(tcopy)
                    and (brk_ok or not re.search(r"\('(break|continue)'", repr(tcopy)))
                    and not any(isinstance(c, tuple) and c[0] == 'label' for c in tcopy)):
                if all(breaks_reach(tcopy, gp) for gp in gg):
                    for gp in gg:
                        glist, gi = gp[-1]
                        glist[gi:gi + 1] = [('block', [c for c in tcopy])]
                    changed = True
                    break
            for gp in gg:
                # common prefix (the shared enclosing statement must be an if)
                n = 0
                while n < min(len(gp), len(lp)) and gp[n][0] is lp[n][0] and gp[n][1] is lp[n][1] if gp[n][0] != 'field' else False: n += 1
                n = 0
                while n < min(len(gp), len(lp)):
                    a, b = gp[n], lp[n]
                    if a[0] == 'field' and b[0] == 'field':
                        if a[1] is b[1] and a[2] == b[2]: n += 1; continue
                        break
                    if a[0] == 'field' or b[0] == 'field': break
                    if a[0] is b[0] and a[1] == b[1]: n += 1; continue
                    break
                # sibling case: the goto lies in an EARLIER statement of the same list than the one holding the
                # label: wrap the statements from the goto's one through the label's one in a labeled block; the goto
                # becomes the label's continuation up to the end of that statement + break (exact, loop-free path)
                if (n < len(gp) and n < len(lp) and gp[n][0] != 'field' and lp[n][0] != 'field' and gp[n][0] is lp[n][0]
                        and gp[n][1] < lp[n][1]):
                    if any(st[0] == 'field' and st[1][0] not in ('if', 'block', 'lblock') for st in lp[n + 1:]): continue
                    copy = []
                    for st in reversed(lp[n + 1:]):
                        if st[0] == 'field': continue
                        if ends_in_jump(copy): break   # the rest is unreachable from the label
                        lst, i = st
                        copy += strip_labels([c for c in lst[i + 1:] if not (isinstance(c, tuple) and c[0] == 'label')])
                    if "('goto', '%s')" % name in repr(copy): continue
                    loops_between = any(st[0] == 'field' and st[1][0] in ('while', 'do', 'for') for st in gp[n + 1:])
                    if loops_between and re.search(r"\('(break|continue)'", repr(copy)): continue
                    if not breaks_reach(copy, gp): continue
                    tail_dup.k = getattr(tail_dup, 'k', 0) + 1
                    lab = "'td%d" % tail_dup.k
                    glist, gi = gp[-1]
                    glist[gi:gi + 1] = [('block', copy + [('break', lab)])]
                    top, j, k2 = gp[n][0], gp[n][1], lp[n][1]
                    top[j:k2 + 1] = [('lblock', lab, top[j:k2 + 1])]
                    changed = True
                    break
                # the divergence must be inside the same statement (two different fields of one if)
                if n == 0 or not (gp[n][0] == 'field' and lp[n][0] == 'field' and gp[n][1] is lp[n][1] and gp[n][1][0] == 'if'):
                    continue
                # the copy is the label's continuation up to the end of its branch of the common if: the rest of
                # each enclosing statement list from the label outwards; no loop may lie on the label's path
                if any(st[0] == 'field' and st[1][0] not in ('if', 'block', 'lblock') for st in lp[n:]): continue
                copy = []
                for st in reversed(lp[n:]):
                    if st[0] == 'field': continue
                    if ends_in_jump(copy): break   # the rest is unreachable from the label
                    lst, i = st
                    copy += strip_labels([c for c in lst[i + 1:] if not (isinstance(c, tuple) and c[0] == 'label')])
                if "('goto', '%s')" % name in repr(copy): continue
                glist, gi = gp[-1]
                if not breaks_reach(copy, gp): continue
                if check(gp[n:]):
                    glist[gi:gi + 1] = [('block', [c for c in copy])]
                    changed = True
                    break
                # the goto is not at the end of its branch: wrap that branch of the common if in a labeled block,
                # the goto becomes the copy + break out of it (exact: the goto skips the rest of the branch). Not when
                # the copy has break/continue and loops lie between the branch and the goto.
                loops_between = any(st[0] == 'field' and st[1][0] in ('while', 'do', 'for') for st in gp[n:])
                if loops_between and re.search(r"\('(break|continue)'", repr(copy)): continue
                tail_dup.k = getattr(tail_dup, 'k', 0) + 1
                lab = "'td%d" % tail_dup.k
                glist[gi:gi + 1] = [('block', [c for c in copy] + [('break', lab)])]
                branch = gp[n][1][gp[n][2]]
                branch[:] = [('lblock', lab, branch[:])]
                changed = True
                break
            if changed: break
    return body

def read_exref(path):
    """the --exref table: tab-separated `<import name as Ghidra prints it, without _exref>\t<token, hex>`, # comments;
    a malformed row or a name given twice stops"""
    tab = {}
    for ln, l in enumerate(open(path), 1):
        if not l.strip() or l.startswith('#'): continue
        f = l.rstrip('\n').split('\t')
        if len(f) < 2 or not re.fullmatch(r'\w+', f[0]) or not re.fullmatch(r'(0x)?[0-9a-fA-F]{1,8}', f[1]): raise SyntaxError('--exref %s line %d: expected <name><tab><hex token>' % (path, ln))
        if f[0] in tab: raise SyntaxError('--exref %s line %d: %s is listed twice' % (path, ln, f[0]))
        tab[f[0]] = int(f[1], 16)
    return tab


def nan_map(toks, opts):
    """input relational operator ordinal -> 'T' / 'F' (x87 NaN result), from --nan (aligned by operator order with the
    input, or through --nanbase when reference patches changed the input) or a --nanclass override; a mismatch stops"""
    ops = rel_ops(toks)
    if opts.get('nan_explicit'):
        # --nan-explicit 1 (a2m 2026-12-10): the input IS a decompile made with the NaN terms kept, so every unordered
        # outcome is spelled in the text (`NAN(a) || NAN(b) || a < b`, `!NAN(a) && ...`, a status word's bits) and each
        # relational operator is the P-code compare itself: FLOAT_LESS / LESSEQUAL / EQUAL are false on an unordered
        # pair, FLOAT_NOTEQUAL is true. No class is aligned from a second text. That the input really is such a text
        # is not visible in it: the exporter states it as the site-facts family `nanterms` on the text row of this
        # very hash; without that row the function is rejected.
        sf = opts.get('sf')
        if sf is None or 'nanterms' not in sf['fams']: raise SiteReject('no text row', '--nan-explicit: no text row of this function lists the family `nanterms` (the input must be exported with the NaN terms kept)')
        if opts.get('nanclass'): raise SyntaxError('--nan-explicit takes no --nanclass')
        return {i: ('T' if op == '!=' else 'F') for i, op in enumerate(ops)}
    out = nan_map_base(toks, ops, opts)
    # --nanclass N=C,...: the class of operator N where the decompile has none (a compare a reference patch added: it
    # takes the class of the original compare it mirrors); a class the decompile already gives must not be overridden
    for item in filter(None, opts.get('nanclass', '').split(',')):
        n, c = item.split('='); n = int(n)
        if out.get(n) in ('T', 'F'): raise SyntaxError('--nanclass %s: operator %d already has class %s' % (item, n, out[n]))
        if c not in ('T', 'F') or n >= len(ops): raise SyntaxError('--nanclass %s: bad entry' % item)
        out[n] = c
    return out


NAN_STOPS = {'||', '&&', '|', '^', '&', '?', ':', '=', ',', ';', '{', '}'} | set(REL_OPS)
REL_NEG = {'<': '>=', '>=': '<', '>': '<=', '<=': '>', '==': '!=', '!=': '=='}
REL_SWAP = {'<': '>', '>': '<', '<=': '>=', '>=': '<=', '==': '==', '!=': '!='}


def rel_operands(tk, i):
    """the token values of the left and right operand of the relational operator at token index i, and the token
    indexes just outside them (the stop before the left operand, the stop after the right one)"""
    j, depth = i - 1, 0
    while j >= 0:
        k, v = tk[j][0], tk[j][1]
        if k == 'op' and v in (')', ']'): depth += 1
        elif k == 'op' and v in ('(', '['):
            if depth == 0: break
            depth -= 1
        elif depth == 0 and k == 'op' and v in NAN_STOPS: break
        j -= 1
    e, depth = i + 1, 0
    while e < len(tk):
        k, v = tk[e][0], tk[e][1]
        if k == 'op' and v in ('(', '['): depth += 1
        elif k == 'op' and v in (')', ']'):
            if depth == 0: break
            depth -= 1
        elif depth == 0 and k == 'op' and v in NAN_STOPS: break
        e += 1
    return [t[1] for t in tk[j + 1:i]], [t[1] for t in tk[i + 1:e]], j, e


def nan_align_negated(xt, nt, ncls):
    """(a2m 2026-12-10) The classes of xt's relational operators when its operator sequence differs from the NaN
    decompile's ONLY by compares the decompiler printed negated: the NaN text has `!(<guard> a op b)` (guard:
    `(NAN(a) || NAN(b)) ||`, class T, or `!NAN(a) && !NAN(b) &&`, class F; the `!(` encloses exactly the guard and the
    compare) where xt has the complement, `a neg(op) b` or `b swap(neg(op)) a`, with the SAME operand texts. The
    complement of a compare that is true on unordered is false on unordered and the reverse, so xt's operator takes
    the other class. Every other operator must be the same one with the same operand texts. Any other difference:
    None (the caller stops; the function stays a stub)."""
    xo = [i for i, (k, v, _) in enumerate(xt) if k == 'op' and v in REL_OPS]
    no = [i for i, (k, v, _) in enumerate(nt) if k == 'op' and v in REL_OPS]
    if len(xo) != len(no): return None
    out = []
    for n, (i, j) in enumerate(zip(xo, no)):
        xop, nop = xt[i][1], nt[j][1]
        if xop == nop:
            # on this path (the sequences differ somewhere) an operator that looks lined up must have the same operand
            # texts too: a shifted or re-ordered compare with the same operator must not lend its class
            if rel_operands(xt, i)[:2] != rel_operands(nt, j)[:2]: return None
            out.append(ncls[n]); continue
        if ncls[n] not in ('T', 'F'): return None
        nl, nr, js, je = rel_operands(nt, j)
        # the guard clause sits before the connective at js; before it `! (`, and that paren closes right after the compare
        if not (js >= 0 and nt[js][1] in ('||', '&&') and je < len(nt) and nt[je][1] == ')'): return None
        g, depth = js - 1, 0
        while g >= 0:
            k, v = nt[g][0], nt[g][1]
            if k == 'op' and v in (')', ']'): depth += 1
            elif k == 'op' and v in ('(', '['):
                if depth == 0: break
                depth -= 1
            elif depth == 0 and k == 'op' and v in NAN_STOPS: return None
            g -= 1
        if not (g >= 1 and nt[g][1] == '(' and nt[g - 1][1] == '!'): return None
        xl, xr, _, _ = rel_operands(xt, i)
        if not ((xop == REL_NEG[nop] and (xl, xr) == (nl, nr)) or (xop == REL_SWAP[REL_NEG[nop]] and (xl, xr) == (nr, nl))): return None
        out.append('F' if ncls[n] == 'T' else 'T')
    return out


def nan_map_base(toks, ops, opts):
    if not opts.get('nan'): return {}
    nt = lex(open(opts['nan']).read()); ncls = nan_classes(nt)
    if rel_ops(nt) == ops: return dict(enumerate(ncls))
    if not opts.get('nanbase'):
        al = nan_align_negated(toks, nt, ncls)   # only where the texts did not line up before
        if al is not None: return dict(enumerate(al))
        raise SyntaxError('the NaN decompile does not line up with the input (operators %d / %d)' % (len(rel_ops(nt)), len(ops)))
    bt = lex(open(opts['nanbase']).read())
    if rel_ops(bt) != rel_ops(nt):
        ncls = nan_align_negated(bt, nt, ncls)
        if ncls is None: raise SyntaxError('the NaN decompile does not line up with the base decompile')
    import difflib
    key = lambda tk: [(k, v) for k, v, _ in tk]
    bord = {n: i for i, n in enumerate(n for n, (k, v, _) in enumerate(bt) if k == 'op' and v in REL_OPS)}
    iord = {n: i for i, n in enumerate(n for n, (k, v, _) in enumerate(toks) if k == 'op' and v in REL_OPS)}
    out = {}
    for tag, i1, i2, j1, j2 in difflib.SequenceMatcher(None, key(toks), key(bt), autojunk=False).get_opcodes():
        if tag == 'equal':
            for d in range(i2 - i1):
                if i1 + d in iord: out[iord[i1 + d]] = ncls[bord[j1 + d]]
    return out   # operators the reference patches added have no class (a float one stops the translation)


SF_KINDS = {'cast-conv': 'cast', 'cast-bits': 'cast', 'shift-arith': 'shift', 'shift-logical': 'shift', 'fnan-bits': 'fnan', 'fcmp-bits': 'fcmp',
            'width-read': 'width', 'width-write': 'width', 'width-kept': 'width', 'piece-sext': 'piece', 'piece-zext': 'piece', 'piece-plain': 'piece', 'piece-mixed': 'piece'}
NAN_VALUE = re.compile(r'(?<![A-Za-z0-9_])(-?)\s*NAN\b(?!\s*\()')   # `NAN` / `-NAN` printed as a value (v5 family fnan); `NAN(x)` is the unordered test


def load_site_facts(opts, path):
    """--site-facts <tsv> (SITE-FACTS.md v2). Sets opts['sf'] = the function's rows per family; raises SiteReject for
    every fail-closed case of the spec (header, row type, kind, unsure, no text row, hash)."""
    if not opts.get('site_facts'): return
    fid = opts.get('fid', '0')
    sha = hashlib.sha256(open(path, 'rb').read()).hexdigest()
    fams, hashes = set(), set()
    sf = {'cast': {}, 'cast_hand': {}, 'cast_seen': {}, 'cast_cids': {}, 'shift': {}, 'shift_rows': {}, 'shift_seen': set(),
          'shift_stmt': {}, 'implied': [], 'asm': [], 'by_addr': {}, 'pending': [], 'copied': [], 'fnan': {}, 'fcmp': {}, 'fcmp_seen': set(), 'piece': {}, 'piece_rank': {}}
    # --sf-hand-lines: statements a reference patch rewrote so that every conversion and every bit copy in them is written
    # out (`*(float *)&x`). Their cast rows are for the old text: dropped, and the count rule is not applied to them.
    # Everything else stays fail-closed, an implied conversion on such a line too.
    # A cast still printed on such a line is translated as a conversion, so the line must have that many conversion rows of
    # its direction and size: a bit copy left as a plain cast rejects (`hand cast`).
    sf['byhand_conv'], sf['byhand_x87'] = {}, {}
    sf['byhand'] = {int(x): 0 for x in filter(None, opts.get('sf_hand_lines', '').split(','))}
    with open(opts['site_facts'], encoding='utf-8') as f:
        first = f.readline().rstrip('\n')
        if first not in ('#site-facts v3', '#site-facts v4', '#site-facts v5', '#site-facts v6'): raise SiteReject('format', 'header %r, this reader takes `#site-facts v3` to `v6`' % first[:30])
        for l in f:
            if l.startswith('#') or not l.strip(): continue
            r = l.rstrip('\n').split('\t')
            if r[0] not in ('text', 'fact'): raise SiteReject('format', 'unknown row type %r' % r[0][:20])
            if len(r) < 2 or r[1] != fid: continue
            if r[0] == 'text':
                if len(r) < 5: raise SiteReject('format', 'a text row with %d fields' % len(r))
                if r[4] != 'asm' and r[3] != 'width': fams.update(x for x in r[3].split(',') if x); hashes.add(r[2])
                continue
            if len(r) < 8: raise SiteReject('format', 'a fact row with %d fields' % len(r))
            kind, addr, ordn, line, src, det = r[2], r[3], r[4], r[5], r[6], r[7].split()
            if kind == 'unsure' and r[7].startswith('width '): continue   # v6 width rows: read by --width-facts only
            if kind == 'unsure': raise SiteReject('unsure', r[7])
            fam = SF_KINDS.get(kind)
            if fam is None or (fam in ('fnan', 'fcmp', 'piece') and first not in ('#site-facts v5', '#site-facts v6')) or (fam == 'width' and first != '#site-facts v6'): raise SiteReject('format', 'unknown kind %r' % kind[:30])
            if fam == 'width': continue   # v6 width rows: read by --width-facts only
            if src == 'asm': sf['asm'].append((kind, addr)); continue
            if src not in ('pcode', 'hand'): raise SiteReject('format', 'unknown source %r' % src[:20])
            if fam == 'fcmp':   # v5: an `==` / `!=` token that compares the operands' BITS, by its position (token line, rank among the `==` / `!=` tokens of the line)
                if src not in ('pcode', 'hand') or len(det) < 4 or det[0] not in ('4', '8') or det[1] not in ('INT_EQUAL', 'INT_NOTEQUAL'): raise SiteReject('format', 'a fcmp-bits row with the detail %r' % r[7][:40])
                pos = (int(det[2]), int(det[3]))
                if pos in sf['fcmp']: raise SiteReject('position', 'two fcmp rows for the token %d of line %d' % (pos[1], pos[0]))
                sf['fcmp'][pos] = (int(det[0]), det[1]); continue
            if fam == 'piece':   # v5: the extension of a printed sub-piece, by its position (token line, rank among the piece tokens of the line)
                if src not in ('pcode', 'hand') or len(det) < 6: raise SiteReject('format', 'a piece row with %d detail fields' % len(det))
                key, rk = (int(det[4]), int(det[0]), int(det[1])), int(det[5])
                if rk in sf['piece_rank'].setdefault(key[0], set()): raise SiteReject('position', 'two piece rows for piece token %d of line %d' % (rk, key[0]))
                sf['piece_rank'][key[0]].add(rk); sf['piece'].setdefault(key, []).append((rk, kind)); continue
            if fam == 'fnan':   # v5: the bits of a `NAN` / `-NAN` value token, by its position (token line, rank)
                if src != 'pcode' and src != 'hand' or len(det) < 4: raise SiteReject('format', 'a fnan-bits row with %d detail fields' % len(det))
                pos = (int(det[2]), int(det[3]))
                if pos in sf['fnan']: raise SiteReject('position', 'two fnan rows for NAN token %d of line %d' % (pos[1], pos[0]))
                sf['fnan'][pos] = (int(det[0]), int(det[1], 16)); continue
            sf['by_addr'].setdefault(addr, set()).add(kind)
            if fam == 'cast':
                isz, osz = int(det[1]), int(det[2])
                if 10 in (isz, osz):
                    # rule 3a: with --x87-ext c2rs converts float10 on its own x87 path and counts no site for it;
                    # without it a float10 is a double in the text: 10 counts as 8, and a bit copy cannot be done
                    if opts.get('x87ext'): continue
                    if kind == 'cast-bits': raise SiteReject('x87', 'a bit copy with a 10-byte side at %s (line %s)' % (addr, line))
                    isz, osz = min(isz, 8), min(osz, 8)
                grp = (int(line), det[0])
                if grp[0] in sf['byhand']:
                    sf['byhand'][grp[0]] += 1
                    if kind == 'cast-conv': k = grp + (osz,); sf['byhand_conv'][k] = sf['byhand_conv'].get(k, 0) + 1
                    continue
                if src == 'hand' and len(det) > 4 and det[4] == 'settles': sf['cast_hand'].setdefault(grp + (osz,), {})[int(ordn)] = kind
                else: sf['cast'].setdefault(grp, {}).setdefault(osz, []).append((kind, isz, osz))
            else:
                pos = (int(det[2]), int(det[3]))
                if pos in sf['shift']: raise SiteReject('position', 'two shift rows for token %d of line %d' % (pos[1], pos[0]))
                sf['shift'][pos] = (kind, int(det[1])); sf['shift_rows'].setdefault(int(line), set()).add(pos)
    sf['piece'] = {k: [x[1] for x in sorted(v)] for k, v in sf['piece'].items()}   # per (line, offset, length): kinds in token order
    for fam in ('cast', 'shift'):
        if fam not in fams: raise SiteReject('no text row', 'no text row of this function lists the family `%s`' % fam)
    if hashes != {sha}: raise SiteReject('hash', 'the text row(s) are for another text than this input (%s...)' % sha[:12])
    for kind, addr in sf['asm']:   # an asm row never decides: it must agree with the pcode row(s) at its address
        got = sf['by_addr'].get(addr)
        if got and got != {kind}: raise SiteReject('asm conflict', 'at %s the asm row says %s, the pcode row %s' % (addr, kind, '/'.join(sorted(got))))
    sf['fams'] = fams
    opts['sf'] = sf


def load_width_facts(opts, path):
    """--width-facts <tsv> (site facts v6, family width; independent of --site-facts, whose families stay off unless
    given): opts['wf'] = {'width': {(address, token line, rank): (kind, instruction, bytes, sign)}, 'unsure': {address:
    reason}, 'fams'}. Fail closed: a file older than v6, a malformed row, no text row for this input's hash."""
    fid = opts.get('fid', '0'); sha = hashlib.sha256(open(path, 'rb').read()).hexdigest()
    wf = {'width': {}, 'unsure': {}, 'fams': set()}; hashes = set()
    with open(opts['width_facts'], encoding='utf-8') as f:
        first = f.readline().rstrip('\n')
        if first != '#site-facts v6': raise SiteReject('format', 'header %r: --width-facts needs `#site-facts v6`' % first[:30])
        for l in f:
            if l.startswith('#') or not l.strip(): continue
            r = l.rstrip('\n').split('\t')
            if r[0] not in ('text', 'fact'): raise SiteReject('format', 'unknown row type %r' % r[0][:20])
            if len(r) < 2 or r[1] != fid: continue
            if r[0] == 'text':
                if len(r) < 5: raise SiteReject('format', 'a text row with %d fields' % len(r))
                if r[3] == 'width': wf['fams'].add('width'); hashes.add(r[2])
                continue
            if len(r) < 8: raise SiteReject('format', 'a fact row with %d fields' % len(r))
            kind, addr, src, det = r[2], r[3], r[6], r[7].split()
            if kind == 'unsure':
                if r[7].startswith('width ') and len(det) > 1: wf['unsure'][int(det[1], 16)] = r[7]
                continue
            if SF_KINDS.get(kind) != 'width': continue
            if src not in ('pcode', 'hand') or len(det) < 5 or det[2] not in ('sx', 'zx', '-'): raise SiteReject('format', 'a %s row with the detail %r' % (kind, r[7][:40]))
            pos = (int(det[0], 16), int(det[3]), int(det[4]))
            if pos in wf['width']: raise SiteReject('position', 'two width rows for the token %d of 0x%x on line %d' % (pos[2], pos[0], pos[1]))
            wf['width'][pos] = (kind, int(addr, 16), int(det[1]), det[2])
    wb = opts.get('width_base')   # (2026-12-10, a narrow line-preserving carry) explicit, never discovered
    if wb:
        bsha = hashlib.sha256(open(wb, 'rb').read()).hexdigest()
        if wf['fams'] and hashes != {bsha}: raise SiteReject('hash', 'the width text row is for another text than the base %s (%s...)' % (wb, bsha[:12]))
        bl, il = open(wb, 'rb').read().split(b'\n'), open(path, 'rb').read().split(b'\n')
        if len(bl) != len(il): raise SiteReject('carry', 'the input has %d lines, the base %s %d: not line-preserving' % (len(il), wb, len(bl)))
        wf['difflines'] = [k + 1 for k in range(len(il)) if il[k] != bl[k]]
        print('// c2rs width base: %s sha256 %s; input sha256 %s; refpatch row: %s; differing lines: %s' % (wb, bsha, sha, opts.get('width_base_row', '-'), ','.join(map(str, wf['difflines'])) or 'none'))
    elif wf['fams'] and hashes != {sha}: raise SiteReject('hash', 'the width text row is for another text than this input (%s...)' % sha[:12])
    opts['wf'] = wf


def raw_pack_mixed(csrc):
    """--sf-raw-pack (SITE-FACTS.md, raw pack): the names that are also used as a float value somewhere in the function,
    by the text: a float value stored into the name (`X = (float)...` other than a CONCAT pack), the name stored into
    float memory (`*(float *)... = X;`) or into a variable declared float (`fVarN = X;`). Such a name is used both ways:
    the rule refuses it."""
    floats = set(re.findall(r'^\s*(?:float|float10|double)\s+\*?(\w+);', csrc, re.M))
    mixed = set(re.findall(r'\b(\w+) = \(float\)(?!CONCAT)', csrc))
    mixed |= set(re.findall(r'\(float \*\)[^;=]*\) = (\w+);', csrc))
    for lhs, rhs in re.findall(r'\b(\w+) = (\w+);', csrc):
        if lhs in floats: mixed.add(rhs)
    return mixed


def width_audit(opts, csrc):
    """(--width-facts, site facts v6) Per global the asm pass sees accessed with more than
    one size: every token of it in the text has a width row; each row's instruction accesses it with the row's size (a
    narrow read with the row's sx/zx; none or unclear is a reject) and direction; every access instruction of it is
    cited by a row; a narrow store is only the printed `G = CONCATxy((cast)H, lo)` whose H = G + bytes is a width-kept
    row of that line. A global failing any of these is rejected together with every mixed-width global whose byte range
    (address .. address + widest access) overlaps its own (an overlap cluster): rejected globals keep exactly today's
    emission and are listed (stderr `c2rs width REJECT ...` and an output comment), never silently. Sets
    opts['width_site'] = {(address, line, rank): row} for the accepted globals' tokens."""
    if not opts.get('width_facts'): return
    sf = opts['wf']; ins = getattr(asm_global_types, 'ins', {})
    mixed = {a for a, l in ins.items() if len({x[1] for x in l}) > 1}
    per, pos = {}, []
    for k, v, ln in lex(csrc):
        mg = re.fullmatch(r'_?DAT_([0-9a-f]{8})', v) if k == 'id' else None
        if not mg: continue
        a = int(mg.group(1), 16); r = per.get((ln, a), 0); per[(ln, a)] = r + 1
        if a in mixed: pos.append((a, ln, r, v))
    if pos and 'width' not in sf['fams']: raise SiteReject('no text row', 'no text row of this function lists the family `width` (mixed-width globals: %s)' % ', '.join('0x%x' % a for a in sorted(mixed)))
    if sf.get('difflines'):
        # the carry rule: no differing line holds a v6 fact row of the base or a token of an audited global (a mixed-width
        # global of this function or one whose byte range meets one); else the function rejects
        aud = set(mixed)
        rngs = [(a, a + max(x[1] for x in ins[a])) for a in mixed]
        aud |= {g for g, l in ins.items() for (lo, hi) in rngs if g < hi and lo < g + max(x[1] for x in l)}
        tok = {}
        for k, v, ln in lex(csrc):
            mg = re.fullmatch(r'_?DAT_([0-9a-f]{8})', v) if k == 'id' else None
            if mg: tok.setdefault(ln, set()).add(int(mg.group(1), 16))
        # (2026-12-10) differing lines carry NOTHING: no fact row keyed to a differing line is applied
        # (an explicit per-line exemption driven by the differing-line set: the rows are removed before any use and
        # listed), and the emitted text of every differing line must equal the flag-off text (checked after translation)
        for ln in sf['difflines']:
            hit = tok.get(ln, set()) & aud
            if hit: raise SiteReject('carry', 'the differing line %d holds the audited global(s) %s' % (ln, ', '.join('0x%x' % g for g in sorted(hit))))
        dl = set(sf['difflines'])
        for k in sorted(k for k in sf['width'] if k[1] in dl):
            f = sf['width'].pop(k)
            print('// c2rs width carry: not applied (differing line): line %d, 0x%x token %d, %s %d bytes at 0x%x' % (k[1], k[0], k[2], f[0][6:], f[2], f[1]))
        opts['width_carry_lines'] = sorted(dl)
    def kept_ok(a, ia):   # the instruction stores the bytes just below a and touches nothing of a
        return not [x for x in ins.get(a, []) if x[0] == ia] and any(x[0] == ia and x[3] and g + x[1] == a for g, l in ins.items() for x in l)
    site, bad = {}, {}
    def no(a, msg): bad.setdefault(a, []).append(msg)
    for a, ln, r, v in pos:
        f = sf['width'].get((a, ln, r))
        if f is None:
            no(a, '(unsure) ' + sf['unsure'][a] if a in sf['unsure'] else '(position) no width row for the token %d of %s on line %d' % (r, v, ln)); continue
        kind, ia, b, sg = f
        if kind == 'width-kept':
            if not kept_ok(a, ia): no(a, '(disagreement) the width-kept row of %s line %d cites 0x%x, which does not store the bytes below it' % (v, ln, ia))
            else: site[(a, ln, r)] = f
            continue
        acc = [x for x in ins.get(a, []) if x[0] == ia]
        if not acc: no(a, '(disagreement) the %s row of %s line %d cites 0x%x, which does not access 0x%x' % (kind, v, ln, ia, a)); continue
        x = acc[0]
        if x[1] != b: no(a, '(disagreement) the %s row of %s line %d says %d bytes, the instruction at 0x%x %d' % (kind, v, ln, b, ia, x[1])); continue
        if (kind == 'width-write' and not x[3]) or (kind == 'width-read' and not x[4]): no(a, '(disagreement) the %s row of %s line %d: the instruction at 0x%x does not %s it' % (kind, v, ln, ia, 'write' if kind == 'width-write' else 'read')); continue
        if kind == 'width-read' and b < 4:
            if sg == '-' or x[2] == '-': no(a, '(sign) the %d-byte read of %s line %d (0x%x) has no sign (row %s, asm %s)' % (b, v, ln, ia, sg, x[2])); continue
            if sg != x[2]: no(a, '(disagreement) the %d-byte read of %s line %d: row %s, asm %s at 0x%x' % (b, v, ln, sg, x[2], ia)); continue
        site[(a, ln, r)] = f
    printed = {p[0] for p in pos}
    for a in sorted(printed):
        cited = {f[1] for (g, _, _), f in sf['width'].items() if g == a}
        for x in ins[a]:
            if x[0] not in cited: no(a, '(uncited) the instruction at 0x%x (%d bytes) accesses 0x%x; no width row cites it' % (x[0], x[1], a))
    lines = csrc.split('\n')
    for (a, ln, r), f in sorted(site.items()):
        if f[0] != 'width-write': continue
        t = opts['globals'].get('DAT_%08x' % a, I32)
        if f[2] >= t.size: continue
        m = re.match(r'\s*_?DAT_%08x\s*=\s*CONCAT(\d)(\d)\(\s*(?:\(\w+\)\s*)?_?DAT_%08x\s*,' % (a, a + f[2]), lines[ln - 1])
        kf = sf['width'].get((a + f[2], ln, 0))
        if not (m and int(m.group(2)) == f[2] and int(m.group(1)) + int(m.group(2)) == t.size and kf and kf[0] == 'width-kept' and kf[1] == f[1] and kept_ok(a + f[2], f[1])):
            no(a, '(store-width) line %d stores %d bytes of 0x%x (instruction 0x%x) where the text prints %d, not as the unchanged upper bytes plus a new low part' % (ln, f[2], a, f[1], t.size))
    # overlap clusters: a rejected global rejects every printed mixed-width global whose byte range meets its own
    rng = {a: (a, a + max(x[1] for x in ins[a])) for a in printed}
    rej = set(bad); grow = True
    while grow:
        grow = False
        for a in printed - rej:
            if any(rng[a][0] < rng[b][1] and rng[b][0] < rng[a][1] for b in rej):
                no(a, '(overlap) its bytes 0x%x..0x%x meet a rejected global' % rng[a]); rej.add(a); grow = True
    opts['width_site'] = {k: f for k, f in site.items() if k[0] not in rej}
    opts['width_rej'] = {a: bad[a] for a in sorted(rej)}
    for a in sorted(rej):
        msg = 'c2rs width REJECT %s 0x%x: %s' % (opts.get('fid'), a, ' | '.join(dict.fromkeys(bad[a]))[:600])
        sys.stderr.write(msg + '\n'); print('// ' + msg)
    for (a, ln, r), f in sorted(opts['width_site'].items()):
        print('// c2rs width: 0x%x line %d token %d: %s %d bytes %s at 0x%x' % (a, ln, r, f[0][6:], f[2], f[3], f[1]))


def nan_value_bits(raw, opts):
    """(site facts v5, family fnan) The text prints a float constant whose bits have a NaN's shape as `NAN` / `-NAN`: no
    payload. With site facts, every such token is replaced by the identifier NAN_BITS_<8 hex>, the bits the decompiler
    holds for that very token (row key: token line, rank among the NAN value tokens of the line). Fail closed: no text
    row for the family, a token without a row, a row without a token, a sign or shape that disagrees with the print,
    a size other than 4. Lines are kept. Without --site-facts the text is unchanged (the identifier NAN stops the
    translation, as before)."""
    sf = opts.get('sf'); lines = raw.split('\n'); used = set(); found = False
    for ln, text in enumerate(lines, 1):
        if text.lstrip().startswith(('//', '/*')) or 'NAN' not in text: continue
        rank = [0]
        def sub(m):
            nonlocal found
            found = True
            if sf is None: return m.group(0)
            if 'fnan' not in sf['fams']: raise SiteReject('no text row', 'no text row of this function lists the family `fnan` (the text prints a NAN value)')
            pos = (ln, rank[0]); rank[0] += 1
            if pos not in sf['fnan']: raise SiteReject('position', 'the NAN value token %d of line %d has no row' % (pos[1], pos[0]))
            size, bits = sf['fnan'][pos]; used.add(pos)
            if size != 4: raise SiteReject('size', 'the NAN value token %d of line %d is %d bytes (only a 4-byte one is translated)' % (pos[1], pos[0], size))
            if not ((bits >> 23) & 0xff == 0xff and bits & 0x7fffff) or (bits >> 31 == 1) != (m.group(1) == '-'):
                raise SiteReject('disagreement', 'the row of NAN value token %d of line %d has the bits %#x, not a NaN of the printed sign' % (pos[1], pos[0], bits))
            return 'NAN_BITS_%08x' % bits
        lines[ln - 1] = NAN_VALUE.sub(sub, text)
    if sf is not None:
        for pos in sorted(set(sf['fnan']) - used): raise SiteReject('position', 'the fnan row for NAN token %d of line %d has no token in the text' % (pos[1], pos[0]))
    return '\n'.join(lines)


def check_site_facts(opts):
    """after the translation: every row must have met a site of the text and every site a row (rules 4 and 5)"""
    sf = opts.get('sf')
    if sf is None: return
    if sf['implied']:
        raise SiteReject('count', '%d conversion(s) between a float and a non-float value without a printed cast, first: %s' % (len(sf['implied']), sf['implied'][0]))
    for ln, k in sorted(sf['byhand'].items()):
        m = sum(len(v) for g, seen in sf['cast_seen'].items() if g[0] == ln for v in seen.values())
        if k == 0 and m == 0 and not any(x[0] == ln for x in sf['fcmp']): raise SiteReject('hand line', 'line %d of --sf-hand-lines has no cast or compare row and no cast in the text' % ln)
    bad = []
    for grp in sorted({k[:2] for k in sf['byhand_conv']} | {g for g in sf['cast_seen'] if g[0] in sf['byhand']}):
        seen = sf['cast_seen'].get(grp, {})
        for z in sorted(set(seen) | {k[2] for k in sf['byhand_conv'] if k[:2] == grp}):
            m, n = len(seen.get(z, ())), sf['byhand_conv'].get(grp + (z,), 0)
            if not m <= n <= m + len(sf['byhand_x87'].get(grp + (z,), ())): bad.append('%d printed %s cast(s) to %d bytes on the listed line %d, but %d conversion row(s): %s' % (m, grp[1], z, grp[0], n,
                'a bit copy is still written as a conversion' if m > n else 'a conversion of the original is lost (the operand is typed as an integer)'))
    if bad: raise SiteReject('hand cast', ' | '.join(bad))
    for grp in sorted(set(sf['cast']) | set(sf['cast_seen'])):
        if grp[0] in sf['byhand']: continue
        rows, seen = sf['cast'].get(grp, {}), sf['cast_seen'].get(grp, {})
        n, m = sum(len(v) for v in rows.values()), sum(len(v) for v in seen.values())
        if n != m: raise SiteReject('count', '%d %s cast row(s) for the statement at line %d, %d in the text' % (n, grp[1], grp[0], m))
        for z in sorted(set(rows) | set(seen)):
            if len(rows.get(z, ())) != len(seen.get(z, ())):
                raise SiteReject('size', '%d %s cast row(s) to %d bytes for the statement at line %d, %d in the text (the counts of the statement agree)' % (len(rows.get(z, ())), grp[1], z, grp[0], len(seen.get(z, ()))))
    if sf['pending']: raise SiteReject('disagreement', sf['pending'][0])
    for pos in sorted(set(sf['fcmp']) - sf['fcmp_seen']):
        if pos[0] in sf['byhand']: continue   # the patch wrote the compare out on integers: a compare still on floats would have met its row
        raise SiteReject('position', 'the fcmp row for the `==` / `!=` token %d of line %d met no compare with a float operand in the translated text' % (pos[1], pos[0]))
    for pos in sorted(set(sf['shift']) ^ sf['shift_seen']):
        raise SiteReject('position', 'the `>>` token %d of line %d has %s' % (pos[1], pos[0], 'a row but is not in the translated text' if pos in sf['shift'] else 'no row'))
    for ln in sorted(set(sf['shift_rows']) | set(sf['shift_stmt'])):
        if sf['shift_rows'].get(ln, set()) != sf['shift_stmt'].get(ln, set()):
            raise SiteReject('count', '%d shift row(s) for the statement at line %d, %d in the text' % (len(sf['shift_rows'].get(ln, ())), ln, len(sf['shift_stmt'].get(ln, ()))))


def translate(src, opts):
    if opts.get('sf_raw_pack'): opts['raw_pack_mixed'] = raw_pack_mixed(src)
    toks = lex(src)
    opts['nancls'] = nan_map(toks, opts)
    p = P(toks)
    # skip anything before the function (comments already gone)
    name, rt, params, decls, body = p.func()
    opts['variadic'] = bool(getattr(p, 'variadic', False))
    if opts.get('ftree'):   # --ftree: float chains in the original's order (default off: the text's left-to-right reading)
        opts['ftree_notes'] = []
        body = reassoc(body, read_ftree(opts['ftree'], src, toks, opts.get('raw_text')), opts['ftree_notes'])
    if opts.get('signature'):
        params = [(pn, parse_ctype(t)) for (pn, _), t in zip(params, opts['signature'])]
    # `_param_N`: Ghidra's 32-bit view of the stack slot of a narrow parameter param_N. A 32-bit local initialised from
    # the parameter; refused when param_N is read after the first write to _param_N (the two would diverge)
    rb = repr(body)
    for pn, pt in params:
        wide = '_' + pn
        if "('id', '%s')" % wide not in rb: continue
        state = {'written': False}
        def walk(x):   # textual evaluation order: an assignment's right side before its target
            if isinstance(x, list):
                for y in x: walk(y)
                return
            if not isinstance(x, tuple) or not x: return
            if x[0] == 'asg':
                walk(x[3])
                if x[2] == ('id', wide): state['written'] = True
                else: walk(x[2])
                return
            if x[0] == 'id' and len(x) == 2 and x[1] == pn and state['written']:
                raise SyntaxError('%s read after a write to %s' % (pn, wide))
            for y in x[1:]: walk(y)
        walk(body)
        decls = list(decls) + [(wide, parse_ctype('uint'), None)]
        q = P(lex('%s = (uint)%s;' % (wide, pn)))
        body = [q.stmt()] + list(body)
    # lint: `ptrvar = DAT_x + n` (or - n) where DAT_x has no explicit pointer type: the decompile scales n by DAT_x's
    # element size, an int-typed global would add bytes (silently wrong). Requires --global DAT_x=T *.
    # sign of narrow globals the asm gives no evidence for (no movsx/movzx): Ghidra's own type shows in comparisons;
    # `DAT_x == -1` / `DAT_x < 0` (a negative constant) means Ghidra typed it signed (`cmp bl,0xff` in the asm)
    def negconst(e): return e[0] == 'un' and e[1] == '-' and e[2][0] == 'num'
    def signscan(x):
        if isinstance(x, list):
            for y in x: signscan(y)
            return
        if not isinstance(x, tuple) or not x: return
        if x[0] == 'bin' and x[1] in ('==', '!=', '<', '>', '<=', '>='):
            for a, b in ((x[2], x[3]), (x[3], x[2])):
                if a[0] == 'id' and a[1].lstrip('_') in opts.get('sign_unknown', ()) and (negconst(b) or (b[0] == 'num' and b[1] == 0 and x[1] in ('<', '>=') and a is x[2])):
                    t = opts['globals'].get(a[1])
                    if t is not None and t.kind == 'int' and not t.signed and t.size < 4:
                        opts['globals'][a[1]] = T('int', t.size, True)
        # `DAT_x = (short)expr` / `(char)expr`: Ghidra's type of x is signed (the asm may keep the value in a register
        # and sign-extend it there, never loading x, e.g. 0x4312c0 and the global 0x4b394e)
        if x[0] == 'asg' and x[1] == '=' and x[2][0] == 'id' and x[2][1].lstrip('_') in opts.get('sign_unknown', ()) and x[3][0] == 'cast':
            ct = x[3][1]; t = opts['globals'].get(x[2][1])
            if t is not None and t.kind == 'int' and t.size < 4 and ct.kind == 'int' and ct.size == t.size and ct.signed != t.signed:
                opts['globals'][x[2][1]] = T('int', t.size, ct.signed)
        for y in x[1:]: signscan(y)
    signscan(body)
    explicit = opts.get('explicit', set(opts['globals']))   # types given with --global (an int where the offset is in bytes)
    ptrvars = {n for n, t, *_ in list(decls) + [(pn, pt) for pn, pt in params] if t.kind == 'ptr'}
    def lint(x):
        if isinstance(x, list):
            for y in x: lint(y)
            return
        if not isinstance(x, tuple) or not x: return
        if x[0] == 'asg' and x[1] == '=' and x[2][0] == 'id' and x[2][1] in ptrvars:
            r = x[3]
            while r[0] == 'cast': r = r[2]
            # (2026-11-24) the decompiler's own type of the global in this function (--ghidra-types) settles the scaling
            # too: a pointer type scales, an integer type is a byte offset
            if r[0] == 'bin' and r[1] in '+-' and r[2][0] == 'id' and re.match(r'_?DAT_', r[2][1]) and r[2][1] not in explicit \
                    and r[2][1] not in opts.get('gtyped', ()):
                raise SyntaxError('pointer arithmetic on %s (assigned to %s): give --global %s=T * (or =int for byte offsets), checked against the asm' % (r[2][1], x[2][1], r[2][1]))
        for y in x[1:]: lint(y)
    lint(body)
    # (a2m 2026-12-07) Register placeholders. Ghidra writes extraout_<reg> for a register it sees live after a call,
    # in_<reg> / unaff_<reg> for one live at function entry. c2rs has no value for them: as locals they start at 0.
    # For the x87 stack forms (extraout_ST*, in_ST*) that is a wrong value wherever the original has a live one (a
    # value kept on the x87 stack across __ftol, which pops only its argument), so a function that reads one is
    # REJECTED unless the game's allowlist names the site: --placeholder-allow <tsv>, rows
    # `function<TAB>variable<TAB>verdict<TAB>reason` (all four required: the list is a record, not a switch).
    # --placeholder-report <file> appends every placeholder read of every form (survey; changes nothing).
    ph = sorted(set(re.findall(r"\('id', '((?:extraout|in|unaff)_\w+)'\)", repr(body))))
    if ph and opts.get('placeholder_report'):
        with open(opts['placeholder_report'], 'a', newline='\n', encoding='utf-8') as rf:
            for n in ph: rf.write('%s\t%s\n' % (opts.get('fid', '0'), n))
    unbound = [n for n in ph if re.match(r'(extraout|in)_ST\d', n) and (opts.get('fid', '0'), n) not in opts.get('placeholder_allow', ())]
    if unbound:
        raise SyntaxError('x87 stack value read without a binding (it would be 0.0): %s; fix the input, or list the site in --placeholder-allow with verdict and reason' % ', '.join(unbound))
    body = forward_gotos(body, body)
    body = tail_dup(to_lists(body))
    body = forward_gotos(body, body)
    left = sorted(set(re.findall(r"\('goto', '(\w+)'\)", repr(body))))
    if left and opts.get('goto_fallback'):
        # (a2m 2026-12-07) only when the passes above left gotos: the exact backward rule, the forward rule once more
        # (a label may have become reachable), then the label-state machine for what is still left
        body = backward_gotos(body, body)
        body = forward_gotos(body, body)
        left = sorted(set(re.findall(r"\('goto', '(\w+)'\)", repr(body))))
        if left:
            body = goto_dispatch(body, left)
            left = sorted(set(re.findall(r"\('goto', '(\w+)'\)", repr(body))))
        opts['goto_fallback_used'] = 'dispatch' if "('gdispatch'" in repr(body) else 'loop'
    if left: raise SyntaxError('gotos the tool cannot resolve (restructure by hand): ' + ', '.join(left))
    if "('label'" in repr(body): body = strip_labels(body)
    g = Gen(name, rt, params, decls, opts)
    fname = opts.get('name') or 'f_' + name.split('_')[-1]
    return g.generate(fname, body)

PRELUDE = '''// Helpers of the generated code (c2rs): C division and remainder on 32-bit x86 (truncating; a division by zero
// would trap in the original and gives 0 here).
#[inline] pub fn c_div_i32(a: i32, b: i32) -> i32 { if b == 0 { 0 } else { a.wrapping_div(b) } }
#[inline] pub fn c_rem_i32(a: i32, b: i32) -> i32 { if b == 0 { 0 } else { a.wrapping_rem(b) } }
#[inline] pub fn c_div_u32(a: u32, b: u32) -> u32 { if b == 0 { 0 } else { a / b } }
#[inline] pub fn c_rem_u32(a: u32, b: u32) -> u32 { if b == 0 { 0 } else { a % b } }
/// The scratch stack of the generated code's locals (the original's stack frames): it grows down from
/// SCRATCH + 0x10000; the harness maps SCRATCH .. SCRATCH + 0x10000.
thread_local!(static SP: std::cell::Cell<u32> = std::cell::Cell::new(crate::anim::SCRATCH.wrapping_add(0x10000)));
pub struct Frame(pub u32, u32);
impl Frame { pub fn new(size: u32) -> Frame { let b = SP.with(|s| { let v = s.get().wrapping_sub(size); s.set(v); v }); Frame(b, size) } }
impl Drop for Frame { fn drop(&mut self) { SP.with(|s| s.set(s.get().wrapping_add(self.1))); } }
/// Call stack of generated functions (diagnostics: names the innermost running function for MEMWATCH, WRITELOG and
/// the reader check; hand-written prelude).
thread_local! { pub static CALLS: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) }; }
pub struct Enter;
/// Harness aid: when Some, the number of entries of each generated function.
thread_local! { pub static ENTRIES: std::cell::RefCell<Option<std::collections::HashMap<u32, u32>>> = const { std::cell::RefCell::new(None) }; }
/// the innermost running generated function of the game thread, for a watchdog thread (BBLIT probe.c WATCH; 0 = none)
pub static NOW_FN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// BBLIT probe.c frametick marks: the logic tick 0x4065e0's entry / exit (ns on a process clock), 0 = not yet
pub static FT0: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static FT1: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// the pacer 0x406ee0's last exit (BBLIT bb_pacer_exit_ts) and the host's check run at its entry (probe.c on_pacer)
pub static PACER_EXIT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static PACER_HOOK: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();
/// set at the pacer's entry, taken by its first clock read (the host's pre-hook point: BBLIT pacer.c on_pacer)
pub static PACER_FRESH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// nanoseconds since the first call (the marks' clock)
pub fn mark_ns() -> u64 { static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new(); T0.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64 }
impl Enter { #[inline] pub fn new(f: u32) -> Enter {
    CALLS.with(|c| c.borrow_mut().push(f)); ENTRIES.with(|e| if let Some(m) = e.borrow_mut().as_mut() { *m.entry(f).or_insert(0) += 1; });
    NOW_FN.store(f, std::sync::atomic::Ordering::Relaxed);
    // BBLIT's marks: the logic tick as the main loop 0x405950 calls it (not its nested calls during a load); the pacer's
    // entry runs the STALL check (PACER_HOOK)
    if f == 0x4065e0 && CALLS.with(|c| { let c = c.borrow(); c.len() >= 2 && c[c.len() - 2] == 0x405950 }) { FT0.store(mark_ns(), std::sync::atomic::Ordering::Relaxed); }
    if f == 0x406ee0 { PACER_FRESH.store(true, std::sync::atomic::Ordering::Relaxed); if let Some(h) = PACER_HOOK.get() { h(); } }
    Enter } }
impl Drop for Enter { #[inline] fn drop(&mut self) { CALLS.with(|c| { let mut c = c.borrow_mut(); let f = c.pop();
    if f == Some(0x4065e0) && c.last() == Some(&0x405950) { FT1.store(mark_ns(), std::sync::atomic::Ordering::Relaxed); }
    if f == Some(0x406ee0) { PACER_EXIT.store(mark_ns(), std::sync::atomic::Ordering::Relaxed); }
    NOW_FN.store(c.last().copied().unwrap_or(0), std::sync::atomic::Ordering::Relaxed); }); } }
/// (innermost running generated function, its C line if that function is built with --trace 1, else 0).
pub fn where_now() -> (u32, u32) {
    let f = CALLS.with(|c| c.borrow().last().copied().unwrap_or(0));
    let l = TRACE.lock().ok().and_then(|t| t.last().copied()).filter(|e| e.0 == f).map(|e| e.1).unwrap_or(0);
    (f, l)
}
/// Path trace of generated code built with `--trace 1` (debugging only): (function address, C input line).
pub static TRACE: std::sync::Mutex<Vec<(u32, u32)>> = std::sync::Mutex::new(Vec::new());
/// A new frame: zeroed (the port's defined value for locals the C code reads before writing); with stale tracking on,
/// its bytes count as uninitialised until written (crate::mem::UNINIT; see Mem's stale-copy rule).
pub fn frame_enter(mem: &mut Mem, base: u32, size: u32) {
    for i in 0..size { mem.set_u8(base + i, 0); }
    crate::mem::UNINIT.with(|u| if let Some(set) = u.borrow_mut().as_mut() { for i in 0..size { set.insert(base + i); } });
}
/// Coverage: every (function, C line) executed so far (functions generated with `--trace 1`).
pub static COVER: std::sync::Mutex<Option<std::collections::HashSet<(u32, u32)>>> = std::sync::Mutex::new(None);
#[inline] pub fn tr(f: u32, l: u32) {
    if let Ok(mut t) = TRACE.lock() { if t.len() > 1 << 22 { let k = t.len() - 1024; t.drain(..k); } t.push((f, l)); }
    if let Ok(mut c) = COVER.lock() { c.get_or_insert_with(Default::default).insert((f, l)); }
}
/// Writes the coverage set to `path` (one "function line" per row, hex function, decimal line).
pub fn cover_dump(path: &str) {
    let c = COVER.lock().unwrap();
    let mut v: Vec<_> = c.as_ref().map(|s| s.iter().copied().collect()).unwrap_or_default(); v.sort();
    let txt: String = v.iter().map(|(f, l)| format!("{f:08x} {l}\n")).collect();
    std::fs::write(path, txt).expect("cover dump");
}
/// float -> integer as the exe does it (__ftol: fistp qword with truncation, the low 32 bits); NaN or outside the
/// 64-bit range gives the integer indefinite 0x8000000000000000, whose low 32 bits are 0.
/// x87 compare (fcom, fnstsw, test ah + jcc): op 0 <, 1 >, 2 <=, 3 >=, 4 ==, 5 !=; on an unordered (NaN) operand the
/// result the original's flag test gives (`nan`, from the decompile with the NaN terms kept)
#[inline] pub fn c_fcmp(a: f64, b: f64, op: u8, nan: bool) -> bool { if a.is_nan() || b.is_nan() { nan } else { match op { 0 => a < b, 1 => a > b, 2 => a <= b, 3 => a >= b, 4 => a == b, _ => a != b } } }
#[inline] pub fn c_f2i(x: f64) -> i32 { if x.is_nan() || x >= 9.223372036854775807e18 || x < -9.223372036854775808e18 { 0 } else { (x.trunc() as i64) as i32 } }
/// x87 frndint with the default control word (round to nearest, ties to even).
#[inline] pub fn c_round(x: f64) -> f64 { x.round_ties_even() }
/// fistp dword / word of a rounded value: NaN or outside the target range gives the integer indefinite (0x80000000 / 0x8000).
#[inline] pub fn c_fist32(x: f64) -> i32 { let r = x.round_ties_even(); if r.is_nan() || r >= 2147483648.0 || r < -2147483648.0 { i32::MIN } else { r as i32 } }
#[inline] pub fn c_fist16(x: f64) -> i16 { let r = x.round_ties_even(); if r.is_nan() || r >= 32768.0 || r < -32768.0 { i16::MIN } else { r as i16 } }
#[inline] pub fn c_div_i64(a: i64, b: i64) -> i64 { if b == 0 { 0 } else { a.wrapping_div(b) } }
#[inline] pub fn c_rem_i64(a: i64, b: i64) -> i64 { if b == 0 { 0 } else { a.wrapping_rem(b) } }
'''

def ghidra_name(n, kind):
    """the decompile's label of a bare address in the call maps and --global options (they hold addresses only): an
    8-digit address A (optionally thunk_A) -> kind + A (thunk_ + kind + A); 0xA / _0xA / 0xA_n -> kind + A, '_' + kind +
    A, kind + A + '_n' (Ghidra's naming); anything else (C library and API names) unchanged"""
    m = re.fullmatch(r'(_?)(thunk_)?(?:0x)?([0-9a-f]{8})(_\d+)?', n)
    if not m: return n
    return m.group(1) + (m.group(2) or '') + kind + m.group(3) + (m.group(4) or '')


def main():
    a = sys.argv[1:]
    if not a or a[0] == '--prelude': print(PRELUDE); return
    opts = {'globals': {}, 'calls': {}, 'scratch': 'SCRATCH', 'src': genio.path_label(a[0])}   # the file name on every OS (Windows paths use \)
    i = 1
    while i < len(a):
        o = a[i]; v = a[i + 1] if i + 1 < len(a) else None
        if o == '--name': opts['name'] = v
        elif o == '--global': n, t = v.split('=', 1); opts['globals'][ghidra_name(n, 'DAT_')] = parse_ctype(t)
        elif o == '--f32vars': opts['f32vars'] = set(v.split(','))
        elif o == '--site-report': opts['site_report'] = v   # TSV (appended): every boundary rule 3b took as a bit copy
        elif o == '--sf-piece': opts['sf_piece'] = v == '1'   # a sub-piece read takes its sign from the piece facts (site facts v5 family piece)
        elif o == '--sf-raw-pack': opts['sf_raw_pack'] = v == '1'   # a bit-copied float into a non-float 4-byte local stays its bits (SITE-FACTS.md, raw pack)
        elif o == '--sf-conv-wins': opts['sf_conv_wins'] = v == '1'   # a proven conversion beats the bit-copy guesses (SITE-FACTS.md)
        elif o == '--sf-hand-lines': opts['sf_hand_lines'] = v   # N,...: statements whose casts a patch made explicit (SITE-FACTS.md)
        elif o == '--site-facts': opts['site_facts'] = v   # per-site facts the decompile text loses (SITE-FACTS.md v2)
        elif o == '--div-asm': opts['div_asm'] = v == '1'   # the sign of a 32-bit division from the asm's idiv / div (div_sign); needs --asm-types
        elif o == '--shift-report': opts['shift_report'] = v   # TSV of every `>>` site: line rank chosen (sar|shr); output unchanged
        elif o == '--narrow-report': opts['narrow_report'] = v   # TSV of every narrowing-cast site: ordinal line rank fired
        elif o == '--narrow-casts':   # see the cast branch; the allowed ordinals come from the site check (narrowcheck.py)
            if v == 'all' and '--narrow-casts-all-unchecked' not in a:
                # (2026-12-06) 'all' also rounds casts that never round in the original: reGranwich's site check found
                # 15 `(float)<double constant>` compares (FCOMP qword) among 54 sites. Only the allow-list mode is supported
                raise SystemExit('--narrow-casts all is unchecked (it rounds compares that never round): give the site check\'s '
                                 'ordinals, or add --narrow-casts-all-unchecked 1 for an experiment')
            opts['narrow'] = 'all' if v == 'all' else {int(x) for x in v.split(',') if x}
        elif o == '--narrow-casts-all-unchecked': pass   # the experiment override, read above
        elif o == '--glslots': opts['glslots'] = v
        elif o == '--glprotos': opts['glprotos'] = v
        elif o == '--localtypes':   # name=type,... : declared types of locals overridden per function (0x40d910: undefined8 = double)
            opts['localtypes'] = dict(x.split('=', 1) for x in v.split(','))
        elif o == '--calls': opts['calls'].update({ghidra_name(k, 'FUN_'): e for k, e in ast.literal_eval(open(v).read()).items()})
        elif o == '--scratch': opts['scratch'] = v
        elif o == '--signature': opts['signature'] = v.split(',')
        elif o == '--asm-types': opts['asm'] = v
        elif o == '--nan': opts['nan'] = v           # the decompile with the NaN terms kept (NanDecomp.java / RenderDecomp.java)
        elif o == '--nan-explicit': opts['nan_explicit'] = v == '1'   # the input is a decompile with the NaN terms kept: compares are the P-code's, NAN(x) translates (needs the site-facts family nanterms)
        elif o == '--nanbase': opts['nanbase'] = v   # the unpatched decompile the input was made from (reference patches)
        elif o == '--nanclass': opts['nanclass'] = v   # N=C,...: class of operator N that the decompile does not give (patch-added)
        elif o == '--exref': opts['exref'] = read_exref(v)   # import name -> host entry token, for <name>_exref identifiers
        elif o == '--ghidra-types': opts['gtypes'] = v   # decomp/globaltypes.tsv (GlobalTypes.java): the decompiler's type per global per function
        elif o == '--trace': opts['trace'] = v == '1'
        elif o == '--width-base': opts['width_base'] = v   # the dec2 text a line-preserving refpatched input was made from (narrow carry, 0043a880 only)
        elif o == '--width-base-row': opts['width_base_row'] = v   # its refpatches/MANIFEST.tsv row, recorded in the output
        elif o == '--width-facts': opts['width_facts'] = v   # site facts v6 file: per-site access widths of mixed-width globals (needs --asm-types); default off
        elif o == '--x87-ext':   # 1: float10 values as a2m_x87::X80 (see the --x87-ext block above Gen); default off
            if v == '1': opts['x87ext'] = True; BASE['float10'] = F80
        elif o == '--x87-casts': opts['x87c'] = {int(x) for x in v.split(',') if x}   # allowed (double)-of-float10 ordinals
        elif o == '--x87-cast-report': opts['x87c_report'] = v   # TSV of every (double)-of-float10 site (as --narrow-report)
        elif o == '--goto-states': opts['goto_states'] = v == '1'   # coverage of the dispatch states (diagnostic)
        elif o == '--placeholder-report': opts['placeholder_report'] = v
        elif o == '--placeholder-allow':
            al = set()
            for ln in open(v):
                if ln.startswith('#') or not ln.strip(): continue
                r = ln.rstrip('\n').split('\t')
                if len(r) < 4 or not all(x.strip() for x in r[:4]): raise SystemExit('--placeholder-allow: row needs function, variable, verdict, reason: %r' % ln)
                al.add((r[0].lower().replace('0x', '').rjust(8, '0'), r[1]))
            opts['placeholder_allow'] = al
        elif o == '--f2l-report': opts['f2l_report'] = v
        elif o == '--f2l64': opts['f2l64'] = v == '1'   # float -> 64-bit integer casts keep 64 bits (default; 0 = the old truncating form, see conv)
        elif o == '--exit-hook': opts['exit_hook'] = v == '1'   # the game's exit hook on every exit path (opt-in per function)
        elif o == '--goto-fallback': opts['goto_fallback'] = v == '1'   # resolve the gotos the exact passes leave (off: reject)
        elif o == '--fpu24': opts['fpu24'] = v == '1'   # x87 arithmetic rounded to 24-bit precision (see the float 'bin' case)
        elif o == '--ftree': opts['ftree'] = v   # <entry>.ftree of FloatOpTree.java, made from exactly this input text
        elif o == '--gen':   # comma-separated addresses of functions that are generated too: call entries from their signatures
            for addr in v.split(','):
                opts['calls']['FUN_' + addr] = gen_call_entry(addr, opts.get('decdir', DEC2))
        else: raise SystemExit('unknown option ' + o)
        i += 2
    if opts.get('glslots'):
        # GL function names as types (a2m 2026-12-05, reGranwich gl_load 0x410430): Ghidra applies the GL prototypes as
        # function types, so the decompile casts `(glAlphaFunc *)GetProcAddress(..)`; a pointer to one is a plain pointer
        for l in open(opts['glslots']).read().split('\n')[1:]:
            f = l.split('\t')
            if len(f) > 1 and f[1] and f[1] not in BASE:
                BASE[f[1]] = VOID; TYPEWORDS.add(f[1])
    if opts.get('glslots') and opts.get('glprotos'):   # slot address -> parameter types of its GL prototype
        pr = {}
        for l in open(opts['glprotos']):
            w = l.split()
            if w and not w[0].startswith('#'): pr[w[0]] = w[2:]
        opts['glproto'] = {}
        for l in open(opts['glslots']).read().split('\n')[1:]:
            if l and l.split('\t')[1] in pr: opts['glproto'][int(l.split('\t')[0], 16)] = pr[l.split('\t')[1]]
    if opts.get('asm'):
        fa = int(re.search(r'([0-9a-f]{8})\.c$', a[0]).group(1), 16)
        fa = {0x405951: 0x405950, 0x4491c1: 0x4491c0}.get(fa, fa)   # pseudo-address of WinMain's boot part (make_00405951.py): WinMain's code
        opts['explicit'] = set(opts['globals'])   # types given with --global, before the asm types are merged
        t, notes = asm_global_types(opts['asm'], fa, opts.get('decdir', DEC2))
        for n, ty in t.items(): opts['globals'].setdefault(n, ty)
        # mixed-width globals (class fix 2026-11-18, 0x44c270 / 0x4b3462): the widths the C text gives by explicit casts
        # (`*(undefinedN *)(&DAT_x ...)`) account for those accesses; if exactly one asm width is left, it is the width
        # of the uncast uses (`DAT_x`, `(&DAT_x)[i]`), which therefore get that unsigned type instead of the default
        csrc = open(a[0]).read()
        for ma, msz in re.findall(r'0x([0-9a-f]+) accessed with sizes \[([0-9, ]+)\]', '; '.join(notes)):
            name = 'DAT_%08x' % int(ma, 16)
            if name in opts['explicit']: continue
            sizes = {int(x) for x in msz.split(',')}
            castw = {int(w) for w in re.findall(r'\*\(\w*?(\d)\s*\*\)\s*\(?&_?%s\b' % name, csrc)}
            castw |= {4 for _ in re.findall(r'\*\((?:int|uint)\s*\*\)\s*\(?&_?%s\b' % name, csrc)}
            castw |= {2 for _ in re.findall(r'\*\((?:short|ushort)\s*\*\)\s*\(?&_?%s\b' % name, csrc)}
            castw |= {1 for _ in re.findall(r'\*\((?:char|byte)\s*\*\)\s*\(?&_?%s\b' % name, csrc)}
            left = sizes - castw
            if castw and len(left) == 1 and re.search(r'(?<![\w*)])\(?&?_?%s\b(?!\s*\+)' % name, csrc):
                w = left.pop(); ty = {1: U8, 2: U16, 4: U32}.get(w)
                if ty: opts['globals'][name] = ty; opts['globals']['_' + name] = ty; notes.append('%s: uncast uses %d-byte (casts cover %s)' % (name, w, sorted(castw)))
        if opts.get('div_asm'): opts['div_kinds'] = asm_div_kinds(fn_disasm(opts['asm'], fa, opts.get('decdir', DEC2)))
        opts['fconsts'] = asm_float_consts(opts['asm'], fa, opts.get('decdir', DEC2)); opts['fimm32'] = asm_imm32(opts['asm'], fa, opts.get('decdir', DEC2))
        opts['fi_disps'], opts['fst_disps'] = asm_fi_disps(opts['asm'], fa, opts.get('decdir', DEC2))
        opts['fild_qword'] = _FILD_QWORD
        opts['param_signs'] = asm_param_signs(opts['asm'], fa, opts.get('decdir', DEC2))
        opts['sign_unknown'] = {('DAT_%08x' % int(m, 16)) for m in re.findall(r'0x([0-9a-f]+) \d-byte, sign not seen', '; '.join(notes))}
        if opts.get('gtypes'):
            # signedness from the decompiler's own type of each global in this function (class fix 2026-11-23, 0x40fc00:
            # the shift of 0x4efb50 by 0x10 is a uint shift; the default int made it arithmetic): an integer type whose width
            # agrees with what is known replaces the inferred / default type; --global stays first
            opts['gsize'] = {}; opts['gtyped'] = set()
            for row in open(opts['gtypes']):
                f = row.rstrip('\n').split('\t')
                if len(f) < 5 or f[0] != '%08x' % fa: continue
                opts['gtyped'].add(f[1]); opts['gtyped'].add('_' + f[1])
                # the decompiler's element size of each global (2026-11-24): `&DAT_x + n` scales n by it in C
                msz = re.fullmatch(r'undefined([248])|(int|uint|float|dword)|(short|ushort|word)|(double|longlong|ulonglong|undefined8)', f[3])
                if msz: opts['gsize'][f[1]] = int(msz.group(1)) if msz.group(1) else 4 if msz.group(2) else 2 if msz.group(3) else 8
                isptr = f[3].endswith('*')
                # class fix (2026-11-24, 0x40fa90: the camera matrix 0x6ac220.. was read as int and converted): a float /
                # double global the asm and --global leave untyped takes the decompiler's float type
                if f[3] in ('float', 'double') and f[1] not in opts['explicit'] and f[1] not in opts['globals']:
                    ft = T('float', 4 if f[3] == 'float' else 8)
                    opts['globals'][f[1]] = ft; opts['globals'].setdefault('_' + f[1], ft); notes.append('%s: decompiler type %s' % (f[1], f[3]))
                    continue
                # class fix (2026-11-24, 0x41edb0, the voice volume bytes at 0x4b326d indexed by slot * 0x14): a global the asm
                # does not name directly (reached through a base register) and the decompiler types undefined / undefined1 /
                # undefined2 is that many bytes wide; the I32 default scaled its index by 4 (every effect at minimum volume)
                # (only for globals the C text uses solely in that index form: a scalar `DAT_x = CONCAT31(..)` is wider)
                if f[3] in ('undefined', 'undefined1', 'undefined2') and f[1] not in opts['explicit'] and f[1] not in opts['globals'] \
                   and re.search(r'\(&%s\)\[' % re.escape(f[1]), csrc) and not re.search(r'(?<![&\w])%s\b(?!\)\[)' % re.escape(f[1]), csrc):
                    ut = U16 if f[3] == 'undefined2' else U8
                    opts['globals'][f[1]] = ut; notes.append('%s: decompiler type %s (index form)' % (f[1], f[3]))   # not _DAT_x: Ghidra's other-width name
                    continue
                if f[3] not in ('int', 'uint', 'short', 'ushort', 'char', 'byte') and not isptr: continue
                name = f[1]
                if name in opts['explicit']: continue
                try: ct = parse_ctype(f[3])
                except SyntaxError: continue
                cur = opts['globals'].get(name)
                # pointer types (2026-11-23, module 4: 0x623688 float *) only where nothing better is known: a 4-byte global
                if (isptr and (cur is None or (cur.kind == 'int' and cur.size == 4))) or \
                   (not isptr and (cur is None or (cur.kind == 'int' and cur.size == ct.size))):
                    if cur is None or cur.signed != ct.signed: notes.append('%s: decompiler type %s' % (name, f[3]))
                    opts['globals'][name] = ct; opts['globals'].setdefault('_' + name, ct)
                    opts['sign_unknown'].discard(name)
        if notes: print('// c2rs asm-types notes: ' + '; '.join(notes))
    opts['fid'] = re.search(r'([0-9a-f]{8})\.c$', a[0]).group(1) if re.search(r'([0-9a-f]{8})\.c$', a[0]) else '0'
    mnotes = []
    raw = open(a[0]).read(); opts['raw_text'] = raw
    load_site_facts(opts, a[0])
    if opts.get('width_facts'): load_width_facts(opts, a[0])
    raw = nan_value_bits(raw, opts)   # (v5) NAN value tokens -> NAN_BITS_<bits>, before anything re-arranges the text
    csrc = merge_split_locals(raw, mnotes)   # first: locals a callee fills through an array are not stale
    if opts.get('asm') and opts.get('fid', '0') != '0':   # stack-local CONCAT11 widenings take the original's sign (2026-12-05)
        names = frozenset(int(x, 16) for x in re.findall(r'\b(?:local|[a-z]{1,3}Stack)_([0-9a-f]+)\b', csrc))
        csrc = signed_concats(csrc, asm_local_signs(opts['asm'], int(opts['fid'], 16), opts.get('decdir', DEC2), names), mnotes)
    st = stale_stores(csrc)
    opts['stale_lines'] = {ln for ln, _, _ in st}
    for ln, lo, hi in st: print('// c2rs stale store: line %d bytes %d..%d' % (ln, lo, hi))
    if mnotes: print('// c2rs locals notes: ' + '; '.join(mnotes))
    if opts.get('sf') is not None and csrc.count('\n') != raw.count('\n'):
        raise SiteReject('format', 'a text rewrite before parsing changed the line count: rows keyed by line cannot be matched')
    if opts.get('width_facts'):
        if not opts.get('asm'): raise SyntaxError('--width-facts needs --asm-types')
        width_audit(opts, csrc)
    if opts.get('sf') is not None and opts['sf']['cast_hand']:
        # hand rows settle a statement that mixes conversions and bit copies by the text order of its sites: a dry run
        # (every site of such a key taken as a conversion) finds which casts are sites
        o2 = copy.deepcopy(opts); o2['sf']['dry'] = True
        try: translate(csrc, o2)
        except SyntaxError: pass
        opts['sf']['cast_cids'] = o2['sf']['cast_seen']
    out = translate(csrc, opts)
    if opts.get('piece_notes'):   # --sf-piece reads refused (family piece, piece-mixed): kept as without the option
        print('// c2rs piece refused: ' + '; '.join(dict.fromkeys(opts['piece_notes'])))
    if opts.get('raw_pack_notes'):   # --sf-raw-pack sites refused (SITE-FACTS.md, raw pack): kept as without the option
        print('// c2rs raw-pack refused: ' + '; '.join(dict.fromkeys(opts['raw_pack_notes'])))
    if opts.get('width_carry_lines'):
        # the differing lines' emitted text is byte-identical with and without the width sites (traced runs: the statement
        # segment holding the line; key 0 = the text before the first statement, the declarations)
        def segs(o):
            o = copy.deepcopy(o); o['trace'] = True; d, key = {0: []}, 0
            for l in translate(csrc, o).split('\n'):
                m = re.search(r'crate::gen::tr\(0x%s, (\d+)\);' % re.escape(o['fid']), l)
                if m: key = int(m.group(1)); d.setdefault(key, []); continue
                d[key].append(l)
            return d
        on = segs(opts); off = segs(dict(opts, width_site={}))
        for ln in opts['width_carry_lines']:
            k = max(x for x in on if x <= ln)
            if on.get(k) != off.get(k): raise SiteReject('carry', 'the differing line %d: its emitted text (statement at line %d) differs from the flag-off text' % (ln, k))
        print('// c2rs width carry: %d differing lines emitted as flag-off (byte-identical): %s' % (len(opts['width_carry_lines']), ','.join(map(str, opts['width_carry_lines']))))
    check_site_facts(opts)
    if opts.get('site_report') and opts.get('sf') is not None:
        with open(opts['site_report'], 'a', newline='\n', encoding='utf-8') as rf:
            for row in sorted(set(opts['sf']['copied']), key=lambda r: (r[1], r[2])):
                rf.write('%s\t%s\n' % (opts.get('fid', '0'), '\t'.join(str(x) for x in row)))
    print(out)
    # (a2m 2026-12-07) float -> 64-bit integer casts translated the old, truncating way (--f2l64 0): never unseen.
    # One line on stderr, and a row `function<TAB>sites` appended to --f2l-report <file> if given. stdout is unchanged.
    if opts.get('div_notes'):
        sys.stderr.write('c2rs: %s: --div-asm: %s (the only integer division in its asm)\n' % (opts.get('fid', '0'), ', '.join(opts['div_notes'])))
    if opts.get('f2l_old'):
        sys.stderr.write('c2rs: %s: %d float-to-64-bit-integer cast(s) translated at 32 bits (--f2l64 0: high half wrong from 2^31 up)\n' % (opts.get('fid', '0'), opts['f2l_old']))
        if opts.get('f2l_report'):
            with open(opts['f2l_report'], 'a', newline='\n', encoding='utf-8') as rf: rf.write('%s\t%d\n' % (opts.get('fid', '0'), opts['f2l_old']))
    if opts.get('shift_report'):
        # one row per translated `>>` / `>>=` of the input: its line, its rank among the `>>` / `>>=` tokens of that line
        # (the parser's ShiftOp.rank, as ShiftSites.java counts) and what c2rs made of it: sar (the promoted left operand is
        # a signed integer), shr, zx or nn; for shiftsweep.py
        out = ['%d\t%d\t%s' % (ln, rk, how) for (ln, rk), how in sorted(opts.get('shift_rows', {}).items())]
        open(opts['shift_report'], 'w', newline='\n', encoding='utf-8').write('line\trank\tchosen\n' + ''.join(l + '\n' for l in out))
    for seq, rep in (('narrow', opts.get('narrow_report')), ('x87c', opts.get('x87c_report'))):
        if not rep: continue
        # one row per explicit narrowing cast (float of a double / float10), for the site check (narrowcheck.py): the
        # ordinal --narrow-casts takes, the line in the input text and the site's rank among such casts on that line
        # (x87c: the (double) casts of a float10, --x87-casts); with --x87-ext a 5th column f80 marks float10 operands
        rows = sorted(opts.get(seq + '_rows', []), key=lambda r: (r[1], r[2]))
        rank, out = {}, []
        f80 = opts.get(seq + '_f80', set()) if opts.get('x87ext') else None
        for k, ln, ti, fired in rows:
            rank[ln] = rank.get(ln, -1) + 1
            out.append('%d\t%d\t%d\t%d' % (k, ln, rank[ln], fired) + ('' if f80 is None else '\t%d' % (k in f80)))
        open(rep, 'w', newline='\n', encoding='utf-8').write('ordinal\tline\trank\tfired' + ('' if f80 is None else '\tf80') + '\n' + ''.join(l + '\n' for l in sorted(out, key=lambda l: int(l.split()[0]))))

if __name__ == '__main__':
    # deep expressions (a2m 2026-12-05, reGranwich 0x410430: a `||` chain nested ~360 deep) exceed Python's default
    # recursion limit in the recursive parser and emitter: run on a thread with a large stack and a raised limit
    import threading
    sys.setrecursionlimit(100000)
    threading.stack_size((255 if sys.platform == 'win32' else 512) * 1024 * 1024)   # Windows' Python takes less than 256 MiB
    _err = []
    def _run():
        try: main()
        except SystemExit as e: _err.append(e)
        except BaseException as e: _err.append(e)
    _t = threading.Thread(target=_run); _t.start(); _t.join()
    if _err:
        e = _err[0]
        if isinstance(e, SystemExit): raise e
        import traceback; traceback.print_exception(type(e), e, e.__traceback__); sys.exit(1)
