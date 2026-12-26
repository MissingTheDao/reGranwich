#!/usr/bin/env python3
"""check.py [dir]: the public tables hold addresses, names and counts only, never game code or data.

Every line of every table must match its fixed form in full; an unknown file, an empty table, a duplicate or an unsorted
address fails. `check.py --selftest` proves that each kind of fault is found. Exit 1 on any fault."""
import os, re, shutil, sys, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
FN = r'00(?:40[1-9a-f]|4[1-9a-f][0-9a-f])[0-9a-f]{3}'          # an address inside the exe
# file: (header or None, form of a line, least number of rows, most)
TABLES = {
    'candidates.txt': (None, FN, 1000, 1500),                   # functions that are translated
    'glpath.txt': (None, FN, 500, 1500),                        # functions decompiled with the GL names known
    'glslots.tsv': ('slot\tname', FN + r'\t(?:gl|glu|wgl)[A-Z][A-Za-z0-9]{2,30}', 300, 500),   # address of a GL pointer, its GL 1.1 name
    'modules.tsv': ('addr\tmodule\ttranslates\tlines', FN + r'\t[a-z][a-z0-9_]{1,11}\t(?:yes|no|\?)\t\d{1,4}', 1000, 1500),
}
OTHER = {'check.py', 'README.md'}


def faults(d):
    out = []
    have = {f for f in os.listdir(d) if f != '__pycache__'}
    out += [f'{f}: unknown file' for f in sorted(have - set(TABLES) - OTHER)]
    for name, (head, form, lo, hi) in TABLES.items():
        if name not in have: out.append(f'{name}: missing'); continue
        raw = open(os.path.join(d, name), 'rb').read()
        if not re.fullmatch(rb'[\t\n\x20-\x7e]*', raw): out.append(f'{name}: bytes that are not plain text'); continue
        rows = raw.decode().split('\n')
        if rows[-1] != '': out.append(f'{name}: no newline at the end')
        else: rows.pop()
        if head is not None:
            if not rows or rows.pop(0) != head: out.append(f'{name}: wrong header')
        out += [f'{name}: not in the form of the table: {r[:60]!r}' for r in rows if not re.fullmatch(form, r)][:5]
        if not lo <= len(rows) <= hi: out.append(f'{name}: {len(rows)} rows, expected {lo} to {hi}')
        a = [r[:8] for r in rows]
        if len(set(a)) != len(a) or (name != 'glslots.tsv' and a != sorted(a)): out.append(f'{name}: addresses doubled or out of order')   # the GL slots stand in library order
    return out


def selftest():
    def put(name, fn):
        def go(d):
            p = os.path.join(d, name); s = open(p, 'rb').read(); open(p, 'wb').write(fn(s))
        return go
    code = b'004011c0\tsim\tno\t81\tiVar' b'1 = FUN' b'_00401960(param' b'_1);\n'
    cases = {
        'decompiled code in a column': put('modules.tsv', lambda s: s + code),
        'code on a line of its own': put('candidates.txt', lambda s: s + b'void FUN' b'_004011c0(int param' b'_1)\n'),
        'machine code bytes as hex': put('glpath.txt', lambda s: s + b'8b442404 85c0 7405\n'),
        'raw bytes': put('candidates.txt', lambda s: s + b'\x8b\x44\x24\x04\n'),
        'empty table': put('candidates.txt', lambda s: b''),
        'a comment': put('glslots.tsv', lambda s: s + b'# text\n'),
        'a missing table': lambda d: os.unlink(os.path.join(d, 'modules.tsv')),
        'an extra file': lambda d: open(os.path.join(d, '004011c0.c'), 'w').write('x'),
        'a doubled row': put('glpath.txt', lambda s: s + s.split(b'\n')[0] + b'\n'),
    }
    bad = 0
    for what, change in cases.items():
        with tempfile.TemporaryDirectory() as t:
            d = os.path.join(t, 'x'); shutil.copytree(HERE, d); clean = faults(d); change(d); found = faults(d)
        ok = not clean and bool(found); bad += not ok
        print(('found   ' if ok else 'MISSED  ') + what)
    return bad


if __name__ == '__main__':
    if sys.argv[1:] == ['--selftest']: sys.exit(1 if selftest() else 0)
    f = faults(sys.argv[1] if len(sys.argv) > 1 else HERE)
    print('\n'.join(f) if f else f'tables: {len(TABLES)} checked, addresses, names and counts only'); sys.exit(1 if f else 0)
