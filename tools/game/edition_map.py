#!/usr/bin/env python3
"""edition_map.py: the addresses of another edition of the game program. The port, its tables and its patches name the European program's; <edition>_map.tsv has the ranges.
  edition_map.py --tables <edition> <out dir> <file>...   the tables with every address in the other edition's form (for the decompiler); an address without a partner is reported
  edition_map.py --back <edition> <exe> <in dir> <out dir>   decompiled functions: file names and addresses back to the European ones. A bare number is an address where a function begins
  or where a call returns to (the program has a call right before it); the decompiler writes those on the stack, sometimes as a float"""
import bisect, os, re, struct, sys
D = os.path.dirname(os.path.abspath(__file__))
WORD = re.compile(r'(?<![0-9A-Za-z])(0x)?(00)?([4-6][0-9a-fA-F]{5})(?![0-9A-Za-z])')          # in tables: 0040e0c0, 0x40e0c0, 40e0c0
NAME = re.compile(r'(?<![0-9A-Fa-f])(00)([4-6][0-9a-fA-F]{5})(?![0-9A-Fa-f])|(?<![0-9A-Za-z])(0x)([4-6][0-9a-fA-F]{5})(?![0-9A-Fa-f])')   # in decompiled text: a name that ends in 0040e0c0, or 0x40e0c0


class Map:
    def __init__(self, edition):
        r = [[int(x, 16) for x in l.split('\t')] for l in open(os.path.join(D, edition + '_map.tsv'), encoding='utf-8') if l.strip() and l[0] != '#']
        self.there = sorted((a, b, c - a) for a, b, c in r); self.here = sorted((c, c + b - a, a - c) for a, b, c in r)
    @staticmethod
    def _find(rows, a):
        i = bisect.bisect_right(rows, (a, 1 << 40)) - 1
        return a + rows[i][2] if i >= 0 and a <= rows[i][1] else None
    def to(self, a): return self._find(self.there, a)
    def back(self, a): return self._find(self.here, a)


# 454449: the end of a text ("IDE\\0") read as a pointer; both programs get a "function" there. It stays while decompiling, since the real one around it (453de0) comes out the same way then
NOT = {0x454449}
# European 46afb0 and 469f90: handed to DirectInput as plain numbers, so nothing marks them as addresses
PLAIN = {0x46b0a0, 0x46a080}


def code(a): return 0x401000 <= a < 0x640000


def tables(m, out, files):
    os.makedirs(out, exist_ok=True); lost = 0
    for f in files:
        rows = []
        for n, l in enumerate(open(f, encoding='utf-8').read().split('\n'), 1):
            if l.startswith('#'): rows.append(l); continue
            miss = []
            def one(x):
                a = int(x[3], 16)
                if not code(a): return x[0]
                b = m.to(a)
                if b is None: miss.append(x[3]); return x[0]
                return (x[1] or '') + (x[2] or '') + '%06x' % b
            t = WORD.sub(one, l)
            if miss: lost += 1; print('%s:%d: no partner for %s' % (os.path.basename(f), n, ' '.join(miss)))
            else: rows.append(t)
        open(os.path.join(out, os.path.basename(f)), 'w', encoding='utf-8', newline='\n').write('\n'.join(rows))
    print('%d tables, %d rows left out' % (len(files), lost))


FLOAT = re.compile(r'(?<![\w.])(\d\.\d+e-39)\b')


def after_a_call(exe):
    """is there a call that ends at this address?"""
    b = open(exe, 'rb').read(); p = struct.unpack_from('<I', b, 60)[0]; base = struct.unpack_from('<I', b, p + 52)[0]; o = p + 24 + struct.unpack_from('<H', b, p + 20)[0]
    size, rva, raw, at = struct.unpack_from('<4I', b, o + 8); text, lo = b[at:at + raw], base + rva      # the first section is the code
    def f(a):
        i = a - lo
        if not 8 <= i < len(text): return False
        # e8 rel32; ff /2 with a register, [register], [register+disp8], [register+disp32], [disp32]
        return text[i - 5] == 0xe8 or any(text[i - n] == 0xff and text[i - n + 1] >> 3 & 7 == 2 for n in (2, 3, 4, 6, 7))
    return f


def back(m, exe, src, out):
    os.makedirs(out, exist_ok=True); n = lost = 0; starts = PLAIN | {int(f[:-2], 16) for f in os.listdir(src) if f.endswith('.c')}; call = after_a_call(exe)
    def number(x):
        v = struct.unpack('<I', struct.pack('<f', float(x[1])))[0]; b = m.back(v) if code(v) and call(v) else None
        if b is None: return x[0]
        d, e = ('%.6e' % struct.unpack('<f', struct.pack('<I', b))[0]).split('e'); return d.rstrip('0').rstrip('.') + 'e' + e
    for f in sorted(os.listdir(src)):
        if not f.endswith('.c'): continue
        if int(f[:-2], 16) in NOT: continue
        a = m.back(int(f[:-2], 16))
        if a is None: print('no partner for the function', f); lost += 1; continue
        def one(x):
            v = int(x[2] or x[4], 16); b = m.back(v) if code(v) and (x[2] or v in starts or call(v)) else None
            return x[0] if b is None else (x[1] or x[3]) + '%06x' % b
        open(os.path.join(out, '%08x.c' % a), 'w', encoding='utf-8', newline='\n').write(FLOAT.sub(number, NAME.sub(one, open(os.path.join(src, f), encoding='utf-8', errors='replace').read()))); n += 1
    print('%d functions, %d without a partner' % (n, lost))


def back_table(m, src, out):
    def one(x):
        b = m.back(int(x[2], 16)) if x[2] and code(int(x[2], 16)) else None
        return x[0] if b is None else x[1] + '%06x' % b
    open(out, 'w', encoding='utf-8', newline='\n').write(NAME.sub(one, open(src, encoding='utf-8').read()))


def hooks(edition, exe, path):
    """a list of the capture's hooks (name, European address, length, first bytes, ...) in the edition's addresses, in place; a function that does not start as the list says ends it"""
    m = Map(edition); b = open(exe, 'rb').read(); p = struct.unpack_from('<I', b, 60)[0]; o = struct.unpack_from('<H', b, p + 20)[0]
    base = struct.unpack_from('<I', b, p + 52)[0]; secs = [struct.unpack_from('<4I', b, p + 32 + o + 40 * i) for i in range(struct.unpack_from('<H', b, p + 6)[0])]; out = []
    for l in open(path, encoding='utf-8'):
        r = l.rstrip('\n').split('\t')
        if l.strip() and l[0] != '#' and re.fullmatch('[0-9a-f]{6}', r[1]):
            a = m.to(int(r[1], 16)); v, raw = next((s[1], s[3]) for s in secs if s[1] <= a - base < s[1] + s[2]); at = raw + a - base - v; n = len(r[3]) // 2
            if b[at:at + n].hex() != r[3]: sys.exit('%s: other first bytes at %x' % (r[0], a))
            r[1] = '%06x' % a; l = '\t'.join(r) + '\n'
        out.append(l)
    open(path, 'w', encoding='utf-8', newline='\n').writelines(out)


if __name__ == '__main__':
    if sys.argv[1:2] == ['--hooks']: hooks(*sys.argv[2:5]); sys.exit()
    if len(sys.argv) > 4 and sys.argv[1] == '--tables': tables(Map(sys.argv[2]), sys.argv[3], sys.argv[4:])
    elif len(sys.argv) == 6 and sys.argv[1] == '--back': back(Map(sys.argv[2]), *sys.argv[3:6])
    else: sys.exit(__doc__)
