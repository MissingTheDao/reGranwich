#!/usr/bin/env python3
"""gen_host.py: emits a port's host boundary from its tables (the tables are the single source).
Inputs (--tables DIR): host_boundary.tsv (class A functions), host_imports.tsv (imports of class-B functions),
crt_map.tsv (C-library functions; 'crt' rows with a shared crt.py entry map by name, all others become host methods),
host_vtable.tsv (COM slots). Decompile signatures for crt_map rows come from the decompile (--dec, LOCAL; only the
parameter count and void-ness). C-library prototypes are the MSVC 6 runtime's (PROTO).
Outputs:
  <--sim-out>/host.rs        trait Host: one method per entry, the contract as doc comment, no default bodies
  <--sim-out>/stub_host.rs   StubHost: every method panics "host not implemented: <addr/import> <method>"
  <--sim-out>/log_host.rs    LogHost: records every call (fndiff)
  <--calls-out>              c2rs call table: '<addr>' / '<Import>' -> out.<method>(mem, ...)
Port options: --port NAME (doc text), --inline FILE (a Python dict of C-library helpers that take a game address:
name -> (template, ptypes, ret)), --origin TEXT (the generator/tables label in the generated headers).
Game-agnostic."""
import argparse, ast, os, re

RUST = {'uint': 'u32', 'int': 'i32', 'longlong': 'i64', 'double': 'f64'}
CRT_PY = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'translate', 'c2rs_calls', 'crt.py')
# C prototypes of the MSVC library functions (Ghidra types several of them void or with too few parameters); varargs
# functions take their fixed parameters plus up to 6 words (c2rs passes what the call site has).
PROTO = {'malloc': (['uint'], 'uint'), 'free': (['uint'], None), 'sprintf': (['uint', 'uint', '...'], 'int'), 'atoi': (['uint'], 'int'),
         'memcpy': (['uint'] * 3, 'uint'), '_strlwr': (['uint'], 'uint'), '_strupr': (['uint'], 'uint'),
         'sscanf': (['uint', 'uint', '...'], 'int'), '_putenv': (['uint'], 'int'), '_tzset': ([], None), '_strtime': (['uint'], 'uint'),
         '_strdate': (['uint'], 'uint'), 'fopen': (['uint', 'uint'], 'uint'), 'fclose': (['uint'], 'int'),
         'fread': (['uint'] * 4, 'uint'), 'fwrite': (['uint'] * 4, 'uint'), 'rewind': (['uint'], None),
         'fgets': (['uint', 'int', 'uint'], 'uint'), '_fileno': (['uint'], 'int'), '_lseek': (['uint', 'int', 'uint'], 'int'),
         '_close': (['uint'], 'int'), '_filelength': (['uint'], 'int'), 'rename': (['uint', 'uint'], 'int'), '_open': (['uint', 'uint', '...'], 'int'), '_read': (['uint', 'uint', 'uint'], 'int')}


TABLES = '.'


def rows(name):
    out = []
    for line in open(os.path.join(TABLES, name)):
        if line.startswith('#') or not line.strip():
            continue
        out.append(line.rstrip('\n').split('\t'))
    return out


def plist(s):
    return [] if s in ('-', '') else s.split(',')


def dec_sig(dec, addr):
    """(param count, returns a value) from the decompile's signature line"""
    src = open(os.path.join(dec, addr + '.c'), errors='replace').read()
    m = re.search(r'^([^\n/][^\n(]*?)\bFUN_' + addr + r'\(([^)]*)\)', src, re.M)
    if not m:
        # a library function the decompile names itself (FID_conflict___getenv_lk, _strncpy, ...): its definition line
        m = re.search(r'^([^\n/ ][^\n(]*?)\b(?:__cdecl |__stdcall )?[A-Za-z_]\w*\(([^)]*)\)\s*$', src, re.M)
    if not m:
        raise SystemExit('no signature for ' + addr)
    ret = m.group(1).strip()
    params = [p for p in m.group(2).split(',') if p.strip() and p.strip() != 'void']
    return len(params), not ret.startswith('void') or '*' in ret


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--dec', required=True)
    ap.add_argument('--tables', required=True)
    ap.add_argument('--sim-out', required=True)
    ap.add_argument('--calls-out', required=True)
    ap.add_argument('--port', required=True)
    ap.add_argument('--inline')
    ap.add_argument('--origin', default='a2m tools/gen/gen_host.py')
    ap.add_argument('--vtable-label', default='host_vtable.tsv')
    # fndiff snapshot mode (a2m 2026-12-17, opt-in; without them every output is unchanged):
    # --replay-path P: LogHost's methods answer from P::replayed (a2m_gen_runtime::hostreplay) while a replay is set
    # --names-out FILE: the host methods for fndiff.py --host-names (key = hex address or import name, method, words
    #   (-1 = variadic), convention c = caller pops / s = callee pops)
    ap.add_argument('--replay-path'); ap.add_argument('--names-out')
    a = ap.parse_args()
    global TABLES
    TABLES = a.tables
    INLINE = ast.literal_eval(open(a.inline).read()) if a.inline else {}
    crt_names = ast.literal_eval(open(CRT_PY).read())
    entries = []   # (key, method, params, ret, contract, origin)
    for r in rows('host_boundary.tsv'):
        addr, cls, module, det, method, params, ret, contract, evidence, status = r
        if cls != 'A':
            continue
        entries.append((addr, method, plist(params), None if ret == '-' else ret,
                        '%s (%s, %s, deterministic %s, %s)' % (contract, module, evidence, det, status), '0x' + addr))
    for r in rows('host_imports.tsv'):
        imp, method, params, ret, det, contract = r
        entries.append((imp, method, plist(params), None if ret == '-' else ret,
                        '%s (import %s, deterministic %s)' % (contract, imp, det), imp))
    crt_alias = {}   # crt rows that map to a shared crt.py entry by name
    inline = {}      # crt rows with a game-specific template (INLINE)
    for r in rows('crt_map.tsv'):
        addr, name, use, evidence, confirmed = r
        if use == 'crt' and name in crt_names:
            crt_alias[addr] = name
            continue
        if use == 'crt' and name in INLINE:
            inline[addr] = INLINE[name]
            continue
        if name in PROTO:
            ptys, rty = PROTO[name]
        else:
            n, has_ret = dec_sig(a.dec, addr)
            ptys, rty = ['uint'] * n, 'uint' if has_ret else None
        method = 'crt_' + (name if name != 'identify' else 'f_' + addr).lstrip('_')
        entries.append((addr, method, ptys, rty,
                        'C library %s (%s; %s; confirmed: %s): behaviour of the MSVC 6 debug runtime' % (name, use, evidence, confirmed),
                        '0x' + addr))
    # (2026-12-10, a port with two images: the exe and a plugin DLL, each with its own static C runtime) Two rows may
    # name the same method when their parameter types are equal and the second returns the same type or nothing
    # (signatures without a prototype row come from each image's decompile, which may show a result one of them never
    # uses): the second is an alias, i.e. one host method behind both addresses (one heap behind both runtimes'
    # malloc). It gets its call-table row, with the first row's types, and nothing else. Any other second row is
    # still an error. Tables without such rows generate the same files.
    seen = {}; defs = []
    for i, e in enumerate(entries):
        if e[1] in seen:
            if e[2] != seen[e[1]][0] or e[3] not in (seen[e[1]][1], None):
                raise SystemExit('duplicate method %s with other types: %r %r, first row %r %r' % (e[1], e[2], e[3], seen[e[1]][0], seen[e[1]][1]))
            entries[i] = (e[0], e[1], seen[e[1]][0], seen[e[1]][1], e[4], e[5])
            continue
        seen[e[1]] = (e[2], e[3]); defs.append(e)

    def rparams(e, prefix='a'):
        return ''.join((', va: &[u32]' if t == '...' else ', %s%d: %s' % (prefix, i, RUST[t])) for i, t in enumerate(e[2]))

    def sig(e):
        ps = rparams(e)
        return 'fn %s(&mut self, mem: &mut Mem%s)%s' % (e[1], ps, ' -> ' + RUST[e[3]] if e[3] else '')

    hdr = '//! GENERATED by %s. Do not edit.\n' % a.origin
    t = [hdr, 'use crate::mem::Mem;', '',
         '/// %s\'s platform boundary: every call generated code makes out of the game. No default bodies: the real',
         '/// host and the gate host must implement every method.',
         'pub trait Host {']
    t[3] = t[3] % a.port
    for e in defs:
        t.append('    /// %s: %s' % (e[5], e[4]))
        t.append('    %s;' % sig(e))
    t.append('}')
    t.append('')
    t.append('/// Class V: the COM methods generated code calls through out.com_call (%s):' % a.vtable_label)
    t.append('/// (interface, vtable byte offset, method, deterministic). The host dispatches com_call on (its token\'s interface, slot).')
    t.append('pub const COM_SLOTS: &[(&str, u32, &str, bool)] = &[')
    for r in rows('host_vtable.tsv'):
        t.append('    ("%s", %s, "%s", %s),   // %s' % (r[0], r[1], r[2], 'true' if r[5] == 'y' else 'false', r[6]))
    t.append('];')
    open(os.path.join(a.sim_out, 'host.rs'), 'w', newline='\n', encoding='utf-8').write('\n'.join(t) + '\n')
    s = [hdr, 'use crate::{host::Host, mem::Mem};', '',
         '/// Every method traps with "host not implemented" (distinct from the non-GL back-end trap) until a real host exists.',
         'pub struct StubHost;', 'impl Host for StubHost {']
    for e in defs:
        args = rparams(e, '_a').replace(', va:', ', _va:')
        s.append('    fn %s(&mut self, _mem: &mut Mem%s)%s { panic!("host not implemented: %s %s") }'
                 % (e[1], args, ' -> ' + RUST[e[3]] if e[3] else '', e[5], e[1]))
    s.append('}')
    open(os.path.join(a.sim_out, 'stub_host.rs'), 'w', newline='\n', encoding='utf-8').write('\n'.join(s) + '\n')
    lg = [hdr, 'use crate::{host::Host, mem::Mem};', '',
          '/// Test host (fndiff): records every call as "method(args hex)" and returns 0. The x86 side logs the same calls.',
          '#[derive(Default)]', 'pub struct LogHost { pub log: Vec<String> }', 'impl Host for LogHost {']
    for e in defs:
        args = rparams(e)
        fmt = ','.join('{:x?}' if t2 == '...' else '{:x}' for t2 in e[2])
        vals = ''.join(', va' if t2 == '...' else ', a%d' % i for i, t2 in enumerate(e[2]))
        ret = (' -> ' + RUST[e[3]]) if e[3] else ''
        zero = {'u32': ' 0', 'i32': ' 0', 'i64': ' 0', 'f64': ' 0.0'}.get(RUST.get(e[3], ''), '') if e[3] else ''
        if a.replay_path:
            words = ''.join(' __w.extend_from_slice(va);' if t2 == '...' else (' __w.push(a%d as u32); __w.push(((a%d as u64) >> 32) as u32);' % (i, i) if RUST[t2] in ('i64',) else
                            (' __w.push(a%d.to_bits() as u32); __w.push((a%d.to_bits() >> 32) as u32);' % (i, i) if RUST[t2] == 'f64' else ' __w.push(a%d as u32);' % i)) for i, t2 in enumerate(e[2]))
            conv = {'u32': '__v as u32', 'i32': '__v as u32 as i32', 'i64': '__v as i64', 'f64': 'f64::from_bits(__v)'}.get(RUST.get(e[3], ''), '') if e[3] else ''
            lg.append('    fn %s(&mut self, _mem: &mut Mem%s)%s { self.log.push(format!("%s(%s)"%s)); let mut __w: Vec<u32> = Vec::new();%s if let Some(__v) = %s::replayed("import", "%s", &__w) { let _ = __v; return %s; }%s }'
                      % (e[1], args, ret, e[1], fmt, vals, words, a.replay_path, e[1], conv or '', zero))
            continue
        lg.append('    fn %s(&mut self, _mem: &mut Mem%s)%s { self.log.push(format!("%s(%s)"%s));%s }'
                  % (e[1], args, ret, e[1], fmt, vals, zero))
    lg.append('}')
    open(os.path.join(a.sim_out, 'log_host.rs'), 'w', newline='\n', encoding='utf-8').write('\n'.join(lg) + '\n')
    if a.names_out:
        nm = ['# GENERATED by %s: host methods for fndiff.py --host-names. key\tmethod\twords (-1 = variadic)\tconvention (c caller pops, s callee pops)' % a.origin.split(' from ')[0]]
        for e in entries:
            words = -1 if '...' in e[2] else sum(2 if RUST[t2] in ('i64', 'f64') else 1 for t2 in e[2])
            crt = e[4].startswith('C library'); imp = not re.fullmatch(r'[0-9a-fA-F]{8}', e[0])
            nm.append('%s\t%s\t%d\t%s' % (e[0], e[1], words, 's' if imp and words >= 0 else 'c' if (crt or imp) else '?'))
        open(a.names_out, 'w', newline='\n', encoding='utf-8').write('\n'.join(nm) + '\n')
    c = ['# GENERATED by %s. c2rs call table: host entries and the CRT address aliases.' % a.origin.split(' from ')[0], '{']
    for e in entries:
        tmpl = 'out.%s(mem%s)' % (e[1], ''.join(', {va}' if t2 == '...' else ', {%d}' % i for i, t2 in enumerate(e[2])))
        c.append(' %r: (%r, %r, %r),' % (e[0], tmpl, e[2], e[3]))
    for addr, name in sorted(crt_alias.items()):
        c.append(' %r: %r,   # %s' % (addr, crt_names[name], name))
    for addr, ent in sorted(inline.items()):
        c.append(' %r: %r,' % (addr, ent))
    # hand inputs mark a path the original can only take by faulting (e.g. a call through a null COM object)
    c.append(" 'ORIGINAL_FAULT': ('panic!(\"the original faults here (see the reference patch)\")', [], None),")
    # hand inputs: a call through a function-pointer table (table address, index, arguments) -> kinds::indirect on the slot
    c.append(" 'CALL_TABLE1': ('{{ let _ = crate::kinds::indirect(mem, sim, out, ({0}).wrapping_add(({1}).wrapping_mul(4)), &[{2}]); }}', ['uint', 'uint', 'uint'], None),")
    c.append(" 'CALL_TABLE2': ('{{ let _ = crate::kinds::indirect(mem, sim, out, ({0}).wrapping_add(({1}).wrapping_mul(4)), &[{2}, {3}]); }}', ['uint', 'uint', 'uint', 'uint'], None),")
    # the same with the callee's EAX used as a value
    c.append(" 'CALL_TABLE1V': ('crate::kinds::indirect(mem, sim, out, ({0}).wrapping_add(({1}).wrapping_mul(4)), &[{2}])', ['uint', 'uint', 'uint'], 'uint'),")
    # hand inputs: a call through a function pointer already in a variable (target address, arguments)
    for n in range(5):
        c.append(" 'CALL_PTR%d': ('crate::kinds::call_addr(mem, sim, out, {0}, &[%s])', %r, 'uint')," % (
            n, ', '.join('{%d}' % (i + 1) for i in range(n)), ['uint'] * (n + 1)))
    c.append(" 'CALL_TABLE2V': ('crate::kinds::indirect(mem, sim, out, ({0}).wrapping_add(({1}).wrapping_mul(4)), &[{2}, {3}])', ['uint', 'uint', 'uint', 'uint'], 'uint'),")
    # the same entries under the names the decompile may call them by: thunk_<addr> (c2rs reads it as Ghidra's
    # thunk_FUN_<addr>), and Ghidra's own library names
    alias_lines = []
    for line in list(c):
        m = re.match(r" '([0-9a-f]{8})': (.*),(?:   #.*)?$", line)
        if not m: continue
        # bare addresses only (no Ghidra labels in the table): c2rs expands thunk_<addr> to thunk_FUN_<addr> (ghidra_name)
        alias_lines.append(" 'thunk_%s': %s," % (m.group(1), m.group(2)))
        src = os.path.join(a.dec, m.group(1) + '.c')
        if os.path.exists(src):
            n = re.search(r'^[^\n/][^\n(]*?\b([A-Za-z_][A-Za-z0-9_]*)\(', open(src, errors='replace').read(), re.M)
            t = re.fullmatch(r'thunk_FUN_([0-9a-f]{8})', n.group(1)) if n else None
            if t and t.group(1) != m.group(1):
                alias_lines.append(" 'thunk_%s': %s," % (t.group(1), m.group(2)))
            elif n and not t and not n.group(1).startswith('FUN_'):
                alias_lines.append(" %r: %s," % (n.group(1), m.group(2)))
    c += alias_lines
    c.append('}')
    os.makedirs(os.path.dirname(os.path.abspath(a.calls_out)), exist_ok=True)
    open(a.calls_out, 'w', newline='\n', encoding='utf-8').write('\n'.join(c) + '\n')
    print('%d host methods (%d A functions, %d imports, %d C library), %d CRT aliases' % (
        len(entries), sum(1 for e in entries if e[5].startswith('0x') and not e[1].startswith('crt_')),
        sum(1 for e in entries if not e[5].startswith('0x')), sum(1 for e in entries if e[1].startswith('crt_')), len(crt_alias)))


if __name__ == '__main__':
    main()
