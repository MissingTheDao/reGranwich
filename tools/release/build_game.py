#!/usr/bin/env python3
"""build_game.py: builds the game on the player's machine from the shipped source tree and the player's own bblit2.exe (Europe 1.0.3.0): fetch the pinned
tools (tools/release/build_tools.json, official sources, sha256 checked) into CACHE, unpack, install the pinned Rust toolchain inside CACHE, decompile
(tools/decompile/decompile_all.py), generate (tools/release/gen_game.py), cargo build, install the program into OUTDIR. Nothing outside CACHE / OUTDIR is
changed (no PATH, no registry).
Usage: build_game.py --exe EXE --cache CACHE --out OUTDIR [--delete-cache] [--jobs N] [--only STAGE ...] [--tool NAME=DIR ...]
       build_game.py --check-tools [--tool NAME=DIR ...]
Protocol on stdout: `STAGE <name> start|done|skip`, `PROGRESS <name> <done> <total> <text>`, `ERROR <text>` (exit 1),
`BUILD <build id>` (exit 0), `TOOL <name> ok|warn|error <version> <text>` (a player's own tool, checked),
`MISSING <file> <sha256> <url>` (a download that failed: the file to put into CACHE/downloads by hand).
Child output: CACHE/logs/<stage>.log.
Own tools: `--tool ghidra=DIR` (or REGRANWICH_TOOL_GHIDRA=DIR) uses the player's own tool instead of the pinned download; names: ghidra, java, rust (a
toolchain folder with bin/rustc and bin/cargo), on Windows also python, llvm-mingw, cmake. tools/release/own_tools.py checks each; a version other than
the pin is allowed with a warning. Offline: a file in CACHE/downloads whose sha256 matches the pin is used without downloading."""
import argparse, errno, hashlib, json, math, os, shlex, shutil, signal, subprocess, sys, tarfile, threading, time, zipfile
import re

# the example folder of the messages that ask for a plain data folder (per system; launcher build::PLAIN_EXAMPLE)
PLAIN_EXAMPLE = 'C:\\Games\\reGranwich' if os.name == 'nt' else '~/Games/reGranwich'

# the embeddable Python of the Windows build (python313._pth) does not put the script's folder on sys.path
# ("No module named 'own_tools'")
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import own_tools

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
GEN = ('port', 'sim', 'src', 'gen')   # the generated game code
MANIFEST = ('tools', 'game', 'gen.sha256')   # and its checksums
WIN = os.name == 'nt'


def remap_rustflags(env, prefixes):
    """CARGO_ENCODED_RUSTFLAGS (0x1f between flags: paths may hold spaces): the caller's flags (CARGO_ENCODED_RUSTFLAGS,
    else RUSTFLAGS split at white space, as cargo does) followed by one --remap-path-prefix=<path>=<name> per prefix"""
    enc = env.get('CARGO_ENCODED_RUSTFLAGS')
    flags = [f for f in enc.split('\x1f') if f] if enc else env.get('RUSTFLAGS', '').split()
    return '\x1f'.join(flags + ['--remap-path-prefix=%s=%s' % (os.path.abspath(p), n) for p, n in prefixes if p])


def plain_user_base(env=None):
    """Windows: the folder the target fallback goes under: %LOCALAPPDATA% when plain (ASCII, no space, not a drive's
    root), else %ProgramData%, else C:\\ProgramData; never a drive's root (rule of 2026-12-06)"""
    env = os.environ if env is None else env
    for k in ('LOCALAPPDATA', 'ProgramData'):
        p = env.get(k, '')
        if p and p.isascii() and ' ' not in p and len(p.rstrip('\\/')) > 3:
            return p
    return 'C:\\ProgramData'
OS = 'windows' if WIN else 'linux'
EXT = '.exe' if WIN else ''
HOST = 'x86_64-pc-windows-gnullvm' if WIN else 'x86_64-unknown-linux-gnu'


# Linux (0.4.1): game, launcher and SDL3 are linked for this C library version, so they run on every distribution from
# 2020 on. Never below 2.29: older targets bind the old pow / exp / log, whose last bit can differ.
GLIBC = '2.31'
SDL_LIB = 'libSDL3.so.0'


def memory():
    """the computer's memory in bytes; 0: the system does not say"""
    try:
        if WIN:
            import ctypes

            class Status(ctypes.Structure):
                _fields_ = [('size', ctypes.c_uint32), ('load', ctypes.c_uint32)] + [(n, ctypes.c_uint64) for n in ('total', 'free', 'page', 'page_free', 'virtual', 'virtual_free', 'extended')]
            s = Status(size=ctypes.sizeof(Status))
            return s.total if ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(s)) else 0
        return os.sysconf('SC_PAGE_SIZE') * os.sysconf('SC_PHYS_PAGES')
    except (OSError, ValueError, AttributeError):
        return 0


def install_hint(what, release='/etc/os-release'):
    """`what` ('cc', 'curl') as an install command for this distribution, '' when it is not a known one"""
    cmds = {'arch': 'sudo pacman -S --needed ', 'fedora': 'sudo dnf install ', 'debian': 'sudo apt install '}
    pkgs = {'curl': 'curl', 'cc': {'debian': 'gcc libc6-dev'}.get}
    try:
        with open(release, encoding='utf-8', errors='replace') as f:
            v = dict(l.strip().split('=', 1) for l in f if '=' in l)
    except OSError:
        return ''
    ids = ' '.join(v.get(k, '').strip('"\'') for k in ('ID', 'ID_LIKE')).split()
    if 'steamos' in ids:   # Arch below, but its system is read-only and an update removes what was installed
        return ''
    for d in ('arch', 'fedora', 'debian'):
        if d in ids or d == 'debian' and 'ubuntu' in ids:
            p = pkgs[what] if isinstance(pkgs[what], str) else pkgs[what](d, 'gcc')
            return ' (%s%s)' % (cmds[d], p)
    return ''


# downloads over HTTPS only, redirects included (every file is sha256-checked as well)
CURL_HTTPS = ['--proto', '=https', '--proto-redir', '=https']


def say(*a):
    print(*a, flush=True)


class Tail:
    """the lines a program adds to its log from now on, whole ones only. A log that is not there, locked or half written gives none"""
    def __init__(self, path):
        self.path, self.rest = path, b''
        try:
            self.at = os.path.getsize(path)
        except OSError:
            self.at = 0

    def lines(self):
        try:
            with open(self.path, 'rb') as f:
                f.seek(self.at)
                new = f.read()
        except OSError:
            return []
        self.at += len(new)
        *whole, self.rest = (self.rest + new).split(b'\n')
        return [l.decode('utf-8', 'replace') for l in whole]


def clock(s):
    s = int(s)
    return '%d:%02d:%02d' % (s // 3600, s // 60 % 60, s % 60) if s >= 3600 else '%d:%02d' % (s // 60, s % 60)


def ease(x):
    """the share of a piece of work that has gone on for `x` times as long as expected: even at first, then ever slower, never whole"""
    return max(x, 0.0) if x < 0.7 else 0.7 + 0.28 * (1 - math.exp((0.7 - x) / 0.28))


class Watch:
    """while a step's program runs: once a second a PROGRESS line with the share that is done, in thousandths, and the time gone by. `share(seconds)`: 0 to 1;
    None or any failure of it: only the time. It never goes back and never says it is whole; nothing in here can stop the build or hold it up.
    `again`: a repeated try, which says so and goes on from `low`"""
    def __init__(self, stage, share, again=False, low=0.0, every=1.0):
        self.stage, self.share, self.again, self.low, self.every = stage, share, again, low, every
        self.best, self.end = low, threading.Event()

    def line(self, seconds):
        try:
            p = self.share(seconds)
        except Exception:
            p = None
        if p is not None:
            self.best = max(self.best, self.low + (0.99 - self.low) * min(max(p, 0.0), 1.0))
        return 'PROGRESS %s %d %d %s%s' % (self.stage, self.best * 1000, 1000 if self.best else 0, 'again ' if self.again else '', clock(seconds))

    def run(self):
        while not self.end.wait(self.every):
            try:
                say(self.line(time.monotonic() - self.t0))
            except (OSError, ValueError):   # nobody reads any more
                return

    def __enter__(self):
        self.t0 = time.monotonic()
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.end.set()
        self.thread.join(5)


# decompile_all.py's eight stages: seconds on a small PC (four cores, 2026-12-26); of the ones that write a file per function also the folder, its files, and
# from which to which share of the stage they are written
DECOMPILE_PARTS = [(180, 'dec2', 1386, .45, .95), (95,), (100, 'dec2n', 1046, .10, .95), (15,), (15,), (15,), (15,), (216, 'dec3', 940, .07, .98)]


def decompile_share(tail, folder):
    """share(seconds) for Watch while decompile_all.py writes to `tail`'s log and its files to `folder`"""
    at = {'k': -1, 'since': 0.0}
    def share(t):
        for l in tail.lines():
            m = re.match(r'\S+ STAGE ([1-8])-\w+ start', l)
            if m and int(m[1]) - 1 > at['k']:
                at.update(k=int(m[1]) - 1, since=t)
        k = at['k']
        if k < 0:
            return 0.0
        whole, before, w = sum(p[0] for p in DECOMPILE_PARTS), sum(p[0] for p in DECOMPILE_PARTS[:k]), DECOMPILE_PARTS[k][0]
        pace = at['since'] / before if before else 0.5   # this PC's seconds for one of the table's
        inside = ease((t - at['since']) / (w * pace))
        if len(DECOMPILE_PARTS[k]) > 1:
            _, d, files, lo, hi = DECOMPILE_PARTS[k]
            try:
                n = sum(f.endswith('.c') for f in os.listdir(os.path.join(folder, d)))
            except OSError:
                n = 0
            inside = lo + (hi - lo) * min(n / files, 1.0) if n else min(inside, lo)
        return (before + w * inside) / whole
    return share


def gen_share(tail):
    """the same for gen_game.py: nearly all of its time is the translation, which counts its functions"""
    at = {'p': 0.02}
    def share(t):
        for l in tail.lines():
            m = re.match(r'PROGRESS translate (\d+) (\d+)', l)
            if m and int(m[2]):
                at['p'] = 0.02 + 0.93 * int(m[1]) / int(m[2])
        return at['p']
    return share


LIBRARIES = 113 if WIN else 93   # cargo names each when it starts it


def cargo_share(tail, expected, sim_done):
    """the same for cargo. The libraries are through after a fifth of the time; then the game's two large parts follow without a word from cargo, so the rest goes by the time:
    `expected` seconds at first; when the first of the two is done (`sim_done`), from the share shown then on, with about as much time again before it. (Counted anew from
    the start it stood still for four minutes on a PC with four cores, where the first part takes most of the time.)"""
    at = {'n': 0, 'since': None, 'whole': max(expected, 20.0), 'best': 0.0, 'sim': None}
    def share(t):
        at['n'] += sum(l.lstrip().startswith('Compiling ') for l in tail.lines())
        if not at['n']:
            return None   # still getting the libraries
        if at['since'] is None:
            at['since'] = t
        gone = t - at['since']
        if not at['sim'] and gone > 5 and at['n'] > LIBRARIES // 2 and sim_done():
            at['sim'] = (gone, at['best'])
        if at['sim']:
            then, p = at['sim']
            return p + (0.98 - p) * ease((gone - then) / max(then, 10.0))
        at['best'] = max(at['best'], 0.15 * min(at['n'] / LIBRARIES, 1.0) + 0.85 * ease(gone / at['whole']))
        return at['best']
    return share


def dir_size(d):
    """the bytes of the files below `d` (links not followed)"""
    n = 0
    for root, _dirs, files in os.walk(d):
        for f in files:
            try:
                n += os.lstat(os.path.join(root, f)).st_size
            except OSError:
                pass
    return n


def tree_id(d):
    """one checksum over the decompiled functions below `d` (names and contents)"""
    h = hashlib.sha256()
    for sub in ('dectree', 'dec2n', 'dec3n'):
        for root, dirs, files in os.walk(os.path.join(d, sub)):
            dirs.sort()
            for f in sorted(files):
                h.update(('%s %s\n' % (os.path.relpath(os.path.join(root, f), d).replace(os.sep, '/'), sha_file(os.path.join(root, f)))).encode())
    return h.hexdigest()


# Windows: the longest cache folder that leaves room for the build's longest path below it (the launcher's build::MAX_CACHE is the same, and moves the build elsewhere; this check is for
# this script started by hand)
MAX_CACHE = 98


def verbatim(path, windows=None):
    """Windows: the \\\\?\\ form of an absolute path, which may be longer than 259 characters"""
    if not (WIN if windows is None else windows) or path.startswith('\\\\?\\'):
        return path
    return '\\\\?\\UNC\\' + path[2:] if path.startswith('\\\\') else '\\\\?\\' + path


def left_out(name, tool):
    """an entry of a tool's archive that the build does not need (build_tools.json `leave_out`: folders below the archive's one top folder): the longest names of Ghidra's archive are there"""
    rest = name.replace('\\', '/').partition('/')[2]
    return any(rest.startswith(p) for p in tool.get('leave_out', ()))


def build_path(path, short, windows):
    """(the form of `path` the build uses, None) or (None, the offending character). Windows: a path with a non-ASCII
    character goes through its 8.3 short form ("Bob’s" reached SDL's CMake + mingw32-make as
    "Bobâ€™s" and the build failed; analyzeHeadless.bat broke the same way on an umlaut); without a plain-ASCII short
    form the build cannot run there. Elsewhere, and for plain-ASCII paths, the path as it is."""
    if not windows or path.isascii():
        return path, None
    if short and short.isascii():
        return short, None
    return None, next(ch for ch in path if not ch.isascii())


def build_safe(path):
    """build_path for an existing folder or file, stopping the build with the character named"""
    import ghidra_run
    use, bad = build_path(os.path.abspath(path), ghidra_run.short_path(os.path.abspath(path)), WIN)
    if use is None:
        raise Fail("The data folder's path contains the character \"%s\" (U+%04X), which the build tools cannot use: %s\n"
                   "Move reGranwich's data folder to a folder without it (e.g. %s)." % (bad, ord(bad), path, PLAIN_EXAMPLE))
    return use


def cargo_flags():
    """the game build's cargo flags; part of the cargo stage key, so a change rebuilds (2026-11-30: a flag change was
    skipped and the old binaries installed). sim/release: the diagnostic env switches compiled out; stripped binaries
    (release plan: debug env hooks off, binaries stripped)."""
    return ['--features', 'sim/release' + (',retro-sdl/static' if WIN else ''),
            '--config', 'profile.release.strip=true']


def no_network(log, at):
    """the log from byte `at` on says that rustup or cargo could not reach its server"""
    with open(log, 'rb') as f:
        f.seek(at)
        t = f.read().decode('utf-8', 'replace').lower()
    return any(w in t for w in ('dns error', 'error sending request', 'could not resolve host', 'failed to connect', 'network failure', 'connection timed out', 'operation timed out'))


# Free space, measured 2026-12-26: the most a first build had on the disk at once, everything counted, was 4.7 GB on Linux and 5.7 GB on Windows, 0.5 to 0.7 GB of it the disc's files, which the
# launcher has copied before. With about 1 GB to spare:
BUILD_NEEDS, IN_ALL = 6_500_000_000, 7
UPDATE_NEEDS = 1_500_000_000   # with every tool still unpacked and Rust installed: only the program is read and compiled again (0.6 GB on Linux)
FETCH_PAUSES = (0, 3, 7, 20)   # seconds before each attempt of a download
DISK_FULL = 150_000_000   # so little left at any moment of a build that failed: that was the reason


class LowDisk:
    """the least free space seen in some folders while the build runs (what fails for lack of space often removes its half-written files again)"""
    def __init__(self, *folders):
        self.folders, self.least = [os.path.abspath(f) for f in folders], None
        self.look()
        threading.Thread(target=self.watch, daemon=True).start()

    def look(self):
        for f in self.folders:
            while not os.path.isdir(f) and os.path.dirname(f) != f:
                f = os.path.dirname(f)
            try:
                n = shutil.disk_usage(f).free
            except OSError:
                continue
            if self.least is None or n < self.least[0]:
                self.least = (n, f)

    def watch(self):
        while True:
            self.look()
            time.sleep(0.5)

    def full(self, e, cache):
        """the sentence for the player when the disk was full; None: it was not"""
        self.look()
        if not (isinstance(e, OSError) and (e.errno == errno.ENOSPC or getattr(e, 'winerror', None) in (39, 112)) or self.least and self.least[0] < DISK_FULL):
            return None
        more = max(BUILD_NEEDS - dir_size(cache) - shutil.disk_usage(cache).free, 1_000_000_000) / 1e9   # after an update that ran full: 1 GB
        return ('the disk is full (%s). Free at least %.1f GB more there, then build again: it goes on with what is already done.' % (self.least[1] if self.least else cache, more))


def write_whole(path, text):
    """a small file, whole or not at all (a full disk leaves the old one)"""
    with open(path + '.new', 'w', newline='\n', encoding='utf-8') as f:
        f.write(text)
    os.replace(path + '.new', path)


class Fail(Exception):
    pass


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


# seconds per function the decompiler gets: the first run, the second run of the same build, a later Retry (slowest seen: under 40)
DECOMPILE_SECONDS = (120, 600, 1800)

class DecompileDiffers(Fail):
    """the generation failed because of the decompile (its sources differ from the release's or a reference patch does
    not fit it): a new decompile may succeed; every other failure is reported at once"""


def pins(cfg):
    """the pinned versions an own tool is compared with (build_tools.json `version`, the Rust toolchain, the host)"""
    p = {'rust': cfg['rust_toolchain'], 'host': HOST}
    for logical, by_os in own_tools.LOGICAL.items():
        t = cfg['tools'].get(by_os.get(OS, ''))
        if t and 'version' in t:
            p[logical] = t['version']
    return p


def sha_file(p):
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for b in iter(lambda: f.read(1 << 20), b''):
            h.update(b)
    return h.hexdigest()


def source_key():
    """the port's own sources (everything cargo compiles that is not generated): an update that changes only them must
    rebuild. The generated sources are covered by the gen key."""
    rows = []
    for root, dirs, files in os.walk(ROOT):
        dirs[:] = sorted(d for d in dirs if d not in ('target', '.git', 'gen', 'gen.differs', 'a2m-tools', 'refpatches', 'release', 'decompile', '__pycache__'))
        for f in sorted(files):
            if f.endswith(('.rs', '.toml', '.rgba', '.png', '.ttf', '.tsv', '.txt')) or f == 'Cargo.lock':
                rel = os.path.relpath(os.path.join(root, f), ROOT).replace(os.sep, '/')
                rows.append((rel, sha_file(os.path.join(root, f))))
    return key_of('sources', rows)


def gen_matches(manifest, folder=None):
    """the generated sources in the tree (or in `folder`) are exactly the ones `manifest` lists (sha256  path, relative to the generated folder)"""
    try:
        rows = [l.split(None, 1) for l in open(manifest, encoding='utf-8') if l.strip()]
    except OSError:
        return False
    if not rows:
        return False
    for sha, rel in rows:
        p = os.path.join(folder or os.path.join(ROOT, *GEN), rel.strip())
        if not os.path.isfile(p) or sha_file(p) != sha:
            return False
    return True


def key_of(*parts):
    return hashlib.sha256(json.dumps(parts, sort_keys=True).encode()).hexdigest()


class Build:
    exe_sha = None
    again = False   # the decompile and what follows are done once more: what the player sees says so

    def __init__(self, a):
        self.a = a
        # every build path in its plain-ASCII form (build_safe; short names exist only for existing folders)
        os.makedirs(os.path.abspath(a.cache), exist_ok=True)
        os.makedirs(os.path.abspath(a.out), exist_ok=True)
        self.cache_long = os.path.abspath(a.cache)   # as the player chose it (target_dir decides on this form)
        self.cache = build_safe(a.cache)
        # the output folder and the exe are only read and written by Python (Unicode-safe): as they are
        self.out = os.path.abspath(a.out)
        self.exe = os.path.abspath(a.exe)
        global ROOT
        ROOT = build_safe(ROOT)   # the source tree (its build scripts and the generated sources)
        self.logs = os.path.join(self.cache, 'logs')
        os.makedirs(self.logs, exist_ok=True)
        cfg = json.load(open(os.path.join(ROOT, 'tools', 'release', 'build_tools.json')))
        self.rust = cfg['rust_toolchain']
        self.tools = {n: t for n, t in cfg['tools'].items() if OS in t['os']}
        self.toolchain = '%s-%s' % (self.rust, HOST)
        # Linux: the package's own SDL3 (--sdl). With it the game is linked by the pinned Zig and needs no compiler and no
        # SDL3 on the system; without it (a build from the bare source tree) by the system's cc against the system's SDL3
        self.sdl = os.path.abspath(a.sdl) if a.sdl and not WIN else None
        if not self.sdl:
            self.tools.pop('zig-linux', None)
        try:
            self.own_paths = own_tools.parse(a.tool, os.environ, OS)
        except ValueError as e:
            raise Fail(str(e))
        self.pins = pins(cfg)
        self.own = {}   # pin name -> own_tools.Result of the player's own tool (checked in preflight)
        self.state_path = os.path.join(self.cache, 'state.json')
        try:
            self.state = json.load(open(self.state_path))
        except (OSError, ValueError):
            self.state = {}
        self.exe_sha = None
        self.build_id = self.state.get('build_id')

    # helpers
    def save(self):
        write_whole(self.state_path, json.dumps(self.state))

    def root(self, name):
        if name in self.own:
            return self.own[name].root
        d = os.path.join(self.cache, 'tools', name)
        e = os.listdir(d)
        return os.path.join(d, e[0]) if len(e) == 1 and os.path.isdir(os.path.join(d, e[0])) else d

    def has(self, name):
        return name in self.own or os.path.isdir(os.path.join(self.cache, 'tools', name))

    def fetched(self):
        """the pinned tools this build downloads: all but the player's own"""
        return {n: t for n, t in self.tools.items() if n not in self.own}

    def own_rust(self):
        r = self.own.get(own_tools.LOGICAL['rust'][OS])
        return r.root if r else None

    def own_cc(self):
        """the C compiler of the player's own linker folder, None when there is none or it is a Zig"""
        r = self.own.get('zig-linux')
        return own_tools.cc_in(r.root) if r and not os.path.isfile(os.path.join(r.root, 'zig')) else None

    def linker(self):
        """Linux: the program that links the game: the player's own cc, the (own or pinned) Zig through a small script for
        our C library version, or None = Rust's default, the system's cc"""
        if WIN:
            return None
        if self.own_cc():
            return self.own_cc()
        if not self.sdl or not self.has('zig-linux'):   # the system's SDL3 needs the system's C library: no Zig for it
            return None
        sh = os.path.join(self.cache, 'zcc')   # the name matters: rustc takes a program not named like a C compiler for a bare ld
        text = '#!/bin/sh\nexec %s cc -target x86_64-linux-gnu.%s "$@"\n' % (shlex.quote(os.path.join(self.root('zig-linux'), 'zig')), GLIBC)
        if not os.path.isfile(sh) or open(sh, encoding='utf-8').read() != text:
            with open(sh + '.new', 'w', newline='\n', encoding='utf-8') as f:
                f.write(text)
            os.chmod(sh + '.new', 0o755)
            os.replace(sh + '.new', sh)
        return sh

    def link_env(self, e):
        """env() on Linux: the linker, and the package's SDL3 for linking and (rpath) beside the installed game"""
        ld = self.linker()
        if ld:
            e['CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER'] = ld
            e['ZIG_GLOBAL_CACHE_DIR'] = e['ZIG_LOCAL_CACHE_DIR'] = os.path.join(self.cache, 'zig-cache')
        if self.sdl:
            e['SDL3_NO_PKG_CONFIG'] = '1'   # the system's SDL3, if there is one, stays out of it
            flags = [f for f in e.get('CARGO_ENCODED_RUSTFLAGS', '').split('\x1f') if f]
            flags += ['-Lnative=' + os.path.join(self.cache, 'sdl'), '-Clink-arg=-Wl,-rpath,$ORIGIN/lib']
            e['CARGO_ENCODED_RUSTFLAGS'] = '\x1f'.join(flags)

    def link_id(self):
        """what the cargo stage key records of the linking (nothing on Windows and in a build with the system's tools)"""
        if WIN or not (self.sdl or self.own_cc()):
            return []
        return [self.tool_id('linker') if self.linker() else 'cc', GLIBC, sha_file(self.sdl) if self.sdl else '']

    def tool_id(self, logical):
        """what a stage key records of a tool: the pin's sha256, or the own tool's folder and version"""
        n = own_tools.LOGICAL[logical][OS]
        return ('own', self.own[n].root, self.own[n].version) if n in self.own else self.tools[n]['sha256']

    def target_dir(self):
        """cargo's target dir. The sdl3 build script's link path breaks at a space ("C:\\cold cache"), and
        an 8.3 short form did not survive cargo; so on Windows a cache path with a space (or, before its short form is taken,
        a non-ASCII character) uses <base>\\reGranwich\\target-<hash of the cache path>, base = %LOCALAPPDATA% when plain,
        else %ProgramData% (0.4.0, rule of 2026-12-06: no folders directly under a drive's root; the launcher's plain_user_base)."""
        t = os.path.join(self.cache, 'target')
        if not WIN or (' ' not in self.cache_long and self.cache_long.isascii()):
            return t
        # one folder per cache (a hash of its path), so one install's cleanup never deletes another's target
        tag = hashlib.sha256(self.cache_long.lower().encode('utf-8')).hexdigest()[:8]
        d = os.path.join(plain_user_base(), 'reGranwich', 'target-' + tag)
        note = os.path.join(self.cache, 'target.txt')   # for the launcher's "Delete build files"
        if not os.path.isfile(note):
            try:
                with open(note, 'w', newline='\n', encoding='utf-8') as f:
                    f.write(d)
            except OSError:
                pass
        return d

    def env(self):
        e = dict(os.environ)
        e['CARGO_HOME'] = os.path.join(self.cache, 'cargo')   # the crate downloads stay in the cache, also with own Rust
        e['CARGO_TARGET_DIR'] = self.target_dir()
        rust = self.own_rust()
        if rust:
            # the player's toolchain first on PATH; their RUSTUP_HOME / RUSTUP_TOOLCHAIN stay (a rustup proxy folder)
            paths = [os.path.join(rust, 'bin')]
            e['RUSTC'] = os.path.join(rust, 'bin', 'rustc' + EXT)
        else:
            e['RUSTUP_HOME'] = os.path.join(self.cache, 'rustup')
            e.pop('RUSTUP_TOOLCHAIN', None)
            paths = [os.path.join(e['CARGO_HOME'], 'bin')]
        if WIN:
            for n in ('llvm-mingw', 'cmake-windows'):
                if self.has(n):
                    paths.append(os.path.join(self.root(n), 'bin'))
        e['PATH'] = os.pathsep.join(paths + [e.get('PATH', '')])
        # A9 (0.4.0): no player paths in the built programs (the game exe held 418 absolute data-folder paths, which can
        # carry the Windows user name and made every build's hash differ); the paths' order: later remaps win
        prefixes = [(os.path.expanduser('~'), 'home'), (self.cache, 'cache'), (e['CARGO_HOME'], 'cargo')]
        if e.get('RUSTUP_HOME'):
            prefixes.append((e['RUSTUP_HOME'], 'rustup'))
        if rust:
            prefixes.append((rust, 'rust'))
        prefixes += [(e['CARGO_TARGET_DIR'], 'target'), (ROOT, 'regranwich')]
        e['CARGO_ENCODED_RUSTFLAGS'] = remap_rustflags(e, prefixes)
        e.pop('RUSTFLAGS', None)
        if not WIN:
            self.link_env(e)
        jdk = 'jdk-windows' if WIN else 'jdk-linux'
        if self.has(jdk):
            e['JAVA_HOME'] = self.root(jdk)
        return e

    def run(self, cmd, stage, cwd=None, ok=()):
        log = os.path.join(self.logs, stage + '.log')
        with open(log, 'a', newline='\n', encoding='utf-8', errors='replace') as f:
            f.write('\n$ %s\n' % ' '.join(cmd))
            f.flush()
            at = f.tell()
            r = subprocess.run(cmd, stdout=f, stderr=subprocess.STDOUT, env=self.env(), cwd=cwd)
        if r.returncode and r.returncode not in ok:
            if stage in ('rust', 'cargo') and no_network(log, at):
                raise Fail('%s could not be downloaded; check the internet connection and try again (details: %s)' % ('Rust' if stage == 'rust' else "Rust's program libraries", log))
            # a sentence the program itself wrote for the player comes along (its last line)
            with open(log, 'rb') as f:
                f.seek(at)
                said = [l.strip() for l in f.read().decode('utf-8', 'replace').split('\n') if l.strip()][-1:]
            raise Fail('%s failed (exit %d)%s See %s' % (stage, r.returncode, ': ' + said[0][:300].rstrip('.') + '.' if said else '.', log))
        return r.returncode

    def staged(self, name, key, fn, have=None):
        """run fn unless the stage's key is recorded and (`have`) its output is still there (2026-11-30: the source tree
        can be a fresh copy, e.g. the AppImage's, while the cache says gen was done)"""
        if key is not None and self.state.get(name) == key and (have is None or have()):
            say('STAGE', name, 'skip')
            return
        say('STAGE', name, 'start')
        if name in self.state:   # a stage that reruns is not done until it finishes (a killed run is redone)
            del self.state[name]
            self.save()
        open(os.path.join(self.logs, name + '.log'), 'w', newline='\n', encoding='utf-8').close()
        t0 = time.time()
        fn()
        if key is not None:
            self.state[name] = key
            self.save()
        say('STAGE', name, 'done', '%.0fs' % (time.time() - t0))

    def edition(self):
        """the exe's edition (tools/game/editions.tsv), None when it is not a known one"""
        for l in open(os.path.join(ROOT, 'tools', 'game', 'editions.tsv'), encoding='utf-8'):
            r = l.rstrip('\r\n').split('\t')
            if len(r) > 2 and r[1] == self.exe_sha:
                return r
        return None

    def ed(self):
        return (self.edition() or ['eu'])[0]

    def manifest(self):
        ed = self.ed()
        return os.path.join(ROOT, *MANIFEST[:-1], 'gen.sha256' if ed == 'eu' else 'gen.%s.sha256' % ed)

    def kept_gen(self):
        """where the edition's generated sources are kept: the tree holds only those of the last build, and a player can have both discs"""
        return os.path.join(self.cache, 'gen-' + self.ed())

    def bring_gen(self, manifest):
        """the kept ones into the tree, if they are this version's; with the time of now, or cargo takes them for older than its last build, which was the other edition's"""
        k = self.kept_gen()
        if not gen_matches(manifest) and os.path.isdir(k) and gen_matches(manifest, k):
            shutil.copytree(k, os.path.join(ROOT, *GEN), dirs_exist_ok=True, copy_function=shutil.copyfile)

    def keep_gen(self, manifest):
        k = self.kept_gen()
        if gen_matches(manifest) and not gen_matches(manifest, k):
            rmtree_rw(k, ignore_errors=True)
            shutil.copytree(os.path.join(ROOT, *GEN), k, ignore=lambda d, n: [x for x in n if x not in {l.split(None, 1)[1].strip() for l in open(manifest, encoding='utf-8') if l.strip()}])

    # stages
    def check_own(self):
        """the player's own tools: checked and reported (TOOL lines, logs/tools.log); an unusable one stops the build,
        a version other than the pin is used with a warning"""
        with open(os.path.join(self.logs, 'tools.log'), 'w', newline='\n', encoding='utf-8') as f:
            for r in own_tools.check_all(self.own_paths, self.pins, OS):
                say(r.line())
                f.write('%s: %s (%s) %s version %s %s\n' % (r.name, r.path, r.root, r.status, r.version, r.text))
                if r.status == 'error':
                    raise Fail('your own %s (%s): %s' % (r.name, r.path, r.text))
                self.own[own_tools.LOGICAL[r.name][OS]] = r

    def tools_key(self):
        if not self.own:
            return key_of('tools', sorted(t['sha256'] for t in self.tools.values()))
        # own tools: the key follows what is downloaded and which own tool (folder, version) is used; without own tools it does not change (no rebuild after an update)
        return key_of('tools', sorted(t['sha256'] for t in self.fetched().values()), sorted((n, r.root, r.version) for n, r in self.own.items()))

    def tools_here(self):
        """is every tool of an earlier build still unpacked, and Rust installed?"""
        rust = self.own_rust()
        if not rust:   # the same Rust as this version wants: else a new one is downloaded
            rust = os.path.join(self.cache, 'cargo')
            if self.state.get('rust') != key_of('rust', self.toolchain, self.tools_key()):
                return False
        return os.path.isfile(os.path.join(rust, 'bin', 'cargo' + EXT)) and all(self.unpacked(n, t) for n, t in self.fetched().items())

    def preflight(self):
        self.check_own()
        if WIN and len(self.cache) > MAX_CACHE:
            raise Fail("the build folder's path is too long for Windows (%d characters, at most %d work): %s; use a shorter one, for example C:\\Games\\reGranwich" % (len(self.cache), MAX_CACHE, self.cache))
        update = self.tools_here()
        free = shutil.disk_usage(self.cache).free
        # the space is for the whole cache folder, so what an earlier or failed build left there (downloads, unpacked tools, cargo's
        # target folder) counts: it is reused or overwritten. Without it a retry on a small drive was refused although
        # it needed far less (seen 2026-12-25). A target folder elsewhere counts only on the same drive.
        held = sum(dir_size(os.path.join(self.cache, d)) for d in ('target', 'decomp')) if update else dir_size(self.cache)
        t = self.target_dir()
        try:
            if os.path.isdir(t) and os.path.dirname(t) != self.cache and os.stat(t).st_dev == os.stat(self.cache).st_dev:
                held += dir_size(t)
        except OSError:
            pass
        need = (UPDATE_NEEDS if update else BUILD_NEEDS) - held
        if free < need:
            raise Fail('not enough free disk space in %s: %.1f GB free, %s' % (self.cache, free / 1e9, 'building again needs %.1f GB' % (need / 1e9) if update else
                       'the build still needs %.1f GB (%d GB in all, with the files of the disc that are already here)' % (need / 1e9, IN_ALL)))
        have = memory()
        if have and have < 5.2 * (1 << 30):   # a computer sold with 6 GB shows a little less
            raise Fail('this computer has %.1f GB of memory; building the game needs 6 GB' % (have / (1 << 30)))
        if not os.path.isfile(self.exe):
            raise Fail('bblit2.exe not found: %s' % self.exe)
        self.exe_sha = sha_file(self.exe)
        ed = self.edition()
        if not ed or ed[3] != 'built':
            raise Fail('this is not a game program this build knows, Europe or USA 1.0.3.0 (%s)' % (ed[2] if ed else 'sha256 ' + self.exe_sha))
        tree = os.path.join(ROOT, 'tree.sha256')
        if os.path.isfile(tree):   # the shipped tree (export_public.py); a developer tree has none
            bad = [rel for h, rel in (l.split('  ', 1) for l in open(tree, encoding='utf-8').read().split('\n') if l)
                   if not os.path.isfile(os.path.join(ROOT, rel)) or sha_file(os.path.join(ROOT, rel)) != h]
            if bad:
                # drop the launcher's sync marker of this copy, so the next start copies it again
                marker = os.path.join(os.path.dirname(ROOT), '.tree.sha256')
                if os.path.isfile(marker):
                    os.remove(marker)
                raise Fail('the source files are damaged or changed (%d files, first: %s); start reGranwich again to repair them, or reinstall it' % (len(bad), bad[0]))
        if self.sdl and not os.path.isfile(self.sdl):
            raise Fail('SDL3 is missing from the package (%s); download reGranwich again' % self.sdl)
        # Linux without the package's SDL3 and without an own linker: the system's cc links. curl: only when something is
        # downloaded (fetch). Nothing else of the system is used but Python (0.4.0 also asked for tar, cmake, pkg-config)
        if not WIN and not self.sdl and not self.own_cc() and not shutil.which('cc'):
            raise Fail('missing program: cc, a C compiler; install it%s, or use the AppImage, which needs none' % install_hint('cc'))

    def fetch(self):
        dl = os.path.join(self.cache, 'downloads')
        os.makedirs(dl, exist_ok=True)
        for name, t in self.fetched().items():
            target = os.path.join(dl, os.path.basename(t['url']))
            if os.path.exists(target) and sha_file(target) == t['sha256']:
                continue
            part = target + '.part'
            # an attempt that broke off goes on where it stopped; one that was whole but not yet renamed is taken, one that is too long is not
            if os.path.isfile(part) and os.path.getsize(part) >= t.get('size', 1 << 40):
                if sha_file(part) == t['sha256']:
                    os.replace(part, target)
                    continue
                os.remove(part)
            # Windows: always the launcher's own downloader (WinHTTP; launcher/src/net.rs), also where curl.exe exists, so every
            # Windows runs the same path (stock Wine and Windows before 10 have no curl.exe). curl: Linux,
            # and this script started by hand
            own = os.environ.get('REGRANWICH_FETCH') if WIN else None
            if not own and not shutil.which('curl'):
                if self.without_zig(name):
                    continue
                self.offline(dl, 'The program curl is missing, which downloads the tools%s.' % ('' if WIN else install_hint('curl')))
            cmd = [own, '--download', t['url'], part] if own else \
                ['curl', '-L', *CURL_HTTPS, '--fail', '--retry', '3', '-C', '-', '-s', '-S', '-o', part, t['url']]
            if not own:   # a dead connection is given up and tried again; for Zig sooner, there may be a way without it (without_zig)
                zig = name == 'zig-linux'
                cmd[1:1] = ['--connect-timeout', '15' if zig else '30', '--speed-limit', '1000', '--speed-time', '30' if zig else '60']
            code, err, resumed = self.download(cmd, part, t, name)
            if not code and sha_file(part) != t['sha256'] and resumed:   # pieced together wrongly: once more, all of it
                os.remove(part)
                code, err, resumed = self.download(cmd, part, t, name)
            if code:
                if self.without_zig(name):
                    continue
                self.offline(dl, '%s could not be downloaded. Check the internet connection, then try again: it goes on where it stopped. (%s)' % (os.path.basename(t['url']), err.rstrip('.') or 'exit %d' % code))
            if sha_file(part) != t['sha256']:
                os.remove(part)
                self.offline(dl, 'The download of %s does not match its checksum, so it is not used. Try again.' % os.path.basename(t['url']))
            os.replace(part, target)

    def download(self, cmd, part, t, name):
        """runs the downloader until it succeeds; a connection that breaks off is tried again after a while and goes on from where it stopped. (exit code, its message, went on from an earlier part)"""
        have = lambda: os.path.getsize(part) if os.path.exists(part) else 0
        resumed = False
        for pause in FETCH_PAUSES:
            for _ in range(pause):
                say('PROGRESS fetch %d %d %s' % (have(), t.get('size', 0), name))
                time.sleep(1)
            resumed = resumed or have() > 0
            p = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            while p.poll() is None:
                say('PROGRESS fetch %d %d %s' % (have(), t.get('size', 0), name))
                time.sleep(1)
            with p.stderr:
                err = p.stderr.read().decode(errors='replace').strip()[:200]
            if not p.returncode or shutil.disk_usage(os.path.dirname(part)).free < DISK_FULL:
                break
        return p.returncode, err, resumed

    def without_zig(self, name):
        """Zig could not be downloaded: the system's cc, when there is one, links the game instead (with the package's SDL3).
        Only for a failed download: a file with a wrong checksum stops the build"""
        if name != 'zig-linux' or not shutil.which('cc'):
            return False
        del self.tools[name]
        say('TOOL linker warn cc Zig could not be downloaded, so your system\'s C compiler links the game instead.')
        return True

    def offline(self, dl, why):
        """a download failed: list every pinned file still missing (MISSING lines and downloads/MISSING.txt: name,
        sha256, official URL), so the player can fetch them elsewhere and put them into the downloads folder, then stop"""
        if shutil.disk_usage(dl).free < DISK_FULL:
            raise Fail(why)   # no list of downloads to make by hand: the disk is full (main says so)
        rows = []
        for name, t in self.fetched().items():
            f = os.path.join(dl, os.path.basename(t['url']))
            if not (os.path.isfile(f) and sha_file(f) == t['sha256']):
                rows.append((os.path.basename(t['url']), t['sha256'], t['url']))
        with open(os.path.join(dl, 'MISSING.txt'), 'w', newline='\n', encoding='utf-8') as f:
            f.write('Put these files into this folder (%s), then build again. Each must match its sha256.\n\n' % dl)
            for r in rows:
                f.write('%s\n  sha256 %s\n  from   %s\n\n' % r)
        for r in rows:
            say('MISSING', *r)
        raise Fail('%s Without a connection: %s names the files to put beside it.' % (why, os.path.join(dl, 'MISSING.txt')))

    def unpacked(self, name, t):
        """is this tool still as it was unpacked: every file of the list written then, with its size?"""
        dest = os.path.join(self.cache, 'tools', name)
        try:
            with open(dest + '.files', encoding='utf-8') as f:
                rows = [l.split('\t') for l in f.read().split('\n') if l]
            return bool(rows) and all(os.path.getsize(os.path.join(dest, p)) == int(n) for n, p in rows)
        except (OSError, ValueError):
            return False

    def unpack(self):
        tools = self.fetched()
        for i, (name, t) in enumerate(tools.items()):
            if self.unpacked(name, t):
                continue
            if not os.path.isfile(os.path.join(self.cache, 'downloads', os.path.basename(t['url']))):
                self.fetch()
            say('PROGRESS unpack %d %d %s' % (i, len(tools), name))
            src = os.path.join(self.cache, 'downloads', os.path.basename(t['url']))
            dest = verbatim(os.path.join(self.cache, 'tools', name))
            rmtree_rw(dest, ignore_errors=True)
            os.makedirs(dest)
            if t['unpack'] == 'zip':
                with zipfile.ZipFile(src) as z:
                    for m in z.infolist():
                        if os.path.isabs(m.filename) or '..' in m.filename.replace('\\', '/').split('/'):
                            raise Fail('%s: unsafe path in the archive: %s' % (name, m.filename))
                        if left_out(m.filename, t):
                            continue
                        z.extract(m, dest)
                        mode = (m.external_attr >> 16) & 0o777
                        if mode & 0o111 and not WIN:
                            os.chmod(os.path.join(dest, m.filename), mode)
            elif t['unpack'] in ('tar.gz', 'tar.xz'):
                try:
                    tf = tarfile.open(src)
                except (tarfile.ReadError, tarfile.CompressionError) as e:   # e.g. a Python built without lzma
                    raise Fail('%s: this Python cannot unpack %s (%s)' % (name, os.path.basename(src), e))
                with tf:
                    try:
                        tf.extractall(dest, filter='data')
                    except TypeError:   # Python without extraction filters (before 3.12 / 3.11.4 / 3.10.12 / 3.9.17)
                        for m in tf.getmembers():
                            if os.path.isabs(m.name) or '..' in m.name.replace('\\', '/').split('/') or m.issym() and \
                                    (os.path.isabs(m.linkname) or '..' in m.linkname.split('/')) or m.islnk() or m.isdev():
                                raise Fail('%s: unsafe entry in the archive: %s' % (name, m.name))
                        tf.extractall(dest)
            else:
                shutil.copy(src, dest)
                os.chmod(os.path.join(dest, os.path.basename(src)), 0o755)
            with open(dest + '.files', 'w', newline='\n', encoding='utf-8') as f:
                for base, _, files in os.walk(dest):
                    for n in files:
                        p = os.path.join(base, n)
                        if not os.path.islink(p):
                            f.write('%d\t%s\n' % (os.path.getsize(p), os.path.relpath(p, dest)))

    def rustup(self):
        init = os.path.join(self.root('rustup-windows' if WIN else 'rustup-linux'), 'rustup-init' + EXT)
        with Watch('rust', lambda t: None):
            self.rustup_run(init)

    def rustup_run(self, init):
        self.run([init, '-y', '--no-modify-path', '--default-toolchain', 'none', '--profile', 'minimal'], 'rust')
        rustup = os.path.join(self.cache, 'cargo', 'bin', 'rustup' + EXT)
        self.run([rustup, 'toolchain', 'install', self.toolchain, '--profile', 'minimal', '--no-self-update'], 'rust')   # rustup stays the pinned one
        if not WIN:
            self.run([rustup, 'component', 'add', 'llvm-tools', '--toolchain', self.toolchain], 'rust')

    def decomp(self):
        """the decompile lives in the cache (next to its stage record), not beside the source tree"""
        return os.path.join(self.cache, 'decomp')

    def drop_decompile(self):
        """a decompile that did not generate the reference sources: its record and folder go, the next run makes a new one"""
        for k in ('decompile', 'gen'):
            self.state.pop(k, None)
        self.save()
        rmtree_rw(self.decomp(), ignore_errors=True)

    def decompile(self):
        """one fresh decompile; whether it is usable is decided by the generated sources (gen)"""
        # a slow PC can need longer for a function than the first limit: again with more time, and a Retry starts with the longest.
        # Until every function is decompiled the stage is not recorded as done
        limits = DECOMPILE_SECONDS[-1:] if self.state.get('decompile_slow') else DECOMPILE_SECONDS[:-1]
        low, t0 = 0.0, time.time()
        for i, limit in enumerate(limits):
            rmtree_rw(self.decomp(), ignore_errors=True)
            jdk = 'jdk-windows' if WIN else 'jdk-linux'
            with Watch('decompile', decompile_share(Tail(os.path.join(self.logs, 'decompile.log')), self.decomp()), self.again or i > 0, low) as w:
                r = self.run([sys.executable, 'tools/decompile/decompile_all.py', '--ghidra', self.root('ghidra'), '--exe', self.exe, '--java', self.root(jdk),
                              '--memory', '4G', '--out', self.decomp(), '--limit', str(limit), '--edition', self.ed()], 'decompile', ROOT, ok=(6,))
            low = w.best
            if r != 6:
                self.seconds('decompile', time.time() - t0)
                break
            self.state['decompile_slow'] = True
            self.save()
            if i + 1 == len(limits):
                raise Fail('the decompiler could not finish every function within %d minutes each. Close other programs and try again: '
                           '%s %d minutes (log: %s)' % (limit // 60, 'this was the longest limit,' if limit == DECOMPILE_SECONDS[-1] else 'the next try allows', DECOMPILE_SECONDS[-1] // 60, os.path.join(self.logs, 'decompile.log')))

    def seconds(self, stage, new=None):
        """how long a step took on this PC the last time (0: not known): only for what Watch expects"""
        t = self.state.get('seconds')
        t = t if isinstance(t, dict) else {}
        if new is not None:
            self.state['seconds'] = dict(t, **{stage: round(new, 1)})
        v = t.get(stage, 0)
        return v if isinstance(v, (int, float)) and v > 0 else 0

    def gen(self):
        e = self.env()
        rust = self.own_rust()
        if WIN and not os.environ.get('C2RS_OBJDUMP'):   # by its LLVM name: the translator reads the listing accordingly
            os.environ['C2RS_OBJDUMP'] = os.path.join(self.root('llvm-mingw'), 'bin', 'llvm-objdump.exe')
        elif not os.environ.get('C2RS_OBJDUMP'):
            od = os.path.join(rust, 'lib', 'rustlib', HOST, 'bin', 'llvm-objdump') if rust else \
                os.path.join(e['RUSTUP_HOME'], 'toolchains', self.toolchain, 'lib', 'rustlib', HOST, 'bin', 'llvm-objdump')
            if not rust or os.path.isfile(od):   # own Rust without llvm-tools: gen_game.py picks the system objdump
                os.environ['C2RS_OBJDUMP'] = od
        with Watch('gen', gen_share(Tail(os.path.join(self.logs, 'gen.log'))), self.again):
            r = self.run([sys.executable, 'tools/release/gen_game.py', '--work', self.decomp(), '--jobs', str(self.a.jobs)], 'gen', ROOT, ok=(3,))
        last = ([l for l in open(os.path.join(self.logs, 'gen.log'), encoding='utf-8', errors='replace').read().split('\n') if l.strip()] or [''])[-1]
        if r == 3:
            raise DecompileDiffers('generated sources: %s' % last)
        if not gen_matches(self.manifest()):
            raise Fail('generated sources: %s' % last)
        self.build_id = self.state['build_id'] = sha_file(self.manifest())[:16]

    def cargo(self):
        if self.sdl:   # the folder the linker finds SDL3 in, under both of its names
            d = os.path.join(self.cache, 'sdl')
            rmtree_rw(d, ignore_errors=True)
            os.makedirs(d)
            for n in (SDL_LIB, 'libSDL3.so'):
                shutil.copyfile(self.sdl, os.path.join(d, n))
        rust = self.own_rust()
        cargo = os.path.join(rust or os.path.join(self.cache, 'cargo'), 'bin', 'cargo' + EXT)
        feat = cargo_flags()
        tc = [] if rust else ['+' + self.toolchain]
        # fetch first (download errors surface here); the build stays --locked but not --offline: an offline Windows
        # build with the sdl3 source feature did not find the `cc` crate in the index cache
        port = os.path.join(ROOT, 'port')
        update = os.path.isdir(os.path.join(self.target_dir(), 'release', 'build'))
        # a first compile takes about as long as the decompile before it, an update somewhat more than half of the last one
        expected = update and 0.6 * self.seconds('cargo') or self.seconds('decompile') or 200
        t0 = time.time()
        with Watch('cargo', cargo_share(Tail(os.path.join(self.logs, 'cargo.log')), expected, lambda: self.sim_done(t0)), self.again):
            self.cargo_run(cargo, tc, feat, port)
        if not update:
            self.seconds('cargo', time.time() - t0)

    def sim_done(self, t0):
        """has cargo finished the game's code itself (the library of the crate sim) since `t0`?"""
        for r, _, fs in os.walk(os.path.join(self.target_dir(), 'release', 'build', 'sim')):
            if any(f.startswith('libsim') and f.endswith('.rlib') and os.path.getmtime(os.path.join(r, f)) > t0 for f in fs):
                return True
        return False

    def cargo_run(self, cargo, tc, feat, port):
        self.run([cargo] + tc + ['fetch', '--locked', '--target', HOST], 'cargo', port)   # not the packages of every other system
        self.run([cargo] + tc + ['build', '--release', '--locked', '-p', 'render', '--example', 'native_run'] + feat, 'cargo', port)
        self.run([cargo] + tc + ['build', '--release', '--locked', '-p', 'regranwich-import', '--bin', 'regranwich-gamedata'], 'cargo', port)

    def install(self):
        rel = os.path.join(self.target_dir(), 'release')
        # the tables, start values and texts the game reads instead of the original program: a file of our own, without its machine code (port/import/src/gamedata.rs)
        self.run([os.path.join(rel, 'regranwich-gamedata' + EXT), self.exe, self.out], 'install')
        for src, name in ((os.path.join(rel, 'examples', 'native_run' + EXT), 'regranwich-game' + EXT),):
            dst = os.path.join(self.out, name)
            shutil.copy2(src, dst + '.new')
            os.replace(dst + '.new', dst)
        if self.sdl:   # beside the game (its rpath): the AppImage's own copy is gone when the game starts without it
            os.makedirs(os.path.join(self.out, 'lib'), exist_ok=True)
            dst = os.path.join(self.out, 'lib', SDL_LIB)
            shutil.copyfile(self.sdl, dst + '.new')
            os.replace(dst + '.new', dst)
        # the source this game was built from (the package's tree manifest): the launcher rebuilds when its source differs
        tree = os.path.join(ROOT, 'tree.sha256')
        write_whole(os.path.join(self.out, 'source-id.txt'), (sha_file(tree) if os.path.isfile(tree) else '') + '\n')
        write_whole(os.path.join(self.out, 'build-id.txt'), self.build_id + '\n')   # last: the install is complete

    def cleanup(self):
        if self.a.delete_cache:   # cache folders only: the player's own tools are never touched
            for d in ('tools', 'downloads', 'rustup', 'cargo', 'target', 'sdl', 'zig-cache'):
                rmtree_rw(os.path.join(self.cache, d), ignore_errors=True)
            rmtree_rw(self.target_dir(), ignore_errors=True)
            self.state = {'build_id': self.build_id}
            self.save()

    def main(self):
        only = set(self.a.only or [])
        on = lambda n: not only or n in only
        tool_shas = sorted(t['sha256'] for t in self.tools.values())
        self.staged('preflight', None, self.preflight)
        k_tools = key_of('tools', tool_shas)
        k_dec_tools = k_tools
        if self.own:
            k_tools = self.tools_key()
            k_dec_tools = key_of('decompile-tools', self.tool_id('ghidra'), self.tool_id('java'))
        # a file of the tools that is gone (a virus scanner, a clean-up program) has its stage done again, instead of failing the same way at every try
        dl = lambda t: os.path.join(self.cache, 'downloads', os.path.basename(t['url']))
        have_tools = lambda: all(self.unpacked(n, t) for n, t in self.fetched().items())
        if on('fetch'): self.staged('fetch', k_tools, self.fetch, lambda: have_tools() or all(os.path.isfile(dl(t)) for t in self.fetched().values()))
        if on('unpack'): self.staged('unpack', k_tools, self.unpack, have_tools)
        k_rust = key_of('rust', self.toolchain, k_tools)
        if self.own_rust():
            k_rust = key_of('rust', self.tool_id('rust'))
            if on('rust'): say('STAGE', 'rust', 'skip')
        elif on('rust'):
            bins = [os.path.join(self.cache, 'cargo', 'bin', 'cargo' + EXT)] + [os.path.join(self.cache, 'rustup', 'toolchains', self.toolchain, 'bin', x + EXT) for x in ('cargo', 'rustc')]
            self.staged('rust', k_rust, self.rustup, lambda: all(os.path.isfile(b) for b in bins))
        scripts = sorted((os.path.relpath(os.path.join(r, f), ROOT).replace(os.sep, '/'), sha_file(os.path.join(r, f)))
                         for d in (('tools', 'decompile'), ('tools', 'tables'), ('shared', 'a2m-tools', 'decompile')) for r, ds, fs in os.walk(os.path.join(ROOT, *d))
                         for f in fs if f.endswith(('.java', '.txt', '.tsv', '.py')) and '__pycache__' not in r)
        if not scripts:
            raise Fail('the source tree has no decompile scripts')
        manifest = self.manifest()
        self.bring_gen(manifest)
        if on('decompile') and on('gen') and gen_matches(manifest):
            # the generated sources on disk already are this version's (an update that does not change them, decided
            # 2026-12-01): no decompile, no generation
            say('STAGE', 'decompile', 'skip')
            say('STAGE', 'gen', 'skip')
            self.build_id = hashlib.sha256(open(manifest, 'rb').read()).hexdigest()[:16]
            self.state['build_id'] = self.build_id
            self.save()
        else:
            k_dec = key_of('decompile', self.exe_sha, k_dec_tools, scripts, sha_file(os.path.join(ROOT, 'tools', 'release', 'ghidra_run.py')), *(sha_file(os.path.join(ROOT, 'tools', 'game', f)) for f in ('edition_map.py', 'usa_map.tsv') if self.ed() == 'usa'))
            have_dec = lambda: all(os.path.isdir(os.path.join(self.decomp(), d)) for d in ('dectree', 'dec3n'))
            if on('decompile'): self.staged('decompile', k_dec, self.decompile, have_dec)
            k_gen = key_of('gen', k_dec, sha_file(manifest))
            have_gen = lambda: gen_matches(manifest)
            if on('gen'):
                # the generated sources are the check (the edition's gen manifest): Ghidra's analysis can vary between
                # runs and machines, gen absorbs the known variants, anything else differs there. A decompile whose
                # generation does not match is dropped and made again from scratch, up to 3 attempts (hotfix 0.2.4)
                tried, last = [], None
                for attempt in range(1, 4):
                    try:
                        self.staged('gen', k_gen, self.gen, have_gen)
                        break
                    except DecompileDiffers as e:   # a failure the decompile did not cause stops at once (no retry)
                        tried.append('attempt %d: %s' % (attempt, e))
                        say('PROGRESS gen 0 0 %s' % tried[-1])
                        self.again = True
                        now = tree_id(self.decomp()); same = now == last; last = now   # the same result twice: no chance variation, a third is no use
                        self.drop_decompile()
                        if not on('decompile') or attempt == 3 or same:
                            raise Fail('the generated sources differ from the release in %d attempts; please report it '
                                       '(logs: %s)\n%s' % (attempt, self.logs, '\n'.join(tried)))
                        self.staged('decompile', k_dec, self.decompile, have_dec)
        self.keep_gen(manifest)
        # cargo follows what it compiles: the generated sources (their manifest) and the port's own sources; cargo itself
        # then recompiles only the crates whose files changed (the source sync keeps unchanged files' times)
        k_cargo = key_of('cargo', sha_file(manifest), k_rust, sha_file(os.path.join(ROOT, 'port', 'Cargo.lock')), ' '.join(cargo_flags()), source_key(), *self.link_id())
        built = os.path.join(self.target_dir(), 'release', 'examples', 'native_run' + EXT)
        if on('cargo'): self.staged('cargo', k_cargo, self.cargo, lambda: os.path.isfile(built) and os.path.isfile(os.path.join(self.target_dir(), 'release', 'regranwich-gamedata' + EXT)))
        if on('install'): self.staged('install', None, self.install)
        if self.state.pop('decompile_slow', None):   # done: a later build starts with the short limit again
            self.save()
        self.staged('cleanup', None, self.cleanup)
        say('BUILD', self.build_id)


def end_with_launcher():
    """--with-launcher: the launcher keeps our input open; when it is gone (closed, killed, Ctrl-C) the build stops with everything it started"""
    fd = os.dup(0)   # our own copy; the programs started from here get an empty input (on Windows they would hang on a pipe another thread reads)
    null = os.open(os.devnull, os.O_RDONLY)
    os.dup2(null, 0)
    os.close(null)

    def watch():
        try:
            while os.read(fd, 64):
                pass
        except OSError:
            pass
        if WIN:
            subprocess.run([os.path.join(os.environ.get('SystemRoot', 'C:\\Windows'), 'System32', 'taskkill.exe'), '/T', '/F', '/PID', str(os.getpid())],
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        elif os.getpgrp() == os.getpid():   # the launcher gives the build a group of its own
            os.killpg(0, signal.SIGTERM)
        os._exit(1)
    threading.Thread(target=watch, daemon=True).start()


def lock_cache(cache):
    """one build at a time in a cache folder, also when the launcher that started the other one is gone"""
    os.makedirs(cache, exist_ok=True)
    f = open(os.path.join(cache, 'build.lock'), 'a+b')
    try:
        if WIN:
            import msvcrt
            f.seek(0)
            msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError as e:
        if e.errno in (errno.EAGAIN, errno.EACCES, errno.EDEADLK):
            f.close()
            raise Fail('another build is still running in this folder; wait until it has ended and try again')
        print('build.lock: %s; going on without it' % e, file=sys.stderr)   # a file system without locks
    return f


def main():
    # the launcher reads this output as UTF-8 (a piped Windows stdout is the ANSI code page)
    for s in (sys.stdout, sys.stderr):
        try:
            s.reconfigure(encoding='utf-8', errors='replace')
        except (AttributeError, ValueError):
            pass
    os.environ['PYTHONUTF8'] = '1'   # the Pythons started from here read and write UTF-8 (Windows: else the old code page)
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--exe')
    ap.add_argument('--cache')
    ap.add_argument('--out')
    ap.add_argument('--delete-cache', action='store_true')
    ap.add_argument('--jobs', type=int, default=os.cpu_count() or 1)
    ap.add_argument('--only', nargs='*')
    ap.add_argument('--tool', action='append', metavar='NAME=DIR', help='use your own tool folder instead of the pinned download')
    ap.add_argument('--sdl', metavar='FILE', help="Linux: the package's own libSDL3.so.0; the game is then linked by the pinned Zig")
    ap.add_argument('--with-launcher', action='store_true', help='stop when the standard input is closed')
    ap.add_argument('--check-tools', action='store_true', help='check the --tool folders (TOOL lines) and exit')
    a = ap.parse_args()
    if a.check_tools:   # the launcher's "Test" button: no build, nothing written
        try:
            own = own_tools.parse(a.tool, os.environ, OS)
        except ValueError as e:
            say('ERROR', e)
            sys.exit(1)
        for r in own_tools.check_all(own, pins(json.load(open(os.path.join(ROOT, 'tools', 'release', 'build_tools.json')))), OS):
            say(r.line())
        return
    if not (a.exe and a.cache and a.out):
        ap.error('--exe, --cache and --out are required')
    if a.with_launcher:
        end_with_launcher()
    low = None
    try:
        lock = lock_cache(a.cache)   # held until this program ends
        b = Build(a)
        low = LowDisk(b.cache, b.out)
        b.main()
    except Fail as e:
        say('ERROR', low and not str(e).startswith('not enough free disk space') and low.full(e, b.cache) or e)
        sys.exit(1)
    except Exception as e:   # anything else: the launcher shows the ERROR line; the traceback goes to the log folder
        import traceback
        if low and low.full(e, b.cache):
            say('ERROR', low.full(e, b.cache))
            sys.exit(1)
        log = os.path.join(a.cache, 'logs', 'driver-error.log')
        try:
            os.makedirs(os.path.dirname(log), exist_ok=True)
            with open(log, 'w', newline='\n', encoding='utf-8') as f:
                traceback.print_exc(file=f)
        except OSError:
            log = '(could not be written)'
        say('ERROR', '%s: %s (details: %s)' % (type(e).__name__, e, log))
        sys.exit(1)


if __name__ == '__main__':
    main()
