#!/usr/bin/env python3
"""package.py <version> <out folder> linux --zig DIR --sdl libSDL3.so.0 --runtime FILE | windows

The release file of one system: the launcher, its licences and, under source/, the public tree a player's build works from. No game code and nothing of the game.
Everything comes from the public tree made here (export_public.py, collect_shared.py), so the launcher in the package is built from what is in the package.
Linux: linked by the pinned Zig for the C library version of build_game.py, with the package's own SDL3 (build_sdl.sh), as one AppImage on the pinned type 2
runtime (https://github.com/AppImage/type2-runtime, release 20251108, runtime-x86_64). Windows: one zip, cross-built with mingw-w64.
Downloads nothing; stops at the first check that fails."""
import argparse, json, os, re, shutil, subprocess, sys, tempfile, zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, HERE)
import build_game
RUNTIME_SHA256 = '2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d'
DOCS = ['README.md', 'CHANGELOG.md', 'LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE', 'LICENSES-RUST.txt', 'LICENSES-SDL3-ZIG.txt']
LINUX_DOCS = ['LICENSES-APPIMAGE.txt']
WIN_FOLDER = 'reGranwich'   # without the version: a new zip unpacked over the old folder keeps the saves, the disc's files and the build beside the launcher
WIN_TARGET = 'x86_64-pc-windows-gnu'
PORTABLE = '''reGranwich runs portable while this file is here: the build, the game, saves and settings are kept in the regranwich-data folder next to the launcher, and no
Start menu or app menu entry is made. Delete this file to keep them in your user folder instead (%APPDATA%\\regranwich on Windows, ~/.local/share/regranwich on Linux).
'''


class Fail(Exception):
    pass


def run(*cmd, **kw):
    r = subprocess.run(cmd, **kw)
    if r.returncode:
        raise Fail('%s ended with %d' % (' '.join(map(str, cmd[:3])), r.returncode))
    return r


def output(*cmd):
    return run(*cmd, capture_output=True, text=True, errors='replace').stdout


def local_paths(data):
    """folders of a builder's PC named in a program"""
    pat = re.compile(rb'(/(?:home|mnt|media|run/media)/[^/\x00]{1,64}/|/root/|[A-Za-z]:[\\/][Uu][Ss][Ee][Rr][Ss][\\/][^\\/\x00]{1,64}[\\/])')
    return sorted({m.group(0).decode('latin-1') for m in pat.finditer(data)})


def check_paths(path):
    leaks = local_paths(open(path, 'rb').read())
    if leaks:
        raise Fail('%s names folders of this PC: %s' % (os.path.basename(path), leaks[:3]))


def public_tree(dest):
    """the public repository's content; a package takes it without docs/ (the README's picture)"""
    run(sys.executable, os.path.join(HERE, 'export_public.py'), dest)
    run(sys.executable, os.path.join(HERE, 'collect_shared.py'), dest)
    if os.path.isdir(os.path.join(dest, 'port', 'sim', 'src', 'gen')):
        raise Fail('generated game code in the public tree')
    for f in DOCS + LINUX_DOCS + ['tree.sha256']:
        if not os.path.isfile(os.path.join(dest, f)):
            raise Fail('%s is missing in the public tree' % f)


def cargo_env(tree):
    home = os.path.expanduser('~')
    # the later mapping wins: the home folder first, the more precise ones after it
    maps = [(home, 'home'), (os.environ.get('CARGO_HOME', home + '/.cargo'), 'cargo'), (os.environ.get('RUSTUP_HOME', home + '/.rustup'), 'rustup'), (tree, 'regranwich')]
    return dict(os.environ, RUSTFLAGS=' '.join('--remap-path-prefix=%s=%s' % m for m in maps))


def launcher(tree, env, *more):
    td = tempfile.mkdtemp(prefix='target-', dir=os.path.dirname(tree))
    run('cargo', 'build', '--release', '--locked', '--manifest-path', os.path.join(tree, 'port', 'Cargo.toml'), '-p', 'regranwich-launcher', *more, env=dict(env, CARGO_TARGET_DIR=td))
    return td


def linux_launcher(tree, zig, sdl, work, version):
    pin = json.load(open(os.path.join(HERE, 'build_tools.json')))['tools']['zig-linux']['version']
    if output(os.path.join(zig, 'zig'), 'version').strip() != pin:
        raise Fail('%s is not the pinned Zig %s' % (zig, pin))
    lib = os.path.join(work, 'sdl')
    os.makedirs(lib)
    shutil.copy2(sdl, os.path.join(lib, 'libSDL3.so.0'))
    os.symlink('libSDL3.so.0', os.path.join(lib, 'libSDL3.so'))
    cc = os.path.join(work, 'zcc')
    with open(cc, 'w', newline='\n') as f:
        f.write('#!/bin/sh\nexec "%s" cc -target x86_64-linux-gnu.%s "$@"\n' % (os.path.join(zig, 'zig'), build_game.GLIBC))
    os.chmod(cc, 0o755)
    env = cargo_env(tree)
    env.update(CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=cc, SDL3_NO_PKG_CONFIG='1', ZIG_GLOBAL_CACHE_DIR=os.path.join(work, 'zig-cache'), ZIG_LOCAL_CACHE_DIR=os.path.join(work, 'zig-cache'),
               REGRANWICH_VERSION=version, RUSTFLAGS=env['RUSTFLAGS'] + ' -Lnative=%s -Clink-arg=-Wl,-rpath,$ORIGIN/lib' % lib)
    exe = os.path.join(launcher(tree, env), 'release', 'regranwich')
    run(os.path.join(HERE, 'check_elf.sh'), exe, sdl)
    if '$ORIGIN/lib' not in output('objdump', '-p', exe):
        raise Fail('the launcher does not look for its libraries in lib/')
    return exe


def check_windows(exe, version):
    p = output('x86_64-w64-mingw32-objdump', '-p', exe)
    dlls = {d.lower() for d in re.findall(r'^\s*DLL Name: (\S+)', p, re.M)}
    own = [d for d in dlls if re.match(r'vcruntime|msvcp|sdl3|libgcc|libwinpthread|libstdc', d)]
    if not dlls or own:
        raise Fail('the Windows launcher needs %s' % (own or 'nothing: no import table read'))
    if not re.search(r'^Subsystem.*\(Windows GUI\)', p, re.M):
        raise Fail('the Windows launcher would open a console window')
    data, key = open(exe, 'rb').read(), 'ProductVersion'.encode('utf-16-le')
    i = data.find(key) + len(key)
    if key not in data or not data[i:i + 80].lstrip(b'\0').startswith((version + '\0').encode('utf-16-le')):
        raise Fail('the Windows launcher does not name version %s' % version)


def windows_launcher(tree, version):
    if not shutil.which('x86_64-w64-mingw32-windres'):
        raise Fail('x86_64-w64-mingw32-windres is missing')
    env = dict(cargo_env(tree), REGRANWICH_VERSION=version, WINDRES='x86_64-w64-mingw32-windres')
    exe = os.path.join(launcher(tree, env, '--target', WIN_TARGET, '--features', 'static'), WIN_TARGET, 'release', 'regranwich.exe')
    check_windows(exe, version)
    return exe


def assemble(folder, tree, exe, sdl):
    os.makedirs(folder)
    shutil.copy2(exe, folder)
    if sdl:
        os.makedirs(os.path.join(folder, 'lib'))
        shutil.copy2(sdl, os.path.join(folder, 'lib', 'libSDL3.so.0'))
    for f in DOCS + (LINUX_DOCS if sdl else []):
        shutil.copy2(os.path.join(tree, f), folder)
    if not sdl:   # Windows; beside an AppImage the player can put an empty portable.txt
        with open(os.path.join(folder, 'portable.txt'), 'w', newline='\n') as f:
            f.write(PORTABLE)
    shutil.copytree(tree, os.path.join(folder, 'source', 'regranwich'))
    if os.path.isdir(os.path.join(tree, 'port', 'target')):
        raise Fail('build output in the package')


def appimage(folder, runtime, out):
    with open(os.path.join(folder, 'AppRun'), 'w', newline='\n') as f:
        f.write('#!/bin/sh\nHERE="$(dirname "$(readlink -f "$0")")"\nexec "$HERE/regranwich" "$@"\n')
    os.chmod(os.path.join(folder, 'AppRun'), 0o755)
    with open(os.path.join(folder, 'regranwich.desktop'), 'w', newline='\n') as f:
        f.write('[Desktop Entry]\nType=Application\nName=reGranwich\nComment=Bugs Bunny & Taz: Time Busters, built from your own copy\nExec=regranwich\nIcon=regranwich\nCategories=Game;\nTerminal=false\n')
    icon = os.path.join(folder, 'source', 'regranwich', 'port', 'launcher', 'assets', 'regranwich.png')
    for n in ('regranwich.png', '.DirIcon'):
        shutil.copy2(icon, os.path.join(folder, n))
    fs = folder + '.sqfs'
    run('mksquashfs', folder, fs, '-root-owned', '-noappend', '-comp', 'zstd', '-Xcompression-level', '19', '-b', '1M', '-no-xattrs', '-quiet', '-no-progress')
    with open(out, 'wb') as f:
        for p in (runtime, fs):
            with open(p, 'rb') as g:
                shutil.copyfileobj(g, f)
    os.chmod(out, 0o755)


def winzip(folder, out):
    name = os.path.basename(folder)
    with zipfile.ZipFile(out, 'w', zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for base, dirs, files in os.walk(folder):
            dirs.sort()
            for n in sorted(files):
                p = os.path.join(base, n)
                z.write(p, name + '/' + os.path.relpath(p, folder).replace(os.sep, '/'))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('version')
    ap.add_argument('out')
    ap.add_argument('system', choices=['linux', 'windows'])
    for o in ('--zig', '--sdl', '--runtime'):
        ap.add_argument(o)
    a = ap.parse_args()
    linux = a.system == 'linux'
    if linux and not (a.zig and a.sdl and a.runtime):
        ap.error('linux needs --zig, --sdl and --runtime')
    for f in [os.path.join(a.zig, 'zig'), a.sdl, a.runtime] if linux else []:
        if not os.path.isfile(f):
            ap.error('%s is not there' % f)
    if not re.fullmatch(r'\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?', a.version):
        ap.error('the version is not like 0.1.0 or 0.1.0-test')
    os.makedirs(a.out, exist_ok=True)
    out = os.path.join(os.path.realpath(a.out), 'regranwich-%s-%s' % (a.version, 'x86_64.AppImage' if linux else 'windows-x64.zip'))
    if os.path.exists(out):
        ap.error('%s is already there' % out)
    try:
        run(sys.executable, os.path.join(ROOT, 'tools', 'game', 'crate_licences.py'), '--check')
        with tempfile.TemporaryDirectory(prefix='package-', dir=a.out) as w:
            w = os.path.realpath(w)
            if linux and build_game.sha_file(a.runtime) != RUNTIME_SHA256:
                raise Fail('%s is not the pinned AppImage runtime' % a.runtime)
            tree = os.path.join(w, 'tree')
            public_tree(tree)
            shutil.rmtree(os.path.join(tree, 'docs'))
            before = build_game.sha_file(os.path.join(tree, 'port', 'Cargo.lock'))
            exe = linux_launcher(tree, os.path.realpath(a.zig), os.path.realpath(a.sdl), w, a.version) if linux else windows_launcher(tree, a.version)
            if build_game.sha_file(os.path.join(tree, 'port', 'Cargo.lock')) != before:
                raise Fail('Cargo.lock changed during the build')
            for p in [exe] + ([a.sdl] if linux else []):
                check_paths(p)
            folder = os.path.join(w, 'regranwich-%s' % a.version if linux else WIN_FOLDER)
            assemble(folder, tree, exe, a.sdl)
            (appimage(folder, os.path.realpath(a.runtime), out) if linux else winzip(folder, out))
    except Fail as e:
        print('package: FAILED: %s' % e, file=sys.stderr)
        return 1
    print('package: %s, %d bytes, sha256 %s' % (out, os.path.getsize(out), build_game.sha_file(out)))
    return 0


if __name__ == '__main__':
    sys.exit(main())
