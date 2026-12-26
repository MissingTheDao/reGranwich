#!/usr/bin/env python3
"""ghidra_run.py: one headless Ghidra run that cannot block the build (time limits, a look for a run that hangs, the whole process group stopped), and
the rules for paths Ghidra accepts."""
import hashlib, os, shutil, signal, subprocess, sys, tempfile, threading

# the example folder of the messages that ask for a plain data folder (per system)
PLAIN_EXAMPLE = 'C:\\Games\\reGranwich' if os.name == 'nt' else '~/Games/reGranwich'


def rmtree_rw(path, ignore_errors=False):
    """shutil.rmtree that also deletes read-only files (Windows refuses those; the disc stores and the game folder's
    hard links into them are read-only, and a copied game file can keep the mode: WinError 5)"""
    import stat
    def fix(func, p, _exc):
        try:
            # the file (Windows: its read-only attribute) and its folder (POSIX: a read-only folder refuses the unlink)
            os.chmod(os.path.dirname(p) or '.', stat.S_IRWXU)
            os.chmod(p, stat.S_IRWXU if os.path.isdir(p) else stat.S_IWRITE | stat.S_IREAD)
            func(p)
        except OSError:
            if not ignore_errors:
                raise
    if sys.version_info >= (3, 12):
        shutil.rmtree(path, onexc=fix)
    else:
        shutil.rmtree(path, onerror=fix)
import argparse

def has_dot_part(path):
    return any(part.startswith('.') for part in os.path.abspath(path).split(os.sep))


# Ghidra 12.2's rule for every element of a local project path (NamingUtilities.checkName via
# GhidraURL.checkLocalAbsolutePath; Framework/FileSystem and Framework/Project sources of the pinned release): not blank,
# not starting with '.', each code point a letter or digit (Java Character.isLetterOrDigit: Unicode L*, Nd) or one of
# these ASCII symbols. "Bob’s" (U+2019) refused, "Jürgen" accepted.
GHIDRA_NAME_SYMBOLS = set('.-=@ _()[]~+')

def ghidra_name_problem(path, dots=True):
    """the first character (or 'blank' / a leading '.') of `path` Ghidra 12.2 refuses in a path element, else None;
    dots=False skips the leading-'.' rule (the project link of project_location handles those on POSIX)"""
    import unicodedata, re
    p = path.replace('\\', '/')
    if not (p.startswith('/') or re.match(r'^[A-Za-z]:/', p)):
        p = os.path.abspath(path).replace('\\', '/')
    if p.startswith('//'):
        parts = p[2:].split('/')
    elif re.match(r'^[A-Za-z]:', p):
        parts = p[3:].split('/')
    else:
        parts = p[1:].split('/')
    while parts and parts[-1] == '':   # Java's split drops trailing empty strings
        parts.pop()
    for e in parts:
        if not e.strip():
            return 'blank'
        if dots and e.startswith('.'):
            return '.'
        for ch in e:
            if unicodedata.category(ch)[0] == 'L' or unicodedata.category(ch) == 'Nd':
                continue
            if ord(ch) <= 0x7f and ch in GHIDRA_NAME_SYMBOLS:
                continue
            return ch
    return None

def short_path(path):
    """Windows: the 8.3 short form of an existing path (GetShortPathNameW), else None"""
    if os.name != 'nt':
        return None
    import ctypes
    from ctypes import wintypes
    f = ctypes.windll.kernel32.GetShortPathNameW
    f.argtypes = [wintypes.LPCWSTR, wintypes.LPWSTR, wintypes.DWORD]
    f.restype = wintypes.DWORD
    n = f(path, None, 0)
    if n == 0:
        return None
    buf = ctypes.create_unicode_buffer(n)
    return buf.value if f(path, buf, n) else None

def pick_ghidra_path(path, short, windows):
    """the form of `path` to give Ghidra, or (None, the offending character): the path itself when it passes Ghidra's
    rule (and, on Windows, is plain ASCII: analyzeHeadless.bat goes through cmd, which breaks on any non-ASCII character,
    "Jürgen Spiele"), else on Windows its 8.3 short form if that does; elsewhere no leading-'.' rule (the
    project link of project_location handles those). Since 2026-12-02 the launcher puts the build folder on a plain path
    (build_root_for), so the short form is only a fallback."""
    def ok(p):
        return p is not None and (not windows or p.isascii()) and ghidra_name_problem(p, dots=windows) is None
    # the path itself when it is plain (the launcher puts the build folder on such a path, build_root_for); the 8.3 form
    # only as a fallback: the batch file and Java were seen to turn short names back into long ones
    if ok(path):
        return path, None
    if windows and ok(short):
        return short, None
    bad = ghidra_name_problem(path, dots=windows)
    if bad is None and windows:
        bad = next(ch for ch in path if not ch.isascii())
    return None, bad

def ghidra_safe(path):
    """`path` as Ghidra can use it (pick_ghidra_path), the same folder inside the data folder; else the decompile stops
    here with the character named (no fallback outside the data folder)"""
    path = os.path.abspath(path)
    use, bad = pick_ghidra_path(path, short_path(path), os.name == 'nt')
    if use is not None:
        return use
    what = 'an empty folder name' if bad == 'blank' else ('a folder name starting with "."' if bad == '.' else 'the character "%s" (U+%04X)' % (bad, ord(bad)))
    sys.exit("The data folder's path contains %s, which the decompiler (Ghidra) cannot use: %s\n"
             "Move reGranwich's data folder to a folder without it (e.g. %s)." % (what, path, PLAIN_EXAMPLE))

def project_location(path):
    """Ghidra 12.2 refuses a project location with a path element starting with '.' ("Path element starting with '.' is
    not permitted"), and the default Linux data folder is ~/.local/share/regranwich. Returns (location, link folder or
    None): such a location is reached through a symlink in a fresh dot-free temporary folder (the project itself stays in
    the build cache). The caller removes only that link folder, never the project."""
    path = os.path.abspath(path)
    if not has_dot_part(path):
        return path, None
    if os.name == 'nt':
        sys.exit("The build cache path has a folder starting with '.', which Ghidra cannot use: " + path)
    base = next((d for d in (tempfile.gettempdir(), '/tmp', '/var/tmp') if os.path.isdir(d) and not has_dot_part(d)), None)
    if base is None:
        sys.exit("No temporary folder without a '.' folder in its path for Ghidra's project link")
    link_dir = tempfile.mkdtemp(prefix='regranwich-ghidra-', dir=base)
    link = os.path.join(link_dir, 'proj')
    os.symlink(path, link)
    return link, link_dir

# no growth of the log for this long: the run is taken as hung. Longest quiet stretch measured: 40 s (a small PC, ghidra_3,
# 2026-12-02; main PC 10 s); 300 s leaves room for slower PCs and virus scanning and reports a hang within 5 minutes
STALL_SECONDS = 300
# a run whose log ends with its final line gets this long to exit by itself (normal: 1-3 s), then it is stopped and counts as finished
EXIT_SECONDS = 30
POLL_SECONDS = 5
# a stopped run must be gone within this time (kill_tree's own taskkill has its 60 s before)
STOP_SECONDS = 30
# data inside the C library's code that the decompiler cannot read as a function; no part of the translation
KNOWN_INCOMPLETE = ('00454449 error',)
# exit code: the decompiler gave up on a function (its time limit, an error): the result is unusable, build_game.py tries again with
# more time (it was recorded as done, and every Retry then failed on it until the cache was deleted)
INCOMPLETE = 6

def finished(log_path, read_only):
    """the log's last line (Java's own warnings aside) is the run's final one. Import: 'Import succeeded', after the project was
    saved. Read-only: nothing is saved, so the script's own '<name> done' (its files are closed by then) or the line after it"""
    import re
    try:
        with open(log_path, encoding='utf-8', errors='replace') as f:
            lines = [l for l in f.read().split('\n') if l.strip() and 'VM warning' not in l]
    except OSError:
        return False
    end = r'REPORT: Discarding changes to |\.java> \w+ done \(GhidraScript\)' if read_only else r'REPORT: Import succeeded \(|REPORT: Save succeeded for processed file'
    return bool(lines) and re.search(end, lines[-1]) is not None

def kill_tree(p):
    """the process and its children (Windows: the java under a launcher; taskkill from System32 by full path)"""
    try:
        if os.name == 'nt':
            tk = os.path.join(os.environ.get('SystemRoot', r'C:\Windows'), 'System32', 'taskkill.exe')
            subprocess.run([tk, '/F', '/T', '/PID', str(p.pid)], stdin=subprocess.DEVNULL, capture_output=True, timeout=60)
        else:
            os.killpg(p.pid, 9)
    except Exception:
        p.kill()

def stop_run(p, log_path):
    """stops the run; one that cannot be stopped ends the build with an error instead of waiting for it forever"""
    kill_tree(p)
    try:
        p.wait(timeout=STOP_SECONDS)
        return
    except subprocess.TimeoutExpired:
        p.kill()   # taskkill reports a failure by its exit code only
    try:
        p.wait(timeout=STOP_SECONDS)
    except subprocess.TimeoutExpired:
        print("Ghidra (process %d) could not be stopped. Restart the computer, then try again. See log: %s" % (p.pid, log_path), flush=True)
        sys.exit(1)

def incomplete(log_path):
    """the functions the scripts reported as not decompiled ('<script>.java> INCOMPLETE <entry> <reason>'), whole lines only"""
    import re
    with open(log_path, encoding='utf-8', errors='replace') as f:
        return [x for x in re.findall(r'\.java> INCOMPLETE (\S+ [a-z ]*[a-z])\b[^\n]*\n', f.read()) if x not in KNOWN_INCOMPLETE]

def run_with_log(cmd, log_path):
    """one Ghidra run, never blocking: stdin closed (no "Press any key" can wait), and a run whose log does not grow for
    STALL_SECONDS is stopped with an error naming the log (the pause of Ghidra's batch file waited forever). Under stock
    Wine Java now and then never exits after the finished run (its window toolkit hangs in the shutdown):
    such a run is stopped after EXIT_SECONDS and counts as finished; the generated sources are checked against the reference later"""
    import time
    env = os.environ.copy()
    if 'GHIDRA_HEADLESS_MAXMEM' not in env:
        env['GHIDRA_HEADLESS_MAXMEM'] = '4G'
    os.environ['GHIDRA_HEADLESS_MAXMEM'] = env['GHIDRA_HEADLESS_MAXMEM']
    # one function may be quiet for its whole time limit (120 s, the scripts' default, is inside STALL_SECONDS)
    stall = STALL_SECONDS + max(0, int(env.get('RENOWHERE_DECOMPILE_SECONDS') or 120) - 120)
    with open(log_path, 'w', newline='\n', encoding='utf-8') as log:
        kw = {'start_new_session': True} if os.name != 'nt' else {'creationflags': 0x00000200}   # CREATE_NEW_PROCESS_GROUP
        p = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env, **kw)
        # Ghidra has a session of its own (stop_run ends it with its helpers), so the end of the build, a SIGTERM to its group, does not reach it: without
        # this it ran on with 4 GB of memory after "Cancel", and a new build deleted its project under it
        if os.name != 'nt' and threading.current_thread() is threading.main_thread():
            def ended(sig, frame):
                kill_tree(p)
                os._exit(128 + sig)
            for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
                signal.signal(s, ended)
        last, size, gap, stopped = time.time(), -1, 0.0, False
        while p.poll() is None:
            time.sleep(POLL_SECONDS)
            try:
                n = os.path.getsize(log_path)
            except OSError:
                n = size
            if n != size:
                gap = max(gap, time.time() - last)
                last, size = time.time(), n
                # the first function over its time limit makes the run unusable: the next one gets more time at once, and a
                # decompiler that hangs on every function cannot keep the build busy for hours
                if any(b.endswith('time limit') for b in incomplete(log_path)):
                    stop_run(p, log_path)
                    stopped = True
                    break
            elif time.time() - last > EXIT_SECONDS and finished(log_path, '-readOnly' in cmd):
                stop_run(p, log_path)
                stopped = True
                print("ghidra: %s finished but did not exit; stopped after %.0f s" % (os.path.basename(log_path), time.time() - last), flush=True)
                break
            elif time.time() - last > stall:
                stop_run(p, log_path)
                print("Ghidra made no progress for %d minutes and was stopped. See log: %s" % (stall // 60, log_path))
                sys.exit(1)
    # the watchdog's margin: the longest quiet stretch of this step (STALL_SECONDS >= 2x the slowest machine's)
    print("ghidra: %s longest log gap %.0f s" % (os.path.basename(log_path), max(gap, time.time() - last)), flush=True)
    if p.returncode != 0 and not stopped:
        text = open(log_path, encoding='utf-8', errors='replace').read()
        print(f"Error running Ghidra (exit {p.returncode}). See log: {log_path}")
        if 'cannot find the path' in text or 'Press any key' in text:
            print("Ghidra could not use a path of the data folder: " + os.path.abspath(log_path))
        sys.exit(1)
    bad = incomplete(log_path)
    if bad:
        print('decompile incomplete: %d functions in %s: %s' % (len(bad), os.path.basename(log_path), ', '.join(bad[:8])), flush=True)
        # only a time limit is helped by more time; an error or exception comes back the same
        sys.exit(INCOMPLETE if all(b.endswith('time limit') for b in bad) else 1)
