"""genio.py: the one place generator tools get the bytes of their output right on every OS (a2m, 2026-12-07,
after a Windows build wrote CRLF and a full C:\\ path into a generated header).
- path_label(p): the last part of a POSIX or Windows path, for names that reach generated output.
- open_out(path, mode='w'): a text output file, LF line ends and UTF-8 whatever the OS.
Tools in subfolders import it with `sys.path.insert(0, <tools dir>)`. x87gen.py keeps its own exe_label (it is vendored
as a single file into ports); x87gen_test pins it to path_label."""
import re


def path_label(p):
    """'C:\\a\\b\\bugs.exe', '/a/b/bugs.exe', 'bugs.exe' and 'dir/' -> the last name."""
    return re.split(r'[\\/]', p.rstrip('\\/'))[-1]


def open_out(path, mode='w'):
    return open(path, mode, newline='\n', encoding='utf-8')
