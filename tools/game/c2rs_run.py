"""c2rs_run.py <c2rs.py> <its arguments>: runs the shared translator with this folder on the module path, where it finds objdump_compat.py
(C2RS_OBJDUMP names an llvm-objdump). The embeddable Python of Windows ignores PYTHONPATH, so it is done here."""
import os, runpy, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.argv = sys.argv[1:]
runpy.run_path(sys.argv[0], run_name='__main__')
