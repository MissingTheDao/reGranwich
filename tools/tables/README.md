# Tables of the EU 1.0.3.0 exe

Addresses, names and counts, found by us; no code or data of the game. `check.py` holds the exact form of each table and fails on anything else (`check.py --selftest` shows that it does);
`run_c2rs.sh` runs it first.

| File | Holds | Used by |
|---|---|---|
| candidates.txt | the functions that are translated | run_c2rs.sh, rebuild.sh |
| glpath.txt | the functions decompiled with the OpenGL names known | redecompile.sh |
| glslots.tsv | the exe's OpenGL pointers and their names, in library order | redecompile.sh, run_c2rs.sh, the port's host |
| modules.tsv | which module a function belongs to, translated or not, lines | gen_tree.py, ledger.py |
