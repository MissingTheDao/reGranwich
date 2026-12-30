#!/usr/bin/env python3
"""translate.py --work <decompile dir> --out <dir> [--jobs N]: every candidate of the decompile through c2rs into <dir>/out/<addr>.rs, err/<addr>.txt
and status.txt (address, exit code). <decompile dir> is what decompile_all.py writes: bblit2.exe, dectree/dec2, dec2n, dec3n, globaltypes_dec3.tsv.
Runs on Linux and Windows; run_c2rs.sh calls it. Exit 1 when an input is missing or nothing was translated, 3 when a reference patch does not fit.
A function c2rs refuses is no error here (status 1): gen_tree.py makes it a stub, and the checksums of the result decide."""
import argparse, collections, concurrent.futures, os, shutil, subprocess, sys

G = os.path.dirname(os.path.abspath(__file__)); D = os.path.join(G, '..', 'decompile'); TB = os.path.join(G, '..', 'tables')
sys.path.insert(0, G)
import a2mtools


def rows(path):
    with open(path, encoding='utf-8') as f:
        return [l.rstrip('\r\n') for l in f if l.strip() and not l.startswith('#')]


def table(env, name):
    """a per-function option table; the environment variable names another file, empty = off"""
    p = os.environ.get(env, os.path.join(D, name))
    out = collections.defaultdict(list)
    for l in rows(p) if p and os.path.isfile(p) else []:
        k, _, v = l.partition('\t'); out[k.strip()].append(v.split('\t')[0])
    return out


def main():
    ap = argparse.ArgumentParser(); ap.add_argument('--work', required=True); ap.add_argument('--out', required=True)
    ap.add_argument('--jobs', type=int, default=os.cpu_count() or 1); a = ap.parse_args()
    W, O, A = os.path.abspath(a.work), os.path.abspath(a.out), a2mtools.tools()
    if subprocess.run([sys.executable, os.path.join(TB, 'check.py')]).returncode:
        sys.exit(1)
    for need in ('bblit2.exe', 'dectree/dec2', 'dec2n', 'dec3n', 'globaltypes_dec3.tsv'):
        if not os.path.exists(os.path.join(W, need)):
            sys.exit('missing in the decompile folder: ' + need)
    cands = rows(os.path.join(TB, 'candidates.txt')); done = O + '/status.txt'
    shutil.rmtree(O, ignore_errors=True); os.makedirs(O + '/out'); os.makedirs(O + '/err')
    # the hand-made inputs, from their reference patches (no decompile text in the repository); never reuse a stale one
    hand = os.path.join(W, 'c2rs_in'); shutil.rmtree(hand, ignore_errors=True); os.makedirs(hand)
    for l in rows(os.path.join(G, 'refpatches/MANIFEST.tsv')):
        tgt, base = l.split('\t')[:2]
        ed = os.environ.get('C2RS_ADDRMAP', ''); own = os.path.join(G, 'refpatches', ed, tgt + '.rp')   # an edition's own patch where its function is another one
        r = subprocess.run([sys.executable, A + '/translate/refpatch.py', 'apply', os.path.join(W, 'dectree', base),
                            own if ed and os.path.isfile(own) else os.path.join(G, 'refpatches', tgt + '.rp'), os.path.join(hand, tgt + '.c')], stdout=subprocess.DEVNULL)
        if r.returncode:
            print('refpatch %s does not apply to the current decompile: remake it' % tgt, file=sys.stderr); sys.exit(3)
    for f in os.listdir(os.path.join(G, 'refpatches')):
        if f.endswith('.opts'):   # <addr>.opts beside a patch: its c2rs NaN options replace the --nan/--nanbase pair
            shutil.copyfile(os.path.join(G, 'refpatches', f), os.path.join(hand, f))
    f32vars, narrow = table('F32VARS_TABLE', 'f32vars.tsv'), table('NARROW_TABLE', 'narrow_allow.tsv')
    gotos, hooks = table('GOTO_FALLBACK_TABLE', 'goto_fallback.txt'), table('EXIT_HOOK_TABLE', 'exit_hook.txt')
    env = dict(os.environ, RENOWHERE_DECOMP=os.path.join(W, 'dectree'))   # callee signatures from the same decompile as the bodies
    common = ['--calls', A + '/translate/c2rs_calls/crt.py', '--calls', G + '/c2rs_calls/host.py', '--glslots', os.path.join(TB, 'glslots.tsv'),
              '--glprotos', A + '/decompile/ghidra/gl_protos.txt', '--asm-types', 'bblit2.exe', '--ghidra-types', 'globaltypes_dec3.tsv',
              '--gen', ','.join(cands), '--calls', G + '/c2rs_calls/port.py'] + os.environ.get('C2RS_EXTRA', '').split()   # port.py last: it replaces entries --gen makes
    has = lambda p: os.path.isfile(os.path.join(W, p))

    def one(f):
        o = next((['--nan', d + '/%s.c' % f, '--nanbase', 'dectree/dec2/%s.c' % f] for d in ('dec3n', 'dec2n') if has('%s/%s.c' % (d, f))), [])
        if has('c2rs_in/%s.opts' % f):
            o = open(os.path.join(hand, f + '.opts'), encoding='utf-8').read().split()
        if f in f32vars: o = o + ['--f32vars', ','.join(f32vars[f])]
        if f in narrow: o = o + ['--narrow-casts'] + ' '.join(narrow[f]).split()
        if f in gotos: o = o + ['--goto-fallback', '1']
        if f in hooks: o = o + ['--exit-hook', '1']
        src = 'c2rs_in/%s.c' % f if has('c2rs_in/%s.c' % f) else 'dectree/dec2/%s.c' % f
        with open('%s/out/%s.rs' % (O, f), 'wb') as so, open('%s/err/%s.txt' % (O, f), 'wb') as se:
            return f, subprocess.run([sys.executable, G + '/c2rs_run.py', A + '/translate/c2rs.py', src] + o + common, cwd=W, env=env, stdout=so, stderr=se).returncode

    st = []
    with concurrent.futures.ThreadPoolExecutor(max(1, a.jobs)) as ex:
        for n, r in enumerate(ex.map(one, cands), 1):
            st.append(r)
            if n % 50 == 0 or n == len(cands):
                print('PROGRESS translate %d %d' % (n, len(cands)), flush=True)
    with open(done, 'w', encoding='utf-8', newline='\n') as f:
        f.write(''.join('%s %d\n' % r for r in st))
    c = collections.Counter(r[1] for r in st)
    print('translated: ' + ', '.join('%d with exit code %d' % (v, k) for k, v in sorted(c.items())))
    if not c[0]:
        sys.exit('nothing was translated')


if __name__ == '__main__':
    main()
