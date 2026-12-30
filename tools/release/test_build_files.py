#!/usr/bin/env python3
"""Tests for the build tools' file handling (2026-12-02, WinError 5 deleting a read-only bblit2.exe copy):
rmtree_rw deletes a tree with read-only files and folders (POSIX refuses through the folder, Windows through the file),
and the decompile's copy of the game exe does not keep a read-only mode. Run: python3 tools/test_build_files.py"""
import contextlib, io, os, re, shutil, stat, sys, tempfile, time, unittest, unittest.mock
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import build_game, ghidra_run


def readonly_tree(root):
    d = os.path.join(root, 'proj', 'sub')
    os.makedirs(d)
    for n in ('bblit2.exe', 'x.gpr'):
        with open(os.path.join(d, n), 'wb') as f: f.write(b'x')
        os.chmod(os.path.join(d, n), stat.S_IREAD)
    os.chmod(d, stat.S_IREAD | stat.S_IEXEC)
    return os.path.join(root, 'proj')


class T(unittest.TestCase):

    def test_two_editions_take_turns(self):
        # the generated code of the edition built before comes back complete and newer than the other one's, or cargo would not compile it again
        import hashlib
        with tempfile.TemporaryDirectory() as t, unittest.mock.patch.object(build_game, 'ROOT', t):
            tree = os.path.join(t, *build_game.GEN); os.makedirs(tree); os.makedirs(os.path.join(t, 'tools', 'game')); mod = os.path.join(tree, 'mod.rs')
            with open(os.path.join(t, 'tools', 'game', 'editions.tsv'), 'w') as f: f.write('eu\tE\tx\tbuilt\nusa\tU\tx\tbuilt\n')
            b = build_game.Build.__new__(build_game.Build); b.cache = os.path.join(t, 'cache'); os.mkdir(b.cache)
            def made(exe, text):
                b.exe_sha = exe
                with open(mod, 'w') as f: f.write(text)
                with open(b.manifest(), 'w') as f: f.write(hashlib.sha256(text.encode()).hexdigest() + '  mod.rs\n')
                b.keep_gen(b.manifest())
            made('E', 'europe'); made('U', 'america')
            self.assertTrue(b.manifest().endswith('gen.usa.sha256'))
            old = time.time() - 1000
            for d in ('gen-eu', 'gen-usa'): os.utime(os.path.join(b.cache, d, 'mod.rs'), (old, old))
            b.bring_gen(b.manifest())   # it is there: nothing is touched
            b.exe_sha = 'E'; os.utime(mod, (old + 500, old + 500)); b.bring_gen(b.manifest())
            with open(mod) as f: self.assertEqual(f.read(), 'europe')
            self.assertGreater(os.path.getmtime(mod), old + 900)
            with open(os.path.join(b.cache, 'gen-eu', 'mod.rs'), 'w') as f: f.write('damaged')   # a damaged copy is not taken
            b.exe_sha = 'U'; b.bring_gen(b.manifest()); b.exe_sha = 'E'; b.bring_gen(b.manifest())
            with open(mod) as f: self.assertEqual(f.read(), 'america')

    def check_ends(self, export_public, root, rel):
        with open(os.path.join(root, rel), encoding='utf-8') as f: self.assertEqual((rel, export_public.text_writes(f.read())), (rel, []))

    def test_scripts_say_how_lines_end(self):
        """a text file written without newline= has other line ends on Windows, and the generated code is then not the tested one"""
        try: import export_public
        except ImportError: self.skipTest('only in the development tree')
        bad = ["f = open(p, 'w'); f.write(s)", "open(os.path.join(a, 'b'), 'w').write(s)", "open(p, mode='a')", "p.write_text(s)", "open(p, 'w', encoding='utf-8').write('a\\n')"]
        good = ["open(p, 'w', newline='\\n')", "open(p, 'wb')", "open(p)", "open(p, 'r', encoding='utf-8')", "open(p, 'w').close()", "open(p, 'w').write('x')", "os.open(p, os.O_RDONLY)"]
        self.assertEqual([export_public.text_writes(x) for x in bad], [[1]] * len(bad)); self.assertEqual([export_public.text_writes(x) for x in good], [[]] * len(good))
        root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
        for d in ('tools/game', 'tools/release', 'tools/decompile'):
            for f in os.listdir(os.path.join(root, d)):
                rel = d + '/' + f
                if f.endswith('.py') and not f.startswith('test_') and export_public.public(rel): self.check_ends(export_public, root, rel)

    @unittest.skipUnless(shutil.which('curl'), 'no curl')
    def test_downloads_refuse_plain_http(self):
        # curl with the download flags refuses an http URL (exit 1: unsupported protocol) before any connection
        import subprocess
        r = subprocess.run(['curl', '-L', *build_game.CURL_HTTPS, '-s', '-o', os.devnull, 'http://127.0.0.1:9/x'])
        self.assertEqual(r.returncode, 1)

    def ghidra(self, body, *args):
        """ghidra_run.run_with_log on a stand-in for Ghidra, with short waits; returns the seconds it took"""
        import time
        t0 = time.time()
        with unittest.mock.patch.object(ghidra_run, 'STALL_SECONDS', 6), unittest.mock.patch.object(ghidra_run, 'EXIT_SECONDS', 1, create=True), \
                unittest.mock.patch.object(ghidra_run, 'POLL_SECONDS', 0.2, create=True), contextlib.redirect_stdout(io.StringIO()):
            ghidra_run.run_with_log([sys.executable, '-u', '-c', 'import sys, time\n' + body, *(args or ['-readOnly'])], os.path.join(self.t, 'ghidra_t.log'))
        return time.time() - t0

    DONE = 'print("INFO  REPORT: Discarding changes to the following read-only file: /bblit2.exe (HeadlessAnalyzer)  ")\n'

    def test_ghidra_that_reported_its_end_but_never_exits(self):
        # stock Wine, 2026-12-22: Java's window toolkit hangs in its shutdown now and then after the finished run
        for last, args in ((self.DONE, ()), ('print("INFO  NanDecomp.java> NanDecomp done (GhidraScript)  ")\n', ()),
                           ('print("INFO  REPORT: Save succeeded for processed file: /bblit2.exe (HeadlessAnalyzer)  ")\n', ('-process',)),
                           ('print("INFO  REPORT: Import succeeded (HeadlessAnalyzer)  ")\n', ('-import',))):
            self.assertLess(self.ghidra(last + 'print("OpenJDK 64-Bit Server VM warning: x")\ntime.sleep(60)', *args), 5.5)

    def test_ghidra_that_hangs_before_its_end_still_fails(self):
        for body, args in (('print("INFO  REPORT: Save succeeded for: /bblit2.exe (HeadlessAnalyzer)")\n', ('-import',)),
                           ('print("INFO  DecompAll.java> DecompAll done (GhidraScript)  ")\n', ('-import',)),   # the project is not saved yet
                           ('print("INFO  REPORT: Execute script: RenderDecomp.java (HeadlessAnalyzer)")\n', ()),
                           (self.DONE + 'print("ERROR later")\n', ())):
            with self.assertRaises(SystemExit): self.ghidra(body + 'time.sleep(60)', *args)

    def test_ghidra_exit_code_still_counts(self):
        self.ghidra(self.DONE)
        with self.assertRaises(SystemExit): self.ghidra(self.DONE + 'sys.exit(1)')

    def test_a_function_the_decompiler_gave_up_on_is_not_a_finished_run(self):
        # "// failed" went into the output, the stage counted as done and every Retry failed on it
        with self.assertRaises(SystemExit) as e:
            self.ghidra('print("INFO  DecompAll.java> INCOMPLETE 00401000 time limit (GhidraScript)  ")\n' + self.DONE)
        self.assertEqual(e.exception.code, 6)
        self.assertEqual(ghidra_run.incomplete(os.path.join(self.t, 'ghidra_t.log')), ['00401000 time limit'])

    SLOW = 'print("INFO  DecompAll.java> INCOMPLETE 00401000 time limit (GhidraScript)  ")\n'

    def test_the_first_time_limit_ends_the_run(self):
        # a decompiler that hangs on every function would have run through all of them, 120 s each
        import time
        mark = os.path.join(self.t, 'next-function')
        t0 = time.time()
        with self.assertRaises(SystemExit) as e:
            self.ghidra(self.SLOW + 'time.sleep(12)\n__import__("os").mkdir(%r)\n' % mark + self.DONE)
        self.assertEqual(e.exception.code, 6)
        self.assertLess(time.time() - t0, 8)
        self.assertFalse(os.path.exists(mark))

    def test_only_a_whole_time_limit_line_ends_the_run(self):
        half = 'sys.stdout.write("INFO  DecompAll.java> INCOMPLETE 00401000 time li"); sys.stdout.flush(); time.sleep(3)\n'
        with self.assertRaises(SystemExit) as e: self.ghidra(half + 'print("mit (GhidraScript)  ")\n' + self.DONE)
        self.assertEqual(e.exception.code, 6)
        mark = os.path.join(self.t, 'ran-on')   # an error lets the run go on to its end, as before
        with self.assertRaises(SystemExit) as e:
            self.ghidra(self.SLOW.replace('time limit', 'error') + 'time.sleep(2)\n__import__("os").mkdir(%r)\n' % mark + self.DONE)
        self.assertEqual((e.exception.code, os.path.exists(mark)), (1, True))

    def test_a_clean_run_is_not_stopped(self):
        mark = os.path.join(self.t, 'to-the-end')
        self.ghidra('print("INFO  DecompAll.java> at 00401000 (GhidraScript)  ")\ntime.sleep(3)\n__import__("os").mkdir(%r)\n' % mark + self.DONE)
        self.assertTrue(os.path.exists(mark))

    def test_a_decompiler_error_is_not_answered_with_more_time(self):
        for why in ('error', 'exception'):
            with self.assertRaises(SystemExit) as e:
                self.ghidra('print("INFO  DecompAll.java> INCOMPLETE 00401000 %s (GhidraScript)  ")\n' % why + self.DONE)
            self.assertEqual(e.exception.code, 1)

    def test_every_script_reports_a_function_it_gave_up_on(self):
        n = 0
        sys.path.insert(0, os.path.join(build_game.ROOT, 'tools', 'game')); import a2mtools
        a, own = os.path.join(a2mtools.tools(), 'decompile', 'ghidra'), os.path.join(build_game.ROOT, 'tools', 'decompile', 'ghidra')
        for gh, f in [(a, x + '.java') for x in ('AddMissing', 'DecompAll', 'GlobalTypes', 'NanDecomp', 'RenderDecomp')] + [(own, x + '.java') for x in ('ApplyCrtSigs', 'ApplyComCalls')]:
            with open(os.path.join(gh, f), encoding='utf-8') as h: t = h.read()
            calls = t.count('.decompileFunction(')
            n += calls
            if calls:
                self.assertIn('INCOMPLETE', t, f)
                self.assertIn('RENOWHERE_DECOMPILE_SECONDS', t, f)
                # every decompile first says where it is: a quiet log would end a slow PC's run before its time limit
                self.assertEqual(len(re.findall(r'\bat\([^;]*\); DecompileResults \w+ ?= ?\w+\.decompileFunction\(', t)), calls, f)
        self.assertGreaterEqual(n, 6)

    def test_decompile_tries_again_with_more_time(self):
        def build(state, answers):
            b = build_game.Build.__new__(build_game.Build)
            b.state, b.logs, b.exe, b.cache, seen = state, self.t, 'x', self.t, []
            open(os.path.join(self.t, 'decompile.log'), 'w', newline='\n', encoding='utf-8').close()
            b.save, b.root, b.decomp = lambda: None, lambda n: n, lambda: os.path.join(self.t, 'decomp')
            def run(cmd, stage, cwd=None, ok=()):
                seen.append(int(cmd[cmd.index('--limit') + 1])); self.assertIn(6, ok); return answers.pop(0)
            b.run = run
            return b, seen
        with contextlib.redirect_stdout(io.StringIO()):
            b, seen = build({}, [0]); b.decompile(); self.assertEqual((seen, 'decompile_slow' in b.state), ([120], False))
            b, seen = build({}, [6, 0]); b.decompile(); self.assertEqual(seen, [120, 600])
            b, seen = build({}, [6, 6])
            with self.assertRaises(build_game.Fail): b.decompile()
            self.assertEqual(seen, [120, 600]); self.assertNotIn('decompile_note', b.state)
            b, seen = build(b.state, [0]); b.decompile(); self.assertEqual(seen, [1800])   # the player's Retry
            b, seen = build({'decompile_slow': True}, [6])
            with self.assertRaises(build_game.Fail) as e: b.decompile()
            self.assertIn('longest limit', str(e.exception))

    def test_a_run_that_cannot_be_stopped_ends_with_an_error(self):
        # taskkill failing: the wait after it had no limit
        import subprocess, time
        kill, left = subprocess.Popen.kill, []
        try:
            with unittest.mock.patch.object(ghidra_run, 'kill_tree', left.append), unittest.mock.patch.object(subprocess.Popen, 'kill', lambda p: None), \
                    unittest.mock.patch.object(ghidra_run, 'STOP_SECONDS', 0.5, create=True):
                for body in (self.DONE, 'print("INFO  working")\n'):
                    t0 = time.time()
                    with self.assertRaises(SystemExit): self.ghidra(body + 'time.sleep(25)')
                    self.assertLess(time.time() - t0, 15)
        finally:
            for p in left: kill(p); p.wait()

    def windows_fetch(self, fetcher, sha=None, curl=False):
        """Build.fetch as on Windows with one pinned tool: `fetcher` = the body of a stand-in for the launcher's
        `--download <url> <file>`; PATH holds no program at all, or only a curl that leaves a mark when it is started"""
        import hashlib
        data = b'tool bytes'
        b = build_game.Build.__new__(build_game.Build)
        b.cache, b.own = self.t, {}
        b.tools = {'ghidra': {'url': 'https://example.invalid/g.zip', 'sha256': sha or hashlib.sha256(data).hexdigest(), 'size': len(data)}}
        exe, path = os.path.join(self.t, 'fake launcher'), os.path.join(self.t, 'path')
        os.makedirs(path)
        for f, body in [(exe, fetcher)] + ([(os.path.join(path, 'curl'), 'open(%r, "wb").close(); sys.exit(1)' % os.path.join(self.t, 'curl-ran'))] if curl else []):
            with open(f, 'w', newline='\n', encoding='utf-8') as h: h.write('#!%s\nimport os, sys\n%s\n' % (sys.executable, body))
            os.chmod(f, 0o755)
        with unittest.mock.patch.object(build_game, 'WIN', True), unittest.mock.patch.object(build_game.time, 'sleep', lambda s: None), \
                unittest.mock.patch.dict(os.environ, {'PATH': path, 'REGRANWICH_FETCH': exe}), \
                contextlib.redirect_stdout(io.StringIO()):
            b.fetch()
        return os.path.join(self.t, 'downloads', 'g.zip')

    GOOD = 'assert sys.argv[1:3] == ["--download", "https://example.invalid/g.zip"], sys.argv\nopen(sys.argv[3], "wb").write(b"tool bytes")'

    @unittest.skipIf(os.name == 'nt', 'the stand-in is a script with a shebang')
    def test_windows_downloads_need_no_curl(self):
        # stock Wine, 2026-12-22: "ghidra: no curl to download it" on a system without curl.exe
        with open(self.windows_fetch(self.GOOD), 'rb') as f: self.assertEqual(f.read(), b'tool bytes')

    @unittest.skipIf(os.name == 'nt', 'the stand-in is a script with a shebang')
    def test_windows_downloads_never_start_curl(self):
        # always the launcher's downloader, also where curl exists (else Windows 11 never runs this path)
        self.assertTrue(os.path.isfile(self.windows_fetch(self.GOOD, curl=True)))
        self.assertFalse(os.path.exists(os.path.join(self.t, 'curl-ran')))

    @unittest.skipIf(os.name == 'nt', 'the stand-in is a script with a shebang')
    def test_windows_download_is_retried(self):
        n = os.path.join(self.t, 'tries')
        self.windows_fetch('open(%r, "ab").write(b"x")\nif os.path.getsize(%r) < 3: sys.exit("broke off")\n%s' % (n, n, self.GOOD))
        self.assertEqual(os.path.getsize(n), 3)

    @unittest.skipIf(os.name == 'nt', 'the stand-in is a script with a shebang')
    def test_windows_download_failures_are_reported(self):
        for body, sha, text in [('sys.exit("the server answered HTTP 404")', None, 'HTTP 404'), (self.GOOD, '0' * 64, 'checksum')]:
            self.t = tempfile.mkdtemp(dir=self.t)
            with self.assertRaises(build_game.Fail) as e: self.windows_fetch(body, sha)
            self.assertIn(text, str(e.exception))
            self.assertFalse(os.path.exists(os.path.join(self.t, 'downloads', 'g.zip')))
            self.assertTrue(os.path.isfile(os.path.join(self.t, 'downloads', 'MISSING.txt')))

    def linux_build(self, sdl=True, tool=(), pinned=True):
        """a Build with a stand-in SDL3 and (pinned) an unpacked Zig, in a folder whose name has a space and a quote"""
        import argparse
        cache = os.path.join(self.t, "it's a cache")
        lib = os.path.join(self.t, 'libSDL3.so.0')
        with open(lib, 'wb') as f: f.write(b'sdl')
        b = build_game.Build(argparse.Namespace(cache=cache, out=os.path.join(self.t, 'out'), exe='x', tool=list(tool), sdl=lib if sdl else None))
        z = os.path.join(cache, 'tools', 'zig-linux', 'zig-x')
        if pinned:
            os.makedirs(z)
            with open(os.path.join(z, 'zig'), 'w', newline='\n', encoding='utf-8') as f: f.write('#!/bin/sh\nprintf "%s|" "$@"\n')
            os.chmod(os.path.join(z, 'zig'), 0o755)
        return b

    @unittest.skipIf(os.name == 'nt', 'Linux only')
    def test_linux_links_with_zig_and_the_packages_sdl(self):
        import subprocess
        b = self.linux_build()
        self.assertIn('zig-linux', b.fetched())
        e = b.env()
        out = subprocess.run([e['CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER'], '-o', 'a b'], capture_output=True, text=True).stdout
        self.assertEqual(out, 'cc|-target|x86_64-linux-gnu.%s|-o|a b|' % build_game.GLIBC)
        flags = e['CARGO_ENCODED_RUSTFLAGS'].split('\x1f')
        self.assertEqual(flags[-2:], ['-Lnative=' + os.path.join(b.cache, 'sdl'), '-Clink-arg=-Wl,-rpath,$ORIGIN/lib'])
        self.assertTrue(e['CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER'].endswith('cc'))   # else rustc talks to it as to ld
        self.assertEqual(e['SDL3_NO_PKG_CONFIG'], '1')
        self.assertEqual(len(b.link_id()), 3)

    @unittest.skipIf(os.name == 'nt', 'Linux only')
    def test_linux_source_build_keeps_the_systems_cc(self):
        b = self.linux_build(sdl=False)
        self.assertNotIn('zig-linux', b.fetched())
        e = b.env()
        for k in ('CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER', 'SDL3_NO_PKG_CONFIG'): self.assertEqual(e.get(k), os.environ.get(k))
        self.assertNotIn('rpath', e['CARGO_ENCODED_RUSTFLAGS'])
        self.assertEqual(b.link_id(), [])

    @unittest.skipIf(os.name == 'nt', 'Linux only')
    def test_linux_own_cc_links_with_the_packages_sdl(self):
        d = os.path.join(self.t, 'mine', 'bin')
        os.makedirs(d)
        with open(os.path.join(d, 'cc'), 'w', newline='\n', encoding='utf-8') as f: f.write('#!/bin/sh\necho "cc (GCC) 14.2.0"\n')
        os.chmod(os.path.join(d, 'cc'), 0o755)
        b = self.linux_build(tool=['linker=' + os.path.dirname(d)], pinned=False)
        with contextlib.redirect_stdout(io.StringIO()) as out: b.check_own()
        self.assertIn('TOOL linker warn 14.2.0', out.getvalue())
        self.assertNotIn('zig-linux', b.fetched())
        e = b.env()
        self.assertEqual(e['CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER'], os.path.join(d, 'cc'))
        self.assertIn('rpath', e['CARGO_ENCODED_RUSTFLAGS'])

    @unittest.skipIf(os.name == 'nt', 'Linux only')
    def test_linux_without_the_zig_download(self):
        # curl fails: with a cc on the system it links the game, without one the build stops and names the missing file
        for cc in (True, False):
            self.t = tempfile.mkdtemp(dir=self.t)
            b = self.linux_build(pinned=False)
            b.tools = {'zig-linux': b.tools['zig-linux']}
            path = os.path.join(self.t, 'path')
            os.makedirs(path)
            for n in ['curl'] + ['cc'] * cc:
                with open(os.path.join(path, n), 'w', newline='\n', encoding='utf-8') as f: f.write('#!/bin/sh\nexit 6\n')
                os.chmod(os.path.join(path, n), 0o755)
            with unittest.mock.patch.dict(os.environ, {'PATH': path}), unittest.mock.patch.object(build_game.time, 'sleep', lambda s: None), \
                    contextlib.redirect_stdout(io.StringIO()) as out:
                if cc:
                    b.fetch()
                    self.assertIn('TOOL linker warn cc', out.getvalue())
                    self.assertIsNone(b.linker())
                    self.assertEqual(b.fetched(), {})
                    self.assertEqual(b.link_id()[0], 'cc')
                    without, self.t = b.link_id(), tempfile.mkdtemp(dir=self.t)
                    self.assertNotEqual(self.linux_build().link_id(), without)   # a later build with Zig links again
                    self.assertIn('rpath', b.env()['CARGO_ENCODED_RUSTFLAGS'])
                else:
                    with self.assertRaises(build_game.Fail): b.fetch()
                    self.assertIn('MISSING zig-x86_64', out.getvalue())

    @unittest.skipIf(os.name == 'nt', 'Linux only')
    def test_linux_zig_with_a_wrong_checksum_or_another_tool_missing(self):
        # never the cc: a downloaded file that is not the pinned one, and any other tool that cannot be downloaded
        path = os.path.join(self.t, 'path')
        os.makedirs(path)
        for curl, tool, text in (('for a; do o=$p; p=$a; [ "$o" = -o ] && echo other > "$a"; done; exit 0', 'zig-linux', 'checksum'), ('exit 6', 'jdk-linux', 'could not be downloaded. Check the internet connection')):
            self.t = tempfile.mkdtemp(dir=self.t)
            b = self.linux_build(pinned=False)
            b.tools = {tool: b.tools[tool]}
            for n, body in (('curl', curl), ('cc', 'exit 0')):
                with open(os.path.join(path, n), 'w', newline='\n', encoding='utf-8') as f: f.write('#!/bin/sh\n%s\n' % body)
                os.chmod(os.path.join(path, n), 0o755)
            with unittest.mock.patch.dict(os.environ, {'PATH': path}), unittest.mock.patch.object(build_game.time, 'sleep', lambda s: None), \
                    contextlib.redirect_stdout(io.StringIO()) as out, self.assertRaises(build_game.Fail) as e:
                b.fetch()
            self.assertIn(text, str(e.exception))
            self.assertNotIn('TOOL', out.getvalue())
            self.assertEqual([f for f in os.listdir(os.path.join(b.cache, 'downloads')) if f != 'MISSING.txt'], [])

    def test_an_identical_decompile_is_not_made_a_third_time(self):
        import build_game as bg
        for contents, attempts in ((['a', 'a', 'a'], 2), (['a', 'b', 'a'], 3)):
            made = []
            with tempfile.TemporaryDirectory() as t:
                b = bg.Build.__new__(bg.Build)
                def staged(name, key, fn, have=None):
                    if name == 'decompile':
                        os.makedirs(os.path.join(t, 'decomp', 'dectree'), exist_ok=True)
                        with open(os.path.join(t, 'decomp', 'dectree', 'f.c'), 'w') as f: f.write(contents[len(made)])
                        made.append(1)
                    elif name == 'gen': raise bg.DecompileDiffers('x')
                b.a = unittest.mock.Mock(only=None); b.tools = {}; b.own = {}; b.state = {}; b.exe_sha = b.toolchain = 'x'; b.logs = t; b.cache = t
                b.staged = staged; b.own_rust = lambda: None; b.manifest = lambda: __file__; b.decomp = lambda: os.path.join(t, 'decomp'); b.drop_decompile = lambda: None
                with unittest.mock.patch.object(bg, 'gen_matches', return_value=False), contextlib.redirect_stdout(io.StringIO()), self.assertRaises(bg.Fail) as e: b.main()
                self.assertIn('in %d attempts' % attempts, str(e.exception)); self.assertEqual(len(made), attempts)

    def test_decompiled_files_get_unix_line_ends(self):
        sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'decompile'))
        import decompile_all
        with tempfile.TemporaryDirectory() as t:
            os.makedirs(os.path.join(t, 'dec2'))
            for n, b in (('dec2/a.c', b'x\r\ny\r\n'), ('dec2/b.c', b'x\ny\n'), ('g.tsv', b'1\t2\r\n')): open(os.path.join(t, n), 'wb').write(b)
            self.assertEqual(decompile_all.unix_lines(t, ('dec2', 'g.tsv')), 2)
            self.assertEqual([open(os.path.join(t, n), 'rb').read() for n in ('dec2/a.c', 'dec2/b.c', 'g.tsv')], [b'x\ny\n', b'x\ny\n', b'1\t2\n'])

    def test_disk_space_counts_what_the_cache_already_holds(self):
        import build_game as bg, types
        with tempfile.TemporaryDirectory() as t:
            exe = os.path.join(t, 'bblit2.exe'); open(exe, 'wb').write(b'x')
            for held, refused, update in ((0, True, False), (2 << 30, True, False), (3 << 30, False, False), (0, False, True)):   # 4 GiB free, 6.5 GB needed: an empty cache is refused, one with 3 GiB of downloads is not
                b = types.SimpleNamespace(cache=t, exe=exe, check_own=lambda: None, tools_here=lambda: update, target_dir=lambda: os.path.join(t, 'target'), edition=lambda: None)
                with unittest.mock.patch.object(bg.shutil, 'disk_usage', return_value=types.SimpleNamespace(free=4 << 30)), unittest.mock.patch.object(bg, 'dir_size', return_value=held):
                    with self.assertRaises(bg.Fail) as e:   # past the space check it stops at the (wrong) game file
                        bg.Build.preflight(b)
                self.assertEqual('not enough free disk space' in str(e.exception), refused)

    def test_a_full_disk_is_said_plainly_and_records_stay_whole(self):
        import build_game as bg, types, errno
        with tempfile.TemporaryDirectory() as t:
            low = bg.LowDisk.__new__(bg.LowDisk); low.folders = [t]; low.least = (3 << 30, t)
            use = lambda n: unittest.mock.patch.object(bg.shutil, 'disk_usage', return_value=types.SimpleNamespace(free=n))
            with use(3 << 30):
                self.assertIsNone(low.full(bg.Fail('gen failed'), t))   # space enough: the failure's own words stay
                self.assertIn('the disk is full', low.full(OSError(errno.ENOSPC, 'x'), t))
                low.least = (4096, t)   # a program of the build failed and took its half-written file away again
                self.assertRegex(low.full(bg.Fail('cargo failed'), t), r'the disk is full \(.*\)\. Free at least 3\.3 GB more there')
            f = os.path.join(t, 'state.json'); bg.write_whole(f, '{"a": 1}')
            real = open
            def broken(p, *a, **k):
                h = real(p, *a, **k); h.write = lambda s: (_ for _ in ()).throw(OSError(errno.ENOSPC, 'full')); return h
            with unittest.mock.patch('builtins.open', broken), self.assertRaises(OSError):
                bg.write_whole(f, '{"a": 2}')
            self.assertEqual(real(f).read(), '{"a": 1}')

    def test_a_broken_download_goes_on(self):
        import build_game as bg, types, hashlib
        body = bytes(range(256)) * 40
        with tempfile.TemporaryDirectory() as t:
            dl = os.path.join(t, 'downloads'); os.makedirs(dl); part = os.path.join(dl, 'x.zip.part'); calls = []
            # a downloader that gets 3000 bytes further each time and breaks off, and goes on from what is there
            prog = os.path.join(t, 'dl.py'); open(prog, 'w').write("import sys,os\nb=bytes(range(256))*40; p=sys.argv[-1]; h=os.path.getsize(p) if os.path.exists(p) else 0\nopen(p,'ab').write(b[h:h+4000]); sys.exit(os.path.getsize(p)<len(b))")
            tool = {'url': 'https://example.invalid/x.zip', 'sha256': hashlib.sha256(body).hexdigest(), 'size': len(body)}
            b = types.SimpleNamespace(cache=t, fetched=lambda: {'x': tool}, without_zig=lambda n: False, offline=lambda d, why: (_ for _ in ()).throw(bg.Fail(why)))
            b.download = lambda cmd, *a: (calls.append(1), bg.Build.download(b, [sys.executable, prog, part], *a))[1]
            quick = unittest.mock.patch.object(bg.time, 'sleep', lambda s: None)
            for before in (b'', b'wrong' * 700, body, body + b'more'):   # nothing there; a damaged part; a whole one not yet renamed; one that is too long
                calls.clear()
                if before: open(part, 'wb').write(before)
                with quick: bg.Build.fetch(b)
                f = os.path.join(dl, 'x.zip'); self.assertEqual(open(f, 'rb').read(), body); os.remove(f)
                self.assertEqual(len(calls), {5 * 700: 2, len(body): 0}.get(len(before), 1))
            tool['sha256'] = 'no'
            with quick, self.assertRaises(bg.Fail) as e: bg.Build.fetch(b)
            self.assertIn('does not match', str(e.exception))

    # what the long steps show (2026-12-26: steps 5 to 7 looked as if they hung)
    def append(self, path, text):
        with open(path, 'a', encoding='utf-8') as f: f.write(text)

    def test_a_log_is_read_by_whole_lines_and_never_fails(self):
        with tempfile.TemporaryDirectory() as t:
            p = os.path.join(t, 'x.log'); self.assertEqual(build_game.Tail(p).lines(), [])
            with open(p, 'wb') as f: f.write(b'old\n')
            tail = build_game.Tail(p)
            with open(p, 'ab') as f:
                f.write(b'one\r\ntwo'); f.flush(); self.assertEqual([l.strip() for l in tail.lines()], ['one'])
                f.write(b' and a half\n\xff\n'); f.flush(); self.assertEqual(tail.lines(), ['two and a half', '\ufffd'])
            with unittest.mock.patch('builtins.open', side_effect=PermissionError(13, 'locked')): self.assertEqual(tail.lines(), [])
            os.remove(p); self.assertEqual(tail.lines(), [])

    def test_the_share_never_goes_back_and_is_never_whole(self):
        given = [0.1, 0.5, 0.3, None, 1.0, 7.0, -1.0]
        def share(t):
            if t == 7: raise OSError('gone')
            return given[int(t)] if t < 7 else None
        w = build_game.Watch('cargo', share); shown = [w.line(t).split(' ') for t in range(9)]; n = [int(x[2]) for x in shown]
        self.assertEqual(n, sorted(n)); self.assertTrue(0 < n[0] < n[-1] < 1000); self.assertEqual({x[3] for x in shown}, {'1000'}); self.assertEqual(shown[8][4:], ['0:08'])
        w = build_game.Watch('decompile', lambda t: 0.0, again=True, low=0.6); self.assertEqual(w.line(3725), 'PROGRESS decompile 600 1000 again 1:02:05')
        self.assertEqual(build_game.Watch('rust', lambda t: None).line(61), 'PROGRESS rust 0 0 1:01')
        x = [build_game.ease(k / 10) for k in range(100)]; self.assertEqual(x, sorted(x)); self.assertTrue(x[-1] < 0.981)

    def test_the_watch_ends_with_its_step(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            with self.assertRaises(build_game.Fail), build_game.Watch('gen', lambda t: 0.5, every=0.01): time.sleep(0.2); raise build_game.Fail('x')
            n = out.getvalue().count('\n'); time.sleep(0.05)
        self.assertGreater(n, 1); self.assertEqual(out.getvalue().count('\n'), n)
        with unittest.mock.patch.object(build_game, 'say', side_effect=BrokenPipeError()), build_game.Watch('gen', lambda t: 0.5, every=0.01) as w: time.sleep(0.1)
        self.assertFalse(w.thread.is_alive())

    def test_the_decompile_moves_with_its_stages_and_files(self):
        with tempfile.TemporaryDirectory() as t:
            log = os.path.join(t, 'd.log'); open(log, 'w').close(); share = build_game.decompile_share(build_game.Tail(log), t); add = lambda s: self.append(log, s)
            def files(d, a, b):
                os.makedirs(os.path.join(t, d), exist_ok=True)
                for i in range(a, b): open(os.path.join(t, d, '%d.c' % i), 'w').close()
            got = [share(1)]; add('16:03:41 STAGE 1-import start\n'); got += [share(2), share(40), share(400)]; files('dec2', 0, 700); got.append(share(401)); files('dec2', 700, 1386); got.append(share(402))
            self.assertLess(got[3], 0.13); self.assertAlmostEqual(got[5], 180 / 651 * 0.95, 3)   # no files yet: not further than where they begin
            for k, n in enumerate('2-globals 3-nan 4-crtsigs 5-importsigs 6-calls 7-gamesigs 8-render'.split()): add('16:06:41 STAGE %s start\n' % n); got.append(share(420 + 60 * k)); got.append(share(450 + 60 * k))
            files('dec3', 0, 940); got.append(share(900)); self.assertEqual(got, sorted(got)); self.assertGreater(got[-1], 0.98); self.assertLess(got[-1], 1.0)

    def test_generating_and_compiling_move(self):
        with tempfile.TemporaryDirectory() as t:
            log = os.path.join(t, 'c.log'); open(log, 'w').close(); add = lambda s: self.append(log, s)
            share = build_game.gen_share(build_game.Tail(log)); a = share(1); add('PROGRESS translate 500 1046\nPROGRESS translate x\nPROGRESS translate 7 0\n'); self.assertTrue(a < 0.4 < share(2) < 0.5)
            done = []; share = build_game.cargo_share(build_game.Tail(log), 100, lambda: bool(done)); self.assertIsNone(share(30)); add('    Updating crates.io index\n'); self.assertIsNone(share(40))
            got = []
            for i in range(build_game.LIBRARIES): add('   Compiling x%d v1\n' % i); got.append(share(41 + i / 10))
            got += [share(60 + k) for k in range(40)]; done.append(1); got += [share(100 + k) for k in range(300)]
            best = [max(got[:i + 1]) for i in range(len(got))]; self.assertLess(best[-1], 0.985); self.assertTrue(0.45 < got[len(got) - 299] < 0.7)
            self.assertGreater(best[-200] - best[-290], 0.1)   # it moves while the last large part compiles
            # four cores: the first large part ends late, at 500 of 769 seconds; from there on it still moves all the time
            open(log, 'w').close(); done.clear(); share = build_game.cargo_share(build_game.Tail(log), 650, lambda: bool(done)); got = []
            for s in range(770):
                if s < 180: add('   Compiling y v1\n' * (s * build_game.LIBRARIES // 180 - (s - 1) * build_game.LIBRARIES // 180 if s else 1))
                if s == 500: done.append(1)
                got.append(share(s) or 0)
            self.assertEqual(got, sorted(got)); self.assertTrue(all(got[s + 60] - got[s] > 0.008 for s in range(0, 700, 10)), [round(got[s], 3) for s in range(0, 770, 60)]); self.assertLess(got[-1], 0.985)

    def test_what_a_step_took_is_only_a_hint(self):
        b = build_game.Build.__new__(build_game.Build)
        for s in ({}, {'seconds': 3}, {'seconds': {'cargo': 'x'}}, {'seconds': {'cargo': -1}}): b.state = s; self.assertEqual(b.seconds('cargo'), 0)
        b.state = {'fetch': 'k'}; b.seconds('cargo', 12.34); self.assertEqual((b.seconds('cargo'), b.state), (12.3, {'fetch': 'k', 'seconds': {'cargo': 12.3}}))

    def test_glibc_floor(self):
        # below 2.29 the old pow / exp / log are linked, whose last bit can differ
        self.assertGreaterEqual(tuple(int(x) for x in build_game.GLIBC.split('.')), (2, 29))

    def test_install_hints(self):
        f = os.path.join(self.t, 'os-release')
        for text, what, want in (('ID=arch\n', 'cc', ' (sudo pacman -S --needed gcc)'), ('ID="nobara"\nID_LIKE="rhel fedora"\n', 'curl', ' (sudo dnf install curl)'),
                                 ('ID=ubuntu\nID_LIKE=debian\n', 'cc', ' (sudo apt install gcc libc6-dev)'), ('ID=steamos\nID_LIKE=arch\n', 'cc', ''), ('ID=other\n', 'cc', ''), ('', 'curl', '')):
            with open(f, 'w', newline='\n', encoding='utf-8') as h: h.write(text)
            self.assertEqual(build_game.install_hint(what, f), want, text)
        self.assertEqual(build_game.install_hint('cc', f + '-none'), '')

    @unittest.skipIf(os.name == 'nt', 'Linux only')
    def test_ends_with_the_launcher(self):
        import subprocess, time
        code = 'import sys, subprocess; sys.path.insert(0, sys.argv[1]); import build_game as b; b.end_with_launcher(); print("up", flush=True); subprocess.run(["sleep", "60"])'
        for close in (True, False):
            p = subprocess.Popen([sys.executable, '-c', code, os.path.dirname(os.path.abspath(build_game.__file__))], stdin=subprocess.PIPE, stdout=subprocess.PIPE, start_new_session=True)
            self.assertEqual(p.stdout.readline(), b'up\n')
            time.sleep(0.3)
            if close:
                p.stdin.close()
                p.wait(10)
                self.assertEqual(p.stdout.read(), b'')   # the sleep held this pipe too: it is gone as well
            else:   # an open input: it goes on
                with self.assertRaises(subprocess.TimeoutExpired): p.wait(1)
                os.killpg(p.pid, 15)
                p.stdin.close()
                p.wait(10)
            p.stdout.close()

    def test_one_build_at_a_time(self):
        c = os.path.join(self.t, 'cache')
        f = build_game.lock_cache(c)
        with self.assertRaises(build_game.Fail) as e: build_game.lock_cache(c)
        self.assertIn('another build is still running', str(e.exception))
        f.close()
        build_game.lock_cache(c).close()

    @unittest.skipIf(os.name == 'nt', 'Linux only')
    def test_no_connection_is_said_plainly(self):
        b = self.linux_build()
        os.makedirs(b.logs, exist_ok=True)
        dns = 'error: error downloading file: client error (Connect): dns error: Temporary failure in name resolution'
        def fail(text, stage):
            with self.assertRaises(build_game.Fail) as e: b.run(['/bin/sh', '-c', 'echo "$1"; exit 1', 'sh', text], stage)
            return str(e.exception)
        self.assertIn('Rust could not be downloaded; check the internet connection', fail(dns, 'rust'))
        self.assertIn('exit 1', fail('error: component missing', 'rust'))   # the first try's message in the same log does not count
        self.assertIn('check the internet connection', fail('curl: (6) Could not resolve host: index.crates.io', 'cargo'))
        self.assertIn('exit 1', fail('error[E0425]: cannot find value', 'cargo'))

    def test_unpacking_leaves_out_what_the_build_does_not_need(self):
        import zipfile
        b = build_game.Build.__new__(build_game.Build)
        b.cache, b.own = self.t, {}
        b.tools = {'ghidra': {'url': 'https://example.invalid/g.zip', 'unpack': 'zip', 'leave_out': ['Ghidra/Debug/', 'docs/']}}
        os.makedirs(os.path.join(self.t, 'downloads'))
        with zipfile.ZipFile(os.path.join(self.t, 'downloads', 'g.zip'), 'w') as z:
            for n in ('g/Ghidra/Debug/x/long', 'g/Ghidra/Features/a', 'g/docs/b', 'g/support/docs/c'): z.writestr(n, n)
        with contextlib.redirect_stdout(io.StringIO()): b.unpack()
        r = b.root('ghidra')
        self.assertEqual(sorted(os.path.relpath(os.path.join(d, f), r) for d, _, fs in os.walk(r) for f in fs), ['Ghidra/Features/a', 'support/docs/c'])
        self.assertTrue(b.unpacked('ghidra', b.tools['ghidra']))

    def test_long_folders_on_windows(self):
        self.assertEqual(build_game.verbatim('C:\\a\\b', True), '\\\\?\\C:\\a\\b')
        self.assertEqual(build_game.verbatim('\\\\nas\\x', True), '\\\\?\\UNC\\nas\\x')
        self.assertEqual(build_game.verbatim('\\\\?\\C:\\a', True), '\\\\?\\C:\\a')
        self.assertEqual(build_game.verbatim('/a/b', False), '/a/b')
        with open(os.path.join(os.path.dirname(build_game.__file__), '..', '..', 'port', 'launcher', 'src', 'build.rs'), encoding='utf-8') as f:
            self.assertEqual(build_game.MAX_CACHE, 258 - int(re.search(r'BUILD_INNER: usize = (\d+);', f.read())[1]))   # the launcher has the same limit

    def test_unpacks_tar_xz(self):
        import tarfile
        b = build_game.Build.__new__(build_game.Build)
        b.cache, b.own = self.t, {}
        b.tools = {'zig-linux': {'url': 'https://example.invalid/z.tar.xz', 'unpack': 'tar.xz'}}
        os.makedirs(os.path.join(self.t, 'downloads'))
        with tarfile.open(os.path.join(self.t, 'downloads', 'z.tar.xz'), 'w:xz') as tf:
            i = tarfile.TarInfo('zig-x/zig'); i.size, i.mode = 3, 0o755
            tf.addfile(i, io.BytesIO(b'zig'))
        with contextlib.redirect_stdout(io.StringIO()): b.unpack()
        self.assertTrue(os.access(os.path.join(b.root('zig-linux'), 'zig'), os.X_OK))
        zig, archive = os.path.join(b.root('zig-linux'), 'zig'), os.path.join(self.t, 'downloads', 'z.tar.xz')
        # whole tools stay; one with a damaged or lost file is unpacked again, and needs its archive for it
        self.assertTrue(b.unpacked('zig-linux', b.tools['zig-linux']))
        os.unlink(zig)
        self.assertFalse(b.unpacked('zig-linux', b.tools['zig-linux']))
        with contextlib.redirect_stdout(io.StringIO()): b.unpack()
        self.assertTrue(os.access(zig, os.X_OK))
        with open(archive, 'wb') as f: f.write(b'')
        with contextlib.redirect_stdout(io.StringIO()): b.unpack()
        os.unlink(zig)
        with self.assertRaises(build_game.Fail), contextlib.redirect_stdout(io.StringIO()): b.unpack()

    @unittest.skipIf(os.name == 'nt', 'Linux only')
    def test_ending_the_build_ends_ghidra(self):
        # Ghidra has a session of its own: the signal for the build's group does not reach it
        import signal, subprocess, time
        mark, log = os.path.join(self.t, 'pid'), os.path.join(self.t, 'g.log')
        inner = 'import os, time; open(%r, "w").write(str(os.getpid())); time.sleep(60)' % mark
        code = 'import sys; sys.path.insert(0, %r); import ghidra_run; ghidra_run.run_with_log([sys.executable, "-c", %r], %r)' % (os.path.dirname(ghidra_run.__file__), inner, log)
        p = subprocess.Popen([sys.executable, '-c', code], start_new_session=True)
        for _ in range(100):
            if os.path.exists(mark) and open(mark).read(): break
            time.sleep(0.05)
        ghidra = int(open(mark).read())
        os.killpg(p.pid, signal.SIGTERM)
        self.assertEqual(p.wait(timeout=10), 128 + signal.SIGTERM)
        for _ in range(100):
            try: os.kill(ghidra, 0)
            except ProcessLookupError: return
            time.sleep(0.05)
        os.kill(ghidra, 9)
        self.fail('Ghidra ran on')

    def test_too_little_memory_is_said_first(self):
        self.assertGreater(build_game.memory(), 1 << 28)

    def test_a_failed_step_brings_its_last_line(self):
        b = self.linux_build() if os.name != 'nt' else self.skipTest('Linux only')
        os.makedirs(b.logs, exist_ok=True)
        with self.assertRaises(build_game.Fail) as e: b.run(['/bin/sh', '-c', 'echo first; echo "Ghidra could not start."; exit 3'], 'decompile')
        self.assertIn('decompile failed (exit 3): Ghidra could not start. See ', str(e.exception))

    def setUp(self):
        self.t = tempfile.mkdtemp(prefix='regranwich-buildfiles-')
        self.addCleanup(lambda: build_game.rmtree_rw(self.t, ignore_errors=True))

    def test_plain_rmtree_fails_rmtree_rw_works(self):
        if os.name != 'nt' and os.geteuid() == 0: self.skipTest('root ignores permissions')
        p = readonly_tree(self.t)
        with self.assertRaises(OSError): shutil.rmtree(p)
        for mod in (build_game, ghidra_run):
            p = readonly_tree(tempfile.mkdtemp(dir=self.t))
            mod.rmtree_rw(p)
            self.assertFalse(os.path.exists(p), mod.__name__)

    def test_ignore_errors_on_a_missing_tree(self):
        build_game.rmtree_rw(os.path.join(self.t, 'none'), ignore_errors=True)
        with self.assertRaises(OSError): build_game.rmtree_rw(os.path.join(self.t, 'none'))

    def test_copyfile_drops_the_read_only_mode(self):
        src = os.path.join(self.t, 'store.exe')
        with open(src, 'wb') as f: f.write(b'MZ')
        os.chmod(src, stat.S_IREAD)
        dst = os.path.join(self.t, 'copy.exe')
        shutil.copyfile(src, dst)   # as ghidra_run.py step 2
        self.assertTrue(os.access(dst, os.W_OK))


if __name__ == '__main__':
    unittest.main()
