#!/usr/bin/env python3
"""decompile_all.py --ghidra <dir> --exe <exe> --out <empty dir> [--java <dir>] [--memory 6G] [--limit SECONDS]: every decompiler output the translation reads, from the exe
alone (dec2, dec2n, globaltypes.tsv, dec3, dec3n, globaltypes_dec3.tsv and their join dectree), in the order the first runs had. Ghidra's project, settings and
logs lie in <out> too. --edition usa: the same from the USA program: it gets the tables in its own addresses (usa_map.tsv), and what comes out is renamed to the European
ones, which everything after this reads. Linux and Windows; stops at the first step whose log shows an error; exit 6: a function took longer than
--limit, more time may help."""
import argparse, hashlib, os, re, shutil, sys, time
D = os.path.dirname(os.path.abspath(__file__))
sys.path[:0] = [os.path.join(D, '..', 'game'), os.path.join(D, '..', 'release')]
import a2mtools, edition_map, ghidra_run
# the C library's functions the shared scripts ask for, under the names they know (another game's addresses)
CRT = {'450e20': 0x46cb10, '451530': 0x46cdf0, '44fd40': 0x46b094, '451310': 0x46c8f0}
BAD = re.compile(rb'ERROR REPORT|SCRIPT ERROR|UNBALANCED|Abort due to|REPORT: .* failed')


def unix_lines(top, names):
    """\\r\\n to \\n in the named files and folders below `top`; returns how many files changed"""
    n = 0
    for x in names:
        x = os.path.join(top, x)
        for q in [os.path.join(x, f) for f in sorted(os.listdir(x))] if os.path.isdir(x) else [x]:
            b = open(q, 'rb').read(); u = b.replace(b'\r\n', b'\n')
            if u != b: open(q, 'wb').write(u); n += 1
    return n


def main():
    ap = argparse.ArgumentParser()
    for x in ('--ghidra', '--exe', '--out'): ap.add_argument(x, required=True)
    ap.add_argument('--java'); ap.add_argument('--memory', default='6G'); ap.add_argument('--edition', default='eu', choices=('eu', 'usa'))
    ap.add_argument('--limit', type=int, default=300, help='seconds the decompiler may take for one function'); a = ap.parse_args()
    exe, O = os.path.abspath(a.exe), os.path.abspath(a.out); os.makedirs(O, exist_ok=True)
    if os.listdir(O): sys.exit('%s is not empty' % O)
    if not os.path.isfile(exe): sys.exit('no such file: ' + exe)
    # only the edition the tables were made for; a damaged exe keeps Ghidra busy without an end (seen 2026-12-25)
    sha = hashlib.sha256(open(exe, 'rb').read()).hexdigest()
    known = {l.split('\t')[1]: l.split('\t') for l in open(os.path.join(D, '..', 'game', 'editions.tsv'), encoding='utf-8') if l.count('\t') > 1 and l[0] != '#'}
    if known.get(sha, [''])[0] != a.edition:
        sys.exit('ERROR %s is not the game program this build is for (%s)%s' % (exe, 'Europe 1.0.3.0' if a.edition == 'eu' else a.edition, ': it is ' + known[sha][2] if sha in known else ''))
    usa = edition_map.Map(a.edition) if a.edition != 'eu' else None
    there = usa.to if usa else lambda x: x
    # every path Ghidra gets, in a form it accepts; a project below a folder like ~/.local is reached through a link
    O, home = ghidra_run.ghidra_safe(O), ghidra_run.ghidra_safe(D)
    AG = ghidra_run.ghidra_safe(os.path.join(a2mtools.tools(), 'decompile', 'ghidra')); prj = os.path.join(O, 'project')
    head = os.path.join(ghidra_run.ghidra_safe(a.ghidra), 'support', 'analyzeHeadless' + ('.bat' if os.name == 'nt' else ''))
    if not os.path.isfile(head): sys.exit('no Ghidra here: ' + head)
    for d in ('project/config', 'project/cache', 'log'): os.makedirs(os.path.join(O, d))
    # Ghidra's settings and compiled scripts in here too: the ones in the home folder fail when another Java version made them (seen 2026-12-25)
    os.environ.update(A2M_COM_SHA256=sha, GHIDRA_HEADLESS_MAXMEM=a.memory, RENOWHERE_DECOMPILE_SECONDS=str(a.limit),
               RENOWHERE_CRT_MAP=','.join('%s=%x' % (k, there(v)) for k, v in CRT.items()), PORT_CHKSTK='%x' % there(CRT['450e20']),
               XDG_CONFIG_HOME=os.path.join(prj, 'config'), XDG_CACHE_HOME=os.path.join(prj, 'cache'))
    if a.java: os.environ['JAVA_HOME'] = os.path.abspath(a.java)
    # all scripts in one folder: a list of folders needs a ';', at which Ghidra's batch file cuts the argument (seen 2026-12-25)
    scripts = os.path.join(O, 'scripts'); os.makedirs(scripts)
    for src in (AG, os.path.join(home, 'ghidra')):
        for f in sorted(os.listdir(src)):
            if f.endswith('.java'):
                if os.path.exists(os.path.join(scripts, f)): sys.exit('ERROR two scripts are called ' + f)
                shutil.copyfile(os.path.join(src, f), os.path.join(scripts, f))
    d, t, o, ag = (lambda f: os.path.join(home, f)), (lambda f: os.path.join(home, '..', 'tables', f)), (lambda f: os.path.join(O, f)), (lambda f: os.path.join(AG, f))
    open(o('empty.txt'), 'w').close(); none = o('empty.txt')
    fix = []
    if usa:   # the tables in this program's addresses, and what Ghidra finds in it otherwise than in the European one
        d0, t0, tab = d, t, o('tables')
        edition_map.tables(usa, tab, [d0(f) for f in ('com_calls_hand.tsv', 'com_calls.tsv', 'gl_calls_hand.tsv', 'gl_calls.tsv', 'com_fns.txt', 'commit_fns.txt', 'crt_sigs.txt', 'game_sigs.txt', 'import_sigs.txt')] + [t0(f) for f in ('candidates.txt', 'glpath.txt', 'glslots.tsv')])
        d = t = lambda f: os.path.join(tab, f)
        fix = ['-postScript', 'EditionFix.java', d0(a.edition + '/fix.txt')]

    def run(n, args):
        print('%s STAGE %s start' % (time.strftime('%T' if os.name != 'nt' else '%H:%M:%S'), n), flush=True)
        log = o('log/%s.txt' % n)
        ghidra_run.run_with_log([head, loc, 'tb'] + args + ['-scriptPath', scripts, '-log', o('log/%s-ghidra.log' % n), '-scriptlog', o('log/%s-script.log' % n)], log)
        if BAD.search(open(log, 'rb').read()): sys.exit('ERROR %s failed, see %s' % (n, log))

    def script(n, name, *args, ro=False):
        run(n, ['-process', os.path.basename(exe), '-noanalysis'] + (['-readOnly'] if ro else []) + ['-postScript', name, *args])

    shutil.copyfile(exe, o('bblit2.exe')); exe = o('bblit2.exe')   # the player's file may have another name, place or read-only mode
    loc, link = ghidra_run.project_location(prj)
    try:
        # on Windows Ghidra finds the system's own DLLs and takes parameter counts from them, so the result would depend on the PC (seen
        # 2026-12-25, avifil32): it looks in an empty folder instead
        os.makedirs(o('no-libraries'))
        run('1-import', ['-import', exe, '-overwrite', '-librarySearchPaths', o('no-libraries'), '-postScript', 'AddMissing.java', *fix, '-postScript', 'DecompAll.java', o('dec2')])
        script('2-globals', 'GlobalTypes.java', t('candidates.txt'), o('globaltypes.tsv'), ro=True)
        script('3-nan', 'NanDecomp.java', t('candidates.txt'), o('dec2n'), ro=True)
        script('4-crtsigs', 'ApplyCrtSigs.java', d('crt_sigs.txt'))
        script('5-importsigs', 'ApplyCrtSigs.java', d('import_sigs.txt'))
        script('6-calls', 'ApplyComCalls.java', d('com_fns.txt'), d('com_calls.tsv'), d('com_calls_hand.tsv'), d('gl_calls.tsv'), d('gl_calls_hand.tsv'),
               t('glslots.tsv'), ag('gl_protos.txt'))
        script('7-gamesigs', 'ApplyCrtSigs.java', d('game_sigs.txt'))
        script('8-render', 'RenderDecomp.java', t('glslots.tsv'), ag('gl_protos.txt'), t('glpath.txt'), o('dec3'), d('commit_fns.txt'), none, none,
               o('globaltypes_dec3.tsv'), o('dec3n'), ro=True)
    finally:
        if link: shutil.rmtree(link)   # the link's folder only
    # Java ends lines as its system does; the tables, reference patches and checksums are for \n (Windows, seen 2026-12-25)
    unix_lines(O, ('dec2', 'dec2n', 'dec3', 'dec3n', 'globaltypes.tsv', 'globaltypes_dec3.tsv'))
    if usa:   # the European names again; what Ghidra wrote stays beside it
        d = d0
        for x in ('dec2', 'dec2n', 'dec3', 'dec3n'):
            os.rename(o(x), o(a.edition + '-' + x)); edition_map.back(usa, exe, o(a.edition + '-' + x), o(x))
        for x in ('globaltypes.tsv', 'globaltypes_dec3.tsv'):
            os.rename(o(x), o(a.edition + '-' + x)); edition_map.back_table(usa, o(a.edition + '-' + x), o(x))
    # what translate.py reads: the exe and one tree, dec3 where it exists, else dec2, but for tree_base.tsv's
    tree = o('dectree/dec2'); os.makedirs(tree)
    for src in ('dec2', 'dec3'):
        for f in os.listdir(o(src)):
            if f.endswith('.c'): shutil.copyfile(o('%s/%s' % (src, f)), os.path.join(tree, f))
    for l in open(d('tree_base.tsv'), encoding='utf-8'):
        if l.strip() and not l.startswith('#'):
            f, src = l.split(); shutil.copyfile(o('%s/%s.c' % (src, f)), os.path.join(tree, f + '.c'))
    n = {x: len([f for f in os.listdir(o(x)) if f.endswith('.c')]) for x in ('dec2', 'dec2n', 'dec3', 'dec3n')}
    if not all(n.values()): sys.exit('ERROR an output is empty: %s' % n)
    print('%s done: %s' % (time.strftime('%H:%M:%S'), ', '.join('%s %d' % x for x in n.items())))


if __name__ == '__main__':
    main()
