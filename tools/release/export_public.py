#!/usr/bin/env python3
"""export_public.py: copies the publishable part of the reGranwich repository (the PUBLIC allow-list below; generated
code is never tracked) into an empty folder and lint-scans it.
Usage: export_public.py <outdir> [--list] [--allow-dirty]   (--list: print what would be exported, copy nothing)
       export_public.py --scan-text <file>...      (PR text, release notes: the same rules, one finding per line)
       export_public.py --scan-commits <rev range>  (the commit messages of the range, e.g. v0.1.0..HEAD)
Lint rules: label (Ghidra address labels), process (parity-plan row tags), locals (Ghidra local names: a quoted decompile statement), syntax (decompiler
syntax outside the translator inputs), internal (local-only markers), names (other projects and private paths, private
list tools/private/lint_names.txt, never exported), absent (a *.md that is not in the public tree), binary (only allowed asset types), lineends (a script that writes
text without saying how lines end: on Windows the file is another one, a package of ours could not build there). No opt-out comments.
Exit 1 if the scan finds anything."""
import ast, collections, fnmatch, hashlib, os, re, shutil, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
# the public tree: an explicit allow-list (fnmatch; '*' also matches '/'). What a player's build needs: the port's own
# code and assets, the generation pipeline (host boundary tables, translator call tables, reference patches, the
# decompile lists) and the release tools. Never: research notes, captures, gates, hand-off notes, the Windows test DLLs.
PUBLIC = ['README.md', 'docs/drums-widescreen.png', 'CHANGELOG.md', 'LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE', 'LICENSES-RUST.txt', 'LICENSES-SDL3-ZIG.txt', 'LICENSES-APPIMAGE.txt', 'tools/game/crate_licences.py',
          'port/Cargo.toml', 'port/Cargo.lock', 'port/sim/Cargo.toml', 'port/sim/src/*', 'port/render/Cargo.toml',
          'port/render/src/*', 'port/render/assets/*', 'port/render/examples/native_run.rs', 'port/tb-formats/Cargo.toml',
          'port/tb-formats/src/*',
          'port/import/Cargo.toml', 'port/import/src/*', 'port/launcher/Cargo.toml', 'port/launcher/src/*', 'port/launcher/build.rs', 'port/launcher/assets/*', 'tools/tables/*', 'tools/game/display_modes_live.txt', 'tools/decompile/decompile_all.py', 'tools/game/a2mtools.py', 'tools/game/translate.py',
          'tools/game/gen.sha256', 'tools/game/gen.usa.sha256', 'tools/game/usa_map.tsv', 'tools/game/usa_pointers.tsv', 'tools/game/edition.py', 'tools/game/edition_map.py', 'tools/decompile/usa/*', 'tools/game/crt_inline.py', 'tools/game/host_vtable.tsv', 'tools/release/gen_game.py', 'tools/release/build_game.py', 'tools/release/build_tools.json', 'tools/release/ghidra_run.py',
          'tools/release/own_tools.py', 'tools/release/test_build_files.py', 'tools/release/test_own_tools.py',
          'tools/game/c2rs_run.py', 'tools/game/objdump_compat.py',
          'tools/game/refpatches/*', 'tools/game/c2rs_calls/*', 'tools/game/host_boundary.tsv', 'tools/game/host_imports.tsv',
          'tools/game/crt_map.tsv', 'tools/game/held.tsv', 'tools/game/editions.tsv', 'tools/game/gen_tree.py',
          'tools/game/gen_host.py', 'tools/game/gen_native_host.py', 
          'tools/decompile/*.txt', 'tools/decompile/*.tsv', 'tools/decompile/ghidra/*', 'tools/decompile/README.md',
          'tools/release/export_public.py', 'tools/release/collect_shared.py', 'tools/release/shared_pins.tsv', 'tools/release/build_linux.sh', 'tools/release/build_sdl.sh', 'tools/release/check_elf.sh', 'tools/release/package.py', 'tools/release/release_sums.py']
# translator inputs: reference patches and call tables carry decompiler syntax and local names by design
ALLOW_LOCALS = ['tools/game/refpatches/*', 'tools/game/c2rs_calls/*', 'tools/decompile/f32vars.tsv']   # f32vars: per-function variable hints
ALLOW_SYNTAX = ['tools/game/refpatches/*', 'tools/game/c2rs_calls/*', 'tools/decompile/ghidra/*']
# binary files that may be exported (everything else that is not UTF-8 text stops the export)
BINARY_OK = ['port/launcher/assets/fonts/*.ttf', 'port/render/assets/*.png', 'port/render/assets/*.rgba', 'port/render/assets/*.ttf', 'port/render/assets/*.otf']
RULES = {
    'label': re.compile(r'\b_?(?:thunk_)?(?:FUN|DAT|PTR|LAB|EXT|SUB|switchD|caseD)_(?:\w+_)?[0-9a-fA-F]{6,8}\b'),
    'locals': re.compile(r'\b(?:[a-z]{1,3}Var\d+|local_[0-9a-f]+|param_\d+|extraout_\w+|in_(?:[A-Z]{2,}|stack_)\w*|'
                         r'unaff_\w+|[a-z]{1,3}Stack_[0-9a-f]+)\b'),
    'syntax': re.compile(r'\(code \*\)|\bCONCAT\d\d\b|\bSUB\d\d\(|\bundefined[1-8]?\b|\._\d+_\d+_'),
    'internal': re.compile(r'LOCAL\sONLY|\b(?:advis' r'or|co' r'ordinator|decision\smaker)\b|\bD' r'M\s(?:20\d\d-|go\b|decision)|\buser\s20\d\d-|\blocal[ -]mod' r'el\b|re[v]c-scratch|\bmodel-dr[a]fted\b|model[q]ueue|ai_[s]pecs|review f[i]x|\boption\s[A-C]\b|research/[A-Z]|\bH[o]gs\b|\buser\s(?:find[i]ng|pl[a]y)\b|\bpl[a]ytest\s20\d\d|\bp[e]rf04|\w-d[e]sign\.md|\bn[e]xt\sport\b|\bus[e]r is on the PC\b|\bBBLIT\sr[o]w\b|\bpar[i]ty\sfinding\b|\bfin[d]ing\s\d+\b', re.I),
    # internal process tags: the parity plan's row numbers do not belong in public code; plain feature
    # comments instead (a credit line to the BBLIT-Remaster project in the README is fine)
    'process': re.compile(r'\b(?:BBLIT\s+)?rows?\s+\d+[a-z]?\b|\b[N]150\b|\bResearch\s[S]\d|\b[l]aneb\b|\b(?:[Q]A|[R]C)[\s-]?(?:S|step\s)?\d|\breview\s(?:[B]\d|20\d\d)', re.I),
}
NAMES_FILE = os.path.join(ROOT, 'tools', 'private', 'lint_names.txt')


def names_rule():
    if not os.path.isfile(NAMES_FILE):
        sys.exit('missing %s (the private name list); nothing exported' % NAMES_FILE)
    words = [w.strip() for w in open(NAMES_FILE, encoding='utf-8') if w.strip() and not w.startswith('#')]
    def one(w):
        rx = re.escape(w).replace(r'\ ', r'[\s_-]*')
        return (r'\b' if w[0].isalnum() else '') + rx + (r'\b' if w[-1].isalnum() else '')
    return re.compile('|'.join(one(w) for w in words), re.I)


def tracked():
    out = subprocess.run(['git', 'ls-files', '-z'], cwd=ROOT, capture_output=True, check=True).stdout
    return [p for p in out.decode().split('\0') if p]


def public(rel):
    return any(fnmatch.fnmatch(rel, p) for p in PUBLIC) and '/gen/' not in rel


# our own drawings, each by its checksum: any other binary file is a finding
# docs/: the README's picture of the running game; only in the public tree, not in the packages
OWN_PICTURES = {'docs/drums-widescreen.png': '10291a02a1486564af320d59bae8744b08bf8601d0ea0406aca061ac5aa2fddf',
                'port/launcher/assets/regranwich.png': 'e95c11edcee80c3f10c9a4441c80e0ee6b0948f5519ed0e48642ccf1725dd6e9',
                'port/launcher/assets/background.png': '41d49a4253280803ac1de615eefe098ae4b99f979462093c77fd9122053d7aa3',
                'port/launcher/assets/logo.png': '8b9a365a8f7945a56b7c721c2d1b8c596ec8878da78cd14f6abb62adcffc59ca'}


# notes that may be named without being in the public tree: the shared translator's own
NOTES_OK = {'SITE-FACTS.md', 'STATE_CAPTURE.md', 'ISSUES.md'}


def text_writes(src):
    """lines of a script that write a text file without newline=; an empty file and a constant without a line end are the same everywhere"""
    tree, fine, out = ast.parse(src), set(), []
    for n in ast.walk(tree):
        if isinstance(n, ast.Call) and isinstance(n.func, ast.Attribute) and isinstance(n.func.value, ast.Call):
            a = n.args[0].value if n.args and isinstance(n.args[0], ast.Constant) else None
            if n.func.attr == 'close' or n.func.attr == 'write' and isinstance(a, str) and '\n' not in a: fine.add(n.func.value)
    for n in ast.walk(tree):
        if not isinstance(n, ast.Call) or n in fine or any(k.arg == 'newline' for k in n.keywords): continue
        name = n.func.id if isinstance(n.func, ast.Name) else n.func.attr if isinstance(n.func, ast.Attribute) else ''
        modes = [a.value for a in n.args + [k.value for k in n.keywords if k.arg == 'mode'] if isinstance(a, ast.Constant) and isinstance(a.value, str) and re.fullmatch(r'[rwaxt+]*[wax+][rwaxt+]*', a.value)]
        if name == 'write_text' or name in ('open', 'fdopen', 'NamedTemporaryFile') and modes: out.append(n.lineno)
    return out


def lint(outdir, files):
    found, names = collections.defaultdict(list), names_rule()
    there = {f for _, _, fs in os.walk(outdir) for f in fs} | NOTES_OK
    for rel in files:
        raw = open(os.path.join(outdir, rel), 'rb').read()
        try:
            text = raw.decode('utf-8')
        except UnicodeDecodeError:
            if not any(fnmatch.fnmatch(rel, p) for p in BINARY_OK):
                if OWN_PICTURES.get(rel) == hashlib.sha256(open(os.path.join(outdir, rel), 'rb').read()).hexdigest():
                    continue
                found['binary'].append((rel, 0, 'not UTF-8 text and not an allowed asset type'))
            continue
        if rel.endswith('.py') and not os.path.basename(rel).startswith('test_'):
            lines = text.split('\n'); found['lineends'] += [(rel, n, lines[n - 1].strip()[:120]) for n in text_writes(text)]
        for n, line in enumerate(text.split('\n'), 1):
            for name, rx in list(RULES.items()) + [('names', names)]:
                if name == 'locals' and any(fnmatch.fnmatch(rel, p) for p in ALLOW_LOCALS):
                    continue
                if name == 'syntax' and any(fnmatch.fnmatch(rel, p) for p in ALLOW_SYNTAX):
                    continue
                if rx.search(line):
                    found[name].append((rel, n, line.strip()[:120]))
            for m in re.findall(r'[\w-]+\.md\b', line):
                if m not in there:
                    found['absent'].append((rel, n, 'names a note that is not public: ' + m))
    return found


def scan_text(label, text, names):
    """the text rules (commit messages, PR text and release notes too): every rule but binary"""
    out = []
    for n, line in enumerate(text.split('\n'), 1):
        for name, rx in list(RULES.items()) + [('names', names)]:
            if rx.search(line):
                out.append('%s:%d: [%s] %s' % (label, n, name, line.strip()[:120]))
    return out


def text_mode(args):
    names, found = names_rule(), []
    if args[0] == '--scan-text':
        for f in args[1:]:
            found += scan_text(f, open(f, encoding='utf-8').read(), names)
    else:
        log = subprocess.run(['git', 'log', '--format=%H%x00%B%x01', args[1]], cwd=ROOT, capture_output=True, text=True, check=True).stdout
        for entry in log.split('\x01'):
            if '\x00' in entry:
                h, body = entry.strip('\n').split('\x00', 1)
                found += scan_text('commit ' + h[:9], body, names)
    print('\n'.join(found) if found else 'text scan: clean')
    sys.exit(1 if found else 0)


def dirty(keep):
    """the export is the committed tree: a modified file in the export set stops it (a release = a commit)"""
    out = subprocess.run(['git', 'status', '--porcelain'], cwd=ROOT, capture_output=True, text=True, check=True).stdout
    return [l[3:].strip('"') for l in out.splitlines() if l[:2] != '??' and l[3:].strip('"') in keep]


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    if sys.argv[1] in ('--scan-text', '--scan-commits'):
        if len(sys.argv) < 3:
            sys.exit(__doc__)
        text_mode(sys.argv[1:])
    outdir, list_only = sys.argv[1], '--list' in sys.argv[2:]
    files = tracked()
    keep = [r for r in files if public(r)]
    if list_only:
        print('\n'.join(keep))
        return
    d = dirty(set(keep))
    if d and '--allow-dirty' not in sys.argv[2:]:
        sys.exit('uncommitted changes in exported files (commit first): ' + ', '.join(d[:10]))
    if os.path.exists(outdir) and os.listdir(outdir):
        sys.exit('%s exists and is not empty' % outdir)
    for rel in keep:
        dst = os.path.join(outdir, rel)
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        shutil.copy2(os.path.join(ROOT, rel), dst)
    rows = ['%s  %s' % (hashlib.sha256(open(os.path.join(outdir, r), 'rb').read()).hexdigest(), r) for r in sorted(keep) if not r.startswith('docs/')]
    open(os.path.join(outdir, 'tree.sha256'), 'w', encoding='utf-8', newline='\n').write('\n'.join(rows) + '\n')
    found = {k: v for k, v in lint(outdir, keep).items() if v}
    print('exported %d files; not public: %d' % (len(keep), len(files) - len(keep)))
    print('lint: ' + (', '.join('%s %d' % (k, len(v)) for k, v in sorted(found.items())) or 'clean'))
    per_file = collections.Counter()
    for name, rows in sorted(found.items()):
        print('\n== %s' % name)
        for rel, n, t in sorted(rows)[:40]:
            print('  %s:%d: %s' % (rel, n, t))
        for rel, _, _ in rows:
            per_file[rel] += 1
    if per_file:
        print('\n== files with the most findings')
        for rel, c in per_file.most_common(30):
            print('  %5d  %s' % (c, rel))
    sys.exit(1 if found else 0)


if __name__ == '__main__':
    main()
