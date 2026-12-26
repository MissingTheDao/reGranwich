#!/usr/bin/env python3
"""gen_native_host.py: moved to a2m-engine tools/gen/gen_native_host.py (2026-12-06, shared with other ports); this
shim passes reGranwich's trait, host and output files. Usage unchanged: gen_native_host.py"""
import os, runpy, sys
G = os.path.dirname(os.path.abspath(__file__)); ROOT = os.path.dirname(os.path.dirname(G))
sys.path.insert(0, G); import a2mtools
tool = os.path.join(a2mtools.tools(), 'gen', 'gen_native_host.py')
sys.argv = [tool, '--trait', os.path.join(ROOT, 'port/sim/src/host.rs'), '--impl', os.path.join(ROOT, 'port/render/src/native.rs'),
            '--out', os.path.join(ROOT, 'port/render/src/native_gen.rs'),
            '--origin', 'tools/game/gen_native_host.py from port/sim/src/host.rs and port/render/src/native.rs']
runpy.run_path(tool, run_name='__main__')
