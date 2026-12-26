#!/usr/bin/env python3
"""release_sums.py <AppImage> <Windows zip>: the SHA-256 section of a release note (no SHA256SUMS asset;
the sums go into the notes after New / Fixed / Known issues). Refuses any other asset set."""
import hashlib
import os
import re
import sys

APPIMAGE = re.compile(r'^regranwich-(.+)-x86_64\.AppImage$')
WINZIP = re.compile(r'^regranwich-(.+)-windows-x64\.zip$')
RULE = 'the upload set is exactly one regranwich-<version>-x86_64.AppImage and one regranwich-<version>-windows-x64.zip (no SHA256SUMS, no tar.gz)'


def sha256(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for chunk in iter(lambda: f.read(1 << 20), b''):
            h.update(chunk)
    return h.hexdigest()


def main():
    if len(sys.argv) != 3:
        print('usage: release_sums.py <AppImage> <Windows zip>', file=sys.stderr)
        sys.exit(2)
    names = {os.path.basename(p): p for p in sys.argv[1:]}
    app = [n for n in names if APPIMAGE.match(n)]
    win = [n for n in names if WINZIP.match(n)]
    if len(names) != 2 or len(app) != 1 or len(win) != 1:
        print('release_sums: ' + RULE, file=sys.stderr)
        sys.exit(1)
    if APPIMAGE.match(app[0]).group(1) != WINZIP.match(win[0]).group(1):
        print('release_sums: the AppImage and the Windows zip carry different versions', file=sys.stderr)
        sys.exit(1)
    for n in (app[0], win[0]):
        p = names[n]
        if not os.path.isfile(p) or os.path.getsize(p) == 0:
            print("release_sums: '%s' is missing or empty" % p, file=sys.stderr)
            sys.exit(1)
    sys.stdout.reconfigure(newline='\n')
    print('## SHA-256\n\n```')
    for n in (app[0], win[0]):
        print('%s  %s' % (sha256(names[n]), n))
    print('```')


if __name__ == '__main__':
    main()
