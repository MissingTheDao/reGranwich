#!/usr/bin/env python3
"""collect_shared.py <exported tree>: puts the shared crates this port builds with into <tree>/shared/<crate>, taken from the commits pinned in
tools/release/shared_pins.tsv, and points every Cargo.toml of the tree there, so the tree builds without any neighbouring folder. Each copy has a VENDORED
file (origin, commit, licence, sha256 of its files). Findings of the release scan end with exit 1. Local; publishes nothing.
  collect_shared.py --check <tree>   fails when a copy, its file list or its VENDORED file differs from what the pinned commit gives
  collect_shared.py --pins           fails when a crate this checkout builds with is not at its pinned commit
Run after export_public.py."""
import hashlib, os, re, shutil, subprocess, sys, tempfile
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import export_public as ep

BASE = os.environ.get('SHARED_BASE', os.path.dirname(ep.ROOT))   # the folder with the neighbouring checkouts
PATH = re.compile(r'path = "((?:\.\./)+)((?:a2m-engine/crates/)?[\w-]+)"')
PINS = os.path.join(ep.ROOT, 'tools/release/shared_pins.tsv')
# the translator reads the decompiler's dialect, so its keywords and name patterns are in there by design; the sister port is a public project
DIALECT = ('shared/a2m-tools/translate/c2rs.py',)
SISTER = re.compile('re[n]owhere|lo[s]t ?in ?time', re.I)
SKIP = ('tests/', 'examples/', 'benches/', '.gitignore')


def name(src):
    return re.sub(r'-regranwich$', '', os.path.basename(src))


def git(d, *a):
    return subprocess.run(['git', '-C', d, *a], capture_output=True, text=True, check=True).stdout


def pins():
    """crates and single sources: source in SHARED_BASE -> (commit, licence); generator tools: source -> (commit, licence, place in the tree)"""
    rows = [l.rstrip('\n').split('\t') for l in open(PINS, encoding='utf-8') if l.strip() and not l.startswith('#')]
    if not rows:
        sys.exit('no pinned commits in ' + PINS)
    return {r[0]: (r[1], r[2]) for r in rows if len(r) == 3}, {r[0]: (r[1], r[2], r[3]) for r in rows if len(r) == 4}


def at(src, commit):
    """the repository of a pinned source, its path in there, and its files at the commit"""
    d = os.path.join(BASE, src) if os.path.isdir(os.path.join(BASE, src)) else os.path.dirname(os.path.join(BASE, src))
    top = git(d, 'rev-parse', '--show-toplevel').strip()
    sub = os.path.relpath(os.path.realpath(os.path.join(BASE, src)), os.path.realpath(top))
    sub = '' if sub == '.' else sub
    return top, sub, git(top, 'ls-tree', '-r', '--name-only', commit, '--', sub or '.').splitlines()


def blob(top, commit, path):
    return subprocess.run(['git', '-C', top, 'show', '%s:%s' % (commit, path)], capture_output=True, check=True).stdout


CHANGED = 'Cargo.toml only (paths of the neighbouring crates, entries of tests and examples that are not copied)'


def vendored(dst, src, commit, licence, files, changed=CHANGED):
    sums = ''.join('%s  %s\n' % (hashlib.sha256(open(os.path.join(dst, f), 'rb').read()).hexdigest(), f) for f in sorted(files))
    open(os.path.join(dst, 'VENDORED'), 'w', encoding='utf-8', newline='\n').write(
        '# copy of %s, commit %s; fixes go there first, then the copy is renewed (tools/release/collect_shared.py)\n'
        '# changed in the copy: %s\n'
        '# licence: %s; files and sha256 (sha256sum -c VENDORED, comment lines ignored):\n%s' % (src, commit, changed, licence, sums))


def rewrite(toml, root, todo):
    """neighbour paths (they leave the tree) -> <root>/shared/<crate>; paths that stay inside the tree are left alone"""
    here, text = os.path.dirname(toml), open(toml, encoding='utf-8').read()
    def one(m):
        src = m.group(2)
        if not (src.startswith('a2m-') or src.startswith('retro-')):
            return m.group(0)
        if src.startswith('a2m-') and '/' not in src:   # one a2m crate naming its sibling
            src = 'a2m-engine/crates/' + src
        todo.append(src)
        return 'path = "%s"' % os.path.relpath(os.path.join(root, 'shared', name(src)), here)
    open(toml, 'w', encoding='utf-8', newline='\n').write(PATH.sub(one, text))


def drop_absent(toml):
    """[[example]], [[test]] and [[bench]] entries whose file was not copied: cargo refuses the whole manifest otherwise"""
    here, text = os.path.dirname(toml), open(toml, encoding='utf-8').read()
    def one(m):
        kind, body = m.group(1), m.group(2)
        path = re.search(r'^path = "([^"]+)"', body, re.M)
        n = re.search(r'^name = "([^"]+)"', body, re.M).group(1)
        dirs = {'example': 'examples', 'test': 'tests', 'bench': 'benches'}[kind]
        there = [path.group(1)] if path else ['%s/%s.rs' % (dirs, n), '%s/%s/main.rs' % (dirs, n)]
        return m.group(0) if any(os.path.isfile(os.path.join(here, t)) for t in there) else ''
    open(toml, 'w', encoding='utf-8', newline='\n').write(re.sub(r'^\[\[(example|test|bench)\]\]\n((?:(?!\[).*\n?)*)', one, text, flags=re.M))


def single_files(rs, root, pin, singles):
    """a source file taken out of a neighbouring checkout by #[path]: copied to shared/files/"""
    text = open(rs, encoding='utf-8').read()
    def one(m):
        src, dst = m.group(1), os.path.join(root, 'shared/files', os.path.basename(m.group(1)))
        if src not in pin:
            sys.exit('%s has no pinned commit' % src)
        top, sub, _ = at(src, pin[src][0])
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        if os.path.basename(src) in [os.path.basename(x) for x in singles if x != src]:
            sys.exit('two sources for %s' % dst)
        open(dst, 'wb').write(blob(top, pin[src][0], sub)); singles.add(src)
        return '#[path = "%s"]' % os.path.relpath(dst, os.path.dirname(rs))
    new = re.sub(r'#\[path = "(?:\.\./)+(a2m-engine/[^"]+)"\]', one, text)
    if new != text:
        open(rs, 'w', encoding='utf-8', newline='\n').write(new)


def collect(root):
    """returns the copied files; every one comes from its pinned commit"""
    (pin, tool), todo, done, files, singles = pins(), [], {}, [], set()
    for d, _, fs in os.walk(os.path.join(root, 'port')):
        if 'Cargo.toml' in fs:
            rewrite(os.path.join(d, 'Cargo.toml'), root, todo)
            drop_absent(os.path.join(d, 'Cargo.toml'))
        for f in fs:
            if f.endswith('.rs'):
                single_files(os.path.join(d, f), root, pin, singles)
    if not todo:
        sys.exit('no neighbour path in any Cargo.toml: nothing collected')
    while todo:
        src = todo.pop()
        if src in done:
            continue
        if src not in pin:
            sys.exit('%s has no pinned commit' % src)
        dst = os.path.join(root, 'shared', name(src))
        if os.path.exists(dst):
            sys.exit('two sources for shared/%s' % name(src))
        (commit, licence), done[src] = pin[src], 1
        top, sub, all_files = at(src, commit)
        keep = [f[len(sub) + 1:] if sub else f for f in all_files]
        keep = [f for f in keep if not f.startswith(SKIP) and f != 'Cargo.lock']
        if 'Cargo.toml' not in keep:
            sys.exit('%s has no Cargo.toml at %s' % (src, commit))
        for f in keep:
            os.makedirs(os.path.dirname(os.path.join(dst, f)), exist_ok=True)
            open(os.path.join(dst, f), 'wb').write(blob(top, commit, os.path.join(sub, f)))
        rewrite(os.path.join(dst, 'Cargo.toml'), root, todo)
        drop_absent(os.path.join(dst, 'Cargo.toml'))
        vendored(dst, src, commit, licence, keep)
        files += ['shared/%s/%s' % (name(src), f) for f in keep + ['VENDORED']]
    for src in sorted(singles):
        dst = os.path.join(root, 'shared/files')
        vendored(dst, ', '.join(sorted(singles)), ', '.join(sorted({pin[x][0] for x in singles})), pin[src][1], [os.path.basename(x) for x in singles], 'nothing')
    files += ['shared/files/' + os.path.basename(x) for x in sorted(singles)] + (['shared/files/VENDORED'] if singles else [])
    # the generator tools: single files, in the layout they have at home
    top_dir = os.path.join(root, 'shared', 'a2m-tools')
    for src, (commit, _, place) in tool.items():
        dst = os.path.join(root, place)
        if not place.startswith('shared/a2m-tools/') or os.path.exists(dst):
            sys.exit('bad place for %s: %s' % (src, place))
        base, rel = src.split('/', 1)
        os.makedirs(os.path.dirname(dst), exist_ok=True); open(dst, 'wb').write(blob(os.path.join(BASE, base), commit, rel)); files.append(place)
    if tool:
        vendored(top_dir, 'a2m-engine/tools', ', '.join(sorted({v[0] for v in tool.values()})), next(iter(tool.values()))[1],
                 [os.path.relpath(os.path.join(root, v[2]), top_dir) for v in tool.values()], 'nothing')
        files.append('shared/a2m-tools/VENDORED')
    unused = set(pin) - set(done) - singles
    if unused:
        sys.exit('pinned but not used: ' + ', '.join(sorted(unused)))
    return files, len(done)


def under(root):
    return sorted(os.path.relpath(os.path.join(d, f), root) for d, _, fs in os.walk(os.path.join(root, 'shared')) for f in fs)


def check(root):
    """the copies once more from the pinned commits, compared file by file"""
    with tempfile.TemporaryDirectory() as t:
        # what the tree looked like before: the manifests and #[path] files name the neighbours again in the checkout
        for rel in ep.tracked():
            if ep.public(rel) and rel.startswith('port/'):
                os.makedirs(os.path.dirname(os.path.join(t, rel)), exist_ok=True); shutil.copyfile(os.path.join(ep.ROOT, rel), os.path.join(t, rel))
        collect(t)
        want, have = under(t), under(root)
        bad = ['missing: ' + f for f in want if f not in have] + ['not from the pinned commit: ' + f for f in have if f not in want]
        bad += ['differs from the pinned commit: ' + f for f in want if f in have
                and open(os.path.join(t, f), 'rb').read() != open(os.path.join(root, f), 'rb').read()]
    if not want or bad:
        sys.exit('\n'.join(bad) or 'nothing to compare')
    print('shared: %d files equal to their pinned commits' % len(want))


def pin_state():
    """the checkouts this port builds with against the pins; A2M_TOOLS: where the generator tools in use lie"""
    crates, tool = pins(); bad = []
    for src, (commit, _) in crates.items():
        top, sub, fs = at(src, commit)
        if not fs:
            bad.append('%s: nothing at %s' % (src, commit))
        elif subprocess.run(['git', '-C', top, 'diff', '--quiet', commit, '--', sub or '.', ':!Cargo.lock']).returncode:
            bad.append('%s: the checkout differs from the pinned %s' % (src, commit))
    use = os.environ.get('A2M_TOOLS') or os.path.join(BASE, 'a2m-engine', 'tools')
    for src, (commit, _, _) in tool.items():
        base, rel = src.split('/', 1); f = os.path.join(use, rel.split('/', 1)[1])
        if not os.path.isfile(f) or open(f, 'rb').read() != blob(os.path.join(BASE, base), commit, rel):
            bad.append('%s differs from the pinned %s' % (f, commit))
    if bad:
        sys.exit('\n'.join(bad))
    print('pins: %d sources and %d tools at their pinned commits' % (len(crates), len(tool)))


def main():
    if sys.argv[1:] == ['--pins']:
        return pin_state()
    if len(sys.argv) == 3 and sys.argv[1] == '--check':
        return check(os.path.abspath(sys.argv[2]))
    if len(sys.argv) != 2 or not os.path.isfile(os.path.join(sys.argv[1], 'port/Cargo.toml')):
        sys.exit(__doc__)
    root = os.path.abspath(sys.argv[1])
    if os.path.exists(os.path.join(root, 'shared')):
        sys.exit('%s/shared exists' % root)
    files, n = collect(root)
    # the tree's checksum list (export_public.py wrote it before the paths were changed): build_game.py refuses a damaged tree
    tree = os.path.join(root, 'tree.sha256')
    have = [l.split('  ', 1)[1] for l in open(tree, encoding='utf-8').read().split('\n') if l] + files
    open(tree, 'w', encoding='utf-8', newline='\n').write(''.join('%s  %s\n' % (hashlib.sha256(open(os.path.join(root, f), 'rb').read()).hexdigest(), f) for f in sorted(set(have))))
    found = [(k, r) for k, v in sorted(ep.lint(root, files).items()) for r in v if not (k == 'binary' and r[0].endswith(('.png', '.ttf', '.otf', '.r8', '.rg8')))]
    names = ep.names_rule()
    def by_design(k, rel, line):
        if k in ('syntax', 'locals'):
            return rel in DIALECT
        if k == 'process':   # the shared crates are taken as their own repositories have them: a plain review date in a comment stays
            return not ep.RULES['process'].search(re.sub(r'\breview 20\d\d-', '', open(os.path.join(root, rel), encoding='utf-8').read().split('\n')[line - 1], flags=re.I))
        return k == 'names' and not names.search(SISTER.sub('', open(os.path.join(root, rel), encoding='utf-8').read().split('\n')[line - 1]))
    found = [(k, r) for k, r in found if not by_design(k, r[0], r[1])]
    for k, (rel, line, t) in found:
        print('[%s] %s:%d: %s' % (k, rel, line, t))
    print('collected %d crates, %d files; scan: %s' % (n, len(files), '%d findings' % len(found) if found else 'clean'))
    sys.exit(1 if found else 0)


if __name__ == '__main__':
    main()
