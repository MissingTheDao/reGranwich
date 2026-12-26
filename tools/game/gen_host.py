#!/usr/bin/env python3
"""gen_host.py: moved to a2m-engine tools/gen/gen_host.py (2026-12-06, shared with other ports); this shim passes
reGranwich's tables, outputs and names. Usage unchanged: gen_host.py --dec <eu dec2 dir>"""
import os, runpy, sys
G = os.path.dirname(os.path.abspath(__file__)); ROOT = os.path.dirname(os.path.dirname(G))
sys.path.insert(0, G); import a2mtools
tool = os.path.join(a2mtools.tools(), 'gen', 'gen_host.py')
sys.argv = [tool] + sys.argv[1:] + ['--tables', G, '--sim-out', os.path.join(ROOT, 'port/sim/src'),
    '--calls-out', os.path.join(G, 'c2rs_calls/host.py'), '--port', 'reGranwich', '--inline', os.path.join(G, 'crt_inline.py'),
    '--origin', 'tools/game/gen_host.py from tools/game/{host_boundary,host_imports,crt_map}.tsv',
    '--vtable-label', 'tools/game/host_vtable.tsv']
runpy.run_path(tool, run_name='__main__')
