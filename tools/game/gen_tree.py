#!/usr/bin/env python3
"""gen_tree.py: moved to a2m-engine tools/gen/gen_tree.py (2026-12-06, shared with other ports); this shim passes
reGranwich's output dir, held list, excluded back end (swr: the software span-buffer renderer) and crate imports.
Usage unchanged: gen_tree.py --run <trial dir> --dec <dec dir> --dec2 <dec2 dir> --modules <modules.tsv>"""
import os, re, runpy, sys


def name_dead_ends(s):
    """The original stands still on purpose where one of a level's pools is empty (`do {} while (true)`, 43 places in 16 functions): the program then neither goes on nor
    closes. Each becomes `crate::dead_end(function)`, which stops with a message. Returns the text and how many it changed."""
    out, last, n = [], 0, 0; at = [(m.start(), m.group(1)) for m in re.finditer(r'pub fn f_([0-9a-f]{8})\(', s)]; k = 0
    for m in re.finditer(r"'l(\d+): loop \{\s*'b\1: \{\s*\}\s*\}", s):
        while k + 1 < len(at) and at[k + 1][0] < m.start(): k += 1
        out += [s[last:m.start()], 'crate::dead_end(0x%s);' % at[k][1].lstrip('0')]; last = m.end(); n += 1
    return ''.join(out) + s[last:], n


def drop_strays(s):
    """The translator's notes on widths also name what a disassembler makes of the bytes behind a function, and GNU's and LLVM's read those differently: notes on
    addresses outside the program (from 0x640000 on) go, so that the text does not depend on the tool.
    Only for the American edition: in the European text both tools agree and it stays as released. Returns the text and how many it dropped."""
    n = 0
    def line(m):
        nonlocal n
        parts = m.group(2).split('; '); keep = [p for p in parts if not (re.match(r'0x[0-9a-f]+ ', p) and int(p.split()[0], 16) >= 0x640000)]; n += len(parts) - len(keep)
        return m.group(1) + '; '.join(keep) if keep else m.group(1).rstrip()
    return re.sub(r'^(// c2rs asm-types notes: )(.*)$', line, s, flags=re.M), n


if sys.argv[1:] == ['--test']:
    t = "pub fn f_00401000(m) {\n if x {\n 'l1: loop {\n 'b1: {\n }\n }\n }\n 'l2: loop {\n 'b2: {\n g();\n }\n }\n}\npub fn f_00402000(m) { 'l1: loop { 'b1: { } } }"
    r, n = name_dead_ends(t); assert n == 2 and 'if x {\n crate::dead_end(0x401000);\n }' in r and 'g();' in r and r.endswith('{ crate::dead_end(0x402000); }'), r
    assert name_dead_ends(r) == (r, 0)
    t = "// c2rs asm-types notes: 0x4ceb04 2-byte, sign not seen; 0x5b004523 1-byte, sign not seen; the second: type short\nlet x = 0x5b004523;"
    r, n = drop_strays(t); assert n == 1 and r == t.replace('0x5b004523 1-byte, sign not seen; ', '') and drop_strays(r) == (r, 0), r; print('ok'); sys.exit()
G = os.path.dirname(os.path.abspath(__file__)); ROOT = os.path.dirname(os.path.dirname(G))
sys.path.insert(0, G); import a2mtools
tool = os.path.join(a2mtools.tools(), 'gen', 'gen_tree.py')
sys.argv = [tool] + sys.argv[1:] + ([] if '--out' in sys.argv else ['--out', os.path.join(ROOT, 'port/sim/src/gen')]) + ['--held', os.path.join(G, 'held.tsv'),
    '--exclude-module', 'swr', '--exclude-why', 'back end excluded (software renderer only)',
    '--use', ' #[allow(unused_imports)] use crate::anim::SCRATCH;', '--origin', 'tools/game/gen_tree.py',
    '--head-origin', 'tools/game/gen_tree.py from a c2rs run over the EU decompile']
out = sys.argv[sys.argv.index('--out') + 1]   # before the run: the tool takes its arguments off the list
runpy.run_path(tool, run_name='__main__')
# newline='': in text mode Windows writes every line end as two characters, and the file is no longer the tested one
f = os.path.join(out, 'mod.rs'); s, n = name_dead_ends(open(f, encoding='utf-8', newline='').read()); s, k = drop_strays(s) if os.environ.get('C2RS_ADDRMAP') else (s, 0); open(f, 'w', newline='', encoding='utf-8').write(s); print('dead ends named: %d, stray notes dropped: %d' % (n, k))
