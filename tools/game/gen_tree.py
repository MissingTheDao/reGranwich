#!/usr/bin/env python3
"""gen_tree.py: moved to a2m-engine tools/gen/gen_tree.py (2026-12-06, shared with other ports); this shim passes
reGranwich's output dir, held list, excluded back end (swr: the software span-buffer renderer) and crate imports.
Usage unchanged: gen_tree.py --run <trial dir> --dec <dec dir> --dec2 <dec2 dir> --modules <modules.tsv>"""
import os, runpy, sys
G = os.path.dirname(os.path.abspath(__file__)); ROOT = os.path.dirname(os.path.dirname(G))
sys.path.insert(0, G); import a2mtools
tool = os.path.join(a2mtools.tools(), 'gen', 'gen_tree.py')
sys.argv = [tool] + sys.argv[1:] + ['--out', os.path.join(ROOT, 'port/sim/src/gen'), '--held', os.path.join(G, 'held.tsv'),
    '--exclude-module', 'swr', '--exclude-why', 'back end excluded (software renderer only)',
    '--use', ' #[allow(unused_imports)] use crate::anim::SCRATCH;', '--origin', 'tools/game/gen_tree.py',
    '--head-origin', 'tools/game/gen_tree.py from a c2rs run over the EU decompile']
runpy.run_path(tool, run_name='__main__')
