"""Where the shared generator tools are: A2M_TOOLS, else the copies in an exported tree (shared/a2m-tools), else the neighbouring checkout."""
import os
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def tools():
    for d in (os.environ.get('A2M_TOOLS'), os.path.join(ROOT, 'shared', 'a2m-tools'), os.path.join(os.path.dirname(ROOT), 'a2m-engine', 'tools')):
        if d and os.path.isfile(os.path.join(d, 'translate', 'c2rs.py')):
            return os.path.abspath(d)
    raise SystemExit('the shared generator tools (translate/c2rs.py) are not here; set A2M_TOOLS')
