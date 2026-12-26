# tools/decompile files
- commit_fns.txt: callees whose recovered parameters RenderDecomp commits before decompiling their callers (callers had dropped arguments). One hex address per line, no comments (the script reads every line).
- crt_sigs.txt / game_sigs.txt / import_sigs.txt: full prototypes for ApplyCrtSigs.java (comments allowed; import:<Name> lines for imported functions, a trailing stdcall).
