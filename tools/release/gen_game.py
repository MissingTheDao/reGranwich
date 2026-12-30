#!/usr/bin/env python3
"""gen_game.py --work <decompile dir> [--jobs N]: the game code (port/sim/src/gen) from the player's decompile: host tables, translation, joining. The result
must equal the tested copy byte for byte (tools/game/gen.sha256); otherwise it is put aside as gen.differs and the build stops
(exit 3, as when a reference patch does not fit: another decompile may help). The program in the work folder says which edition it is (editions.tsv); each has its
own checksum file, gen.<edition>.sha256 for all but the European one. --out: another folder than port/sim/src/gen, for trials."""
import argparse, hashlib, os, shutil, subprocess, sys
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))); G = os.path.join(ROOT, 'tools', 'game')


def edition(exe):
    sha = hashlib.sha256(open(exe, 'rb').read()).hexdigest()
    for l in open(os.path.join(G, 'editions.tsv'), encoding='utf-8'):
        if l[0] != '#' and l.split('\t')[1:2] == [sha]: return l.split('\t')[0]
    sys.exit('ERROR not a known edition: ' + exe)


def differs(gen, ed='eu'):
    """the files that are not the tested ones; every line of the checksum file must be there"""
    name = 'gen.sha256' if ed == 'eu' else 'gen.%s.sha256' % ed
    if not os.path.isfile(os.path.join(G, name)):
        return [name + ' is not there']
    want = [l.split() for l in open(os.path.join(G, name), encoding='utf-8') if l.strip()]
    if len(want) != 4:
        return ['%s names %d files, not 4' % (name, len(want))]
    ok = lambda s, f: os.path.isfile(os.path.join(gen, f)) and hashlib.sha256(open(os.path.join(gen, f), 'rb').read()).hexdigest() == s
    return [f for s, f in want if not ok(s, f)]


def main():
    ap = argparse.ArgumentParser(); ap.add_argument('--work', required=True); ap.add_argument('--jobs', type=int, default=os.cpu_count() or 1); ap.add_argument('--out'); a = ap.parse_args()
    W, gen = os.path.abspath(a.work), os.path.abspath(a.out or os.path.join(ROOT, 'port', 'sim', 'src', 'gen')); ed = edition(os.path.join(W, 'bblit2.exe'))
    if ed != 'eu': os.environ['C2RS_ADDRMAP'] = ed   # the translator reads this program's code at its own addresses (edition.py)
    run = os.path.join(W, 'gen-run')
    def step(name, *cmd):
        print('STAGE %s start' % name, flush=True)
        r = subprocess.run([sys.executable, *cmd]).returncode
        if r:
            print('ERROR %s failed' % name, flush=True); sys.exit(3 if r == 3 else 1)
        print('STAGE %s done' % name, flush=True)
    step('host', os.path.join(G, 'gen_host.py'), '--dec', os.path.join(W, 'dectree', 'dec2'))
    step('translate', os.path.join(G, 'translate.py'), '--work', W, '--out', run, '--jobs', str(a.jobs))
    for d in (gen, gen + '.differs'):
        shutil.rmtree(d, ignore_errors=True)   # never an old copy behind a failed run
    os.makedirs(gen)
    step('join', os.path.join(G, 'gen_tree.py'), '--run', run, '--dec', os.path.join(W, 'dec3'), '--dec2', os.path.join(W, 'dec2'),
         '--modules', os.path.join(ROOT, 'tools', 'tables', 'modules.tsv'), *(['--out', gen] if a.out else []))
    bad = differs(gen, ed)
    if bad:
        os.rename(gen, gen + '.differs')
        print('ERROR the game code is not the tested one: ' + ', '.join(bad), flush=True); sys.exit(3)
    print('game code: equal to the tested copy')


if __name__ == '__main__':
    main()
