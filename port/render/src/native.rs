//! NativeHost: the game's host trait on native hosts. Hand-written methods are `h_<trait method>`; the
//! trait impl itself is generated (native_gen.rs, tools/game/gen_native_host.py) and traps for methods not written
//! yet. Every file and heap call writes one call-log line exactly as the capture's hook table row for it
//! (tools/game/fnhooks_eu.tsv: arguments, return value, hash rule), so a native run compares with a reference capture
//! line for line (tools/game/calls_canon.py; raw in scripted-placement gate runs).
//! Heap errors are gate failures: they stop the run loudly.

use crate::calllog::{fnv1a64, hx, qs, CallLog, Tail};
use crate::heap::Heap;
use std::{cell::RefCell, rc::Rc};
use crate::loadio::LoadIo;
use crate::win32::Win32;
use crate::strings::Strings;
use crate::registry::Registry;
use sim::mem::Mem;

pub struct NativeHost {
    pub io: LoadIo,
    /// shared with the runner, whose step hook dumps it between host calls
    pub heap: Rc<RefCell<Heap>>,
    pub log: CallLog,
    pub win: Win32,
    /// the exe's string resources (set by the runner from the installed exe)
    pub strings: Strings,
    /// the game's registry (the capture prefix's values)
    pub registry: Registry,
    /// the virtual system directory of the GL driver probe
    pub sysdir: crate::sysdir::SysDir,
    /// GL loader modules and entry tokens
    pub modules: crate::modules::Modules,
    /// the process environment the game changes (_putenv): name -> address of `NAME=value` in the host region
    pub env: Vec<(String, u32)>,
    env_next: u32,
    /// the recording GL host (gl.rs) until the GL render host draws
    pub gl: crate::gl::RecordingGl,
    /// the run clock (a2m-clocklaw, the capture's law and parameters); every host call runs on the game thread
    pub clock: Rc<a2m_clocklaw::Clock>,
    /// the DirectInput host (pad-file replay, as the capture's proxy)
    pub dinput: crate::dinput::DInput,
    pub dsound: crate::dsound::DSound,
    /// GetKeyNameTextA(scan << 16, buf, 15) as measured in the capture's display (tools/game/keynames_probe.sh): scan -> the bytes Wine wrote (up to its 0)
    pub keynames: std::collections::HashMap<u32, Vec<u8>>,
    /// gate runs: the reference capture's anchored message log (msgreplay.rs); None = plain message behaviour
    pub replay: Option<crate::msgreplay::Replay>,
    /// the software GDI of GDI-drawn screens (gdi.rs; the window DC draws on its window surface)
    pub gdi: crate::gdi::Gdi,
    /// heap and sound memory reported last (4 MB steps)
    used: (u32, u32),
    /// TrueType faces registered with AddFontResourceA (text.rs)
    pub fonts: crate::text::Fonts,
    /// computed text metrics vs the reference log (GetTextExtentPoint32A sizes, DrawTextA heights / DT_CALCRECT rects)
    pub text_agree: (u32, u32, Vec<String>),
    /// main-thread PeekMessageA calls so far (the capture proxy's anchor count, A2M_MSG_SCRIPT / dump anchors)
    pub anchor: u64,
    /// live runs (playable build): the window, its input and the GDI presenter; None in gate and dry runs
    pub live: Option<crate::liveinput::Live>,
    /// the GDI text law of this run (a2m-gdi): Wine for gate and dry runs (the references were recorded under Wine),
    /// Windows for live runs (the original platform); no default
    pub text_law: Option<crate::text::Law>,
}

/// The runner's hook at every message-pump anchor (before PeekMessageA answers): anchor-keyed dumps (M2a).
pub static ANCHOR_HOOK: std::sync::OnceLock<fn(&mut Mem, u64, &crate::gdi::Surface)> = std::sync::OnceLock::new();

/// A RECT at `p` as the capture's fnhook shows it (`{l,t,r,b}`; NULL for 0).
fn rect_s(mem: &Mem, p: u32) -> String {
    if p == 0 { return "NULL".into(); }
    let w = |k: u32| mem.read_bytes(p + 4 * k, 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0);
    format!("{{{},{},{},{}}}", w(0), w(1), w(2), w(3))
}
/// A LOGFONTA at `p` as fnhook shows it: `{height,width,weight,italic,charset,quality,"face"}`.
fn logfont_s(mem: &Mem, p: u32) -> String {
    if p == 0 { return "NULL".into(); }
    let w = |o: u32| mem.read_bytes(p + o, 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0);
    let b = |o: u32| mem.u8(p + o);
    format!("{{{},{},{},{},{},{},{}}}", w(0), w(4), w(16), b(20), b(23), b(26), qs(&mem.cstr_bytes(p + 28)))
}
fn put_words(mem: &mut Mem, p: u32, v: &[i32]) { for (k, x) in v.iter().enumerate() { mem.write_bytes(p + 4 * k as u32, &x.to_le_bytes()); } }

fn s(mem: &Mem, p: u32) -> String { if p == 0 { "NULL".into() } else { qs(&mem.cstr_bytes(p)) } }

/// hash rule `A<k>*R` / `A<k>*R*A<m>` of the hook table: bytes at `buf`, `len` long, when the rule applies
fn bytes_tail(mem: &Mem, buf: u32, len: Option<u32>) -> Tail {
    match len {
        Some(n) if n != 0 && buf != 0 => match mem.read_bytes(buf, n as usize) { Some(b) => Tail::Hash(fnv1a64(&b)), None => Tail::Dash },
        _ => Tail::Dash,
    }
}

/// Real play: the renderer the game starts with (0x639b44, kept in config.pc) is always "with 3D card" (2). Its software renderer ("without 3D card", 1)
/// is not part of the port, and a config.pc that names it must not stop the start.
pub fn choose_renderer(mem: &mut Mem) {
    if mem.u32(0x639b44) != 2 { eprintln!("renderer {} is not part of the port: OpenGL", mem.u32(0x639b44)); mem.write_bytes(0x639b44, &2u32.to_le_bytes()); }
}
/// REGRANWICH_DIAG_TOUR: load number << 8 | level just asked for
pub static TOUR: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub static REAL_PLAY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// what two areas (left, top, right, bottom) share
fn cut(a: [i32; 4], b: [i32; 4]) -> Option<[i32; 4]> { let c = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]; (c[0] < c[2] && c[1] < c[3]).then_some(c) }
impl NativeHost {
    pub fn new(io: LoadIo, heap: Rc<RefCell<Heap>>, log: CallLog, win: Win32) -> NativeHost { NativeHost { io, heap, log, win, strings: Strings::default(), registry: Registry::default(), sysdir: Default::default(), modules: Default::default(), env: Vec::new(), env_next: ENV_REGION, gl: Default::default(), clock: Rc::new(a2m_clocklaw::Clock::new(a2m_clocklaw::Params::default(), CLOCK_THREAD)), dinput: crate::dinput::DInput::new(None), dsound: Default::default(), keynames: Default::default(), replay: None, gdi: crate::gdi::Gdi::new(crate::win32::TOK_WINDOW_DC, 640, 480), fonts: Default::default(), text_agree: (0, 0, Vec::new()), anchor: 0, live: None, text_law: None, used: (0, 0) } }

    // ---- heap (fnhooks: malloc i -, free i V)
    pub fn h_crt_malloc(&mut self, mem: &mut Mem, size: u32) -> u32 {
        let step = crate::calllog::step_now().unwrap_or(0);
        let p = self.heap.borrow_mut().malloc(mem, size, step, true).unwrap_or_else(|e| panic!("gate failure: {e}"));
        self.log.ret("malloc", &[hx(size)], p, Tail::None);
        p
    }
    pub fn h_crt_free(&mut self, mem: &mut Mem, p: u32) {
        self.heap.borrow_mut().free(mem, p).unwrap_or_else(|e| panic!("gate failure: {e}"));
        self.log.void("free", &[hx(p)]);
    }

    // ---- low-level files (fnhooks: _open s,i -; _read i,i,i A1*R; _lseek i,i,i -; _close i -; _filelength i -)
    pub fn h_crt_open(&mut self, mem: &mut Mem, path: u32, flags: u32, _va: &[u32]) -> i32 {
        let name = String::from_utf8_lossy(&mem.cstr_bytes(path)).into_owned();
        let fd = self.io.open(&name, flags);
        self.log.ret("_open", &[s(mem, path), hx(flags)], fd as u32, Tail::None);
        fd
    }
    pub fn h_crt_read(&mut self, mem: &mut Mem, fd: u32, buf: u32, n: u32) -> i32 {
        let r = self.io.read(mem, fd, buf, n);
        let len = (r > 0).then_some(r as u32);
        self.log.ret("_read", &[hx(fd), hx(buf), hx(n)], r as u32, bytes_tail(mem, buf, len));
        r
    }
    pub fn h_crt_lseek(&mut self, _mem: &mut Mem, fd: u32, off: i32, origin: u32) -> i32 {
        let r = self.io.lseek(fd, off, origin);
        self.log.ret("_lseek", &[hx(fd), hx(off as u32), hx(origin)], r as u32, Tail::None);
        r
    }
    pub fn h_crt_close(&mut self, _mem: &mut Mem, fd: u32) -> i32 {
        let r = self.io.close(fd);
        self.log.ret("_close", &[hx(fd)], r as u32, Tail::None);
        r
    }
    pub fn h_crt_filelength(&mut self, _mem: &mut Mem, fd: u32) -> i32 {
        let r = self.io.filelength(fd);
        self.log.ret("_filelength", &[hx(fd)], r as u32, Tail::None);
        r
    }
    pub fn h_crt_rename(&mut self, mem: &mut Mem, old: u32, new: u32) -> i32 {
        let (o, n) = (String::from_utf8_lossy(&mem.cstr_bytes(old)).into_owned(), String::from_utf8_lossy(&mem.cstr_bytes(new)).into_owned());
        let r = self.io.rename(&o, &n);
        self.log.ret("rename", &[s(mem, old), s(mem, new)], r as u32, Tail::None);
        r
    }
    /// DeleteFileA (the save list 0x428d70 / 0x428fb0): in the write root only (loadio).
    pub fn h_delete_file(&mut self, mem: &mut Mem, name: u32) -> u32 {
        let n = String::from_utf8_lossy(&mem.cstr_bytes(name)).into_owned();
        let r = self.io.delete(&n);
        self.log.ret("DeleteFileA", &[s(mem, name)], r, Tail::None);
        r
    }
    /// 0x40fdc0: closes the Win32 handle at 0x4d0a84 if set (none in the native host: no Win32 handles), then _close.
    /// The inner _close is not logged (the capture logs outermost calls only).
    pub fn h_file_close_both(&mut self, _mem: &mut Mem, fd: u32) {
        self.io.close(fd);
        self.log.void("file_close_both", &[hx(fd)]);
    }

    // ---- streams (fnhooks: fopen s,s -; fclose i -; fread/fwrite i,i,i,i A0*R*A1; rewind i V; fgets i,i,i S0;
    //      _fileno i -)
    pub fn h_crt_fopen(&mut self, mem: &mut Mem, path: u32, mode: u32) -> u32 {
        let (p, m) = (String::from_utf8_lossy(&mem.cstr_bytes(path)).into_owned(), String::from_utf8_lossy(&mem.cstr_bytes(mode)).into_owned());
        let fp = self.io.fopen(mem, &p, &m);
        self.log.ret("fopen", &[s(mem, path), s(mem, mode)], fp, Tail::None);
        fp
    }
    pub fn h_crt_fclose(&mut self, mem: &mut Mem, fp: u32) -> i32 {
        let r = self.io.fclose(mem, fp);
        self.log.ret("fclose", &[hx(fp)], r as u32, Tail::None);
        r
    }
    pub fn h_crt_fread(&mut self, mem: &mut Mem, buf: u32, size: u32, count: u32, fp: u32) -> u32 {
        let r = self.io.fread(mem, buf, size, count, fp);
        let t = bytes_tail(mem, buf, r.checked_mul(size).filter(|_| r != 0));
        self.log.ret("fread", &[hx(buf), hx(size), hx(count), hx(fp)], r, t);
        r
    }
    pub fn h_crt_fwrite(&mut self, mem: &mut Mem, buf: u32, size: u32, count: u32, fp: u32) -> u32 {
        let r = self.io.fwrite(mem, buf, size, count, fp);
        let t = bytes_tail(mem, buf, r.checked_mul(size).filter(|_| r != 0));
        self.log.ret("fwrite", &[hx(buf), hx(size), hx(count), hx(fp)], r, t);
        r
    }
    pub fn h_crt_rewind(&mut self, mem: &mut Mem, fp: u32) {
        self.io.rewind(mem, fp);
        self.log.void("rewind", &[hx(fp)]);
    }
    pub fn h_crt_fgets(&mut self, mem: &mut Mem, buf: u32, n: i32, fp: u32) -> u32 {
        let r = self.io.fgets(mem, buf, n, fp);
        let t = if r != 0 && buf != 0 { Tail::Hash(fnv1a64(&mem.cstr_bytes(buf))) } else { Tail::Dash };
        self.log.ret("fgets", &[hx(buf), hx(n as u32), hx(fp)], r, t);
        r
    }
    pub fn h_crt_fileno(&mut self, _mem: &mut Mem, fp: u32) -> i32 {
        let r = self.io.fileno(fp);
        self.log.ret("_fileno", &[hx(fp)], r as u32, Tail::None);
        r
    }

    // ---- window-system rows of the boot closure (win32.rs; no call-log lines: not file or heap calls)
    pub fn h_set_error_mode(&mut self, _mem: &mut Mem, m: u32) -> u32 { self.win.set_error_mode(m) }
    pub fn h_show_cursor(&mut self, _mem: &mut Mem, show: u32) -> u32 { self.win.show_cursor(show) }
    pub fn h_system_metrics(&mut self, _mem: &mut Mem, i: u32) -> u32 { self.win.system_metrics(i) }
    pub fn h_device_caps(&mut self, mem: &mut Mem, dc: u32, i: u32) -> u32 { let v = self.win.device_caps(i); self.gdi_row(mem, "GetDeviceCaps", &[hx(dc), hx(i)], v, false) }
    pub fn h_foreground_window(&mut self, _mem: &mut Mem) -> u32 { self.win.foreground() }
    pub fn h_drive_type(&mut self, mem: &mut Mem, root: u32) -> u32 { let r = mem.cstr_bytes(root); self.win.drive_type(&r) }
    pub fn h_volume_info(&mut self, mem: &mut Mem, a0: u32, a1: u32, a2: u32, a3: u32, a4: u32, a5: u32, a6: u32, a7: u32) -> u32 {
        self.win.volume_info(mem, [a0, a1, a2, a3, a4, a5, a6, a7])
    }
    pub fn h_client_rect(&mut self, mem: &mut Mem, _hwnd: u32, rect: u32) -> u32 { self.win.client_rect(mem, rect) }
    pub fn h_enum_display(&mut self, mem: &mut Mem, _dev: u32, n: u32, dm: u32) -> u32 { self.win.enum_display(mem, n, dm) }
    /// ChangeDisplaySettingsA: the display law changes nothing (DISP_CHANGE_SUCCESSFUL)
    pub fn h_change_display(&mut self, _mem: &mut Mem, _dm: u32, _flags: u32) -> u32 { 0 }
    pub fn h_translate_message(&mut self, _mem: &mut Mem, _msg: u32) -> u32 { 0 }
    /// GetVersion as the capture saw it: Wine 11 with the capture prefix (Windows 10 19045) answers a program without a
    /// compatibility manifest (bblit2.exe has none) like Windows 8: 6.2 build 9200 = 0x23f00206. Measured 2026-12-05
    /// with a manifest-less probe exe under the capture prefix (a2m dinput-replay example getversion).
    /// With a joystick in the pad file: Windows 98 during the joystick setup, as the capture's proxy answers.
    pub fn h_version(&mut self, _mem: &mut Mem) -> u32 { self.dinput.version().unwrap_or(0x23f0_0206) }
    // ---- GDI tokens (drawing itself comes with the render host; until then blits succeed without pixels)
    pub fn h_get_dc(&mut self, mem: &mut Mem, hwnd: u32) -> u32 { self.gdi_row(mem, "GetDC", &[hx(hwnd)], self.win.window_dc(), true) }
    pub fn h_release_dc(&mut self, mem: &mut Mem, hwnd: u32, dc: u32) -> u32 { self.gdi_row(mem, "ReleaseDC", &[hx(hwnd), hx(dc)], 1, false) }
    /// BeginPaint: PAINTSTRUCT (hdc, fErase 0, rcPaint = the client rect, the rest 0); the window DC token
    pub fn h_begin_paint(&mut self, mem: &mut Mem, hwnd: u32, ps: u32) -> u32 {
        self.log.enter("BeginPaint", &[hx(hwnd), hx(ps)]);
        let _ = self.replay_anchor(mem, "BeginPaint");   // nested deliveries (WM_NCPAINT, WM_ERASEBKGND); the DC is the host's
        let dc = self.begin_paint_struct(mem, ps);
        self.log.leave("BeginPaint", dc, None);
        dc
    }
    fn begin_paint_struct(&mut self, mem: &mut Mem, ps: u32) -> u32 {
        let mut b = vec![0u8; 64];
        b[0..4].copy_from_slice(&self.win.window_dc().to_le_bytes());
        b[16..20].copy_from_slice(&self.win.current.w.to_le_bytes());
        b[20..24].copy_from_slice(&self.win.current.h.to_le_bytes());
        mem.write_bytes(ps, &b);
        self.win.invalid = false;
        // the menu's texts are drawn into the window only: a row that lights up invalidates its own area, and just that is painted again from the menu's
        // picture. Without the limit the whole page was, and its texts and sliders were gone.
        self.win.painting = Some(std::mem::take(&mut self.win.region)).filter(|r| !r.is_empty());
        self.win.window_dc()
    }
    pub fn h_bit_blt(&mut self, mem: &mut Mem, dst: u32, x: u32, y: u32, w: u32, h: u32, src: u32, sx: u32, sy: u32, rop: u32) -> u32 {
        let (x0, y0, w0, h0, sx0, sy0) = (x as i32, y as i32, w as i32, h as i32, sx as i32, sy as i32);
        let ok = match self.win.painting.clone().filter(|_| dst == self.win.window_dc()) {
            None => self.gdi.bitblt(dst, x0, y0, w0, h0, src, sx0, sy0, rop),
            Some(areas) => areas.iter().filter_map(|a| cut([x0, y0, x0 + w0, y0 + h0], *a)).fold(true, |ok, [l, t, r, b]| self.gdi.bitblt(dst, l, t, r - l, b - t, src, sx0 + l - x0, sy0 + t - y0, rop) && ok),
        } as u32;
        self.gdi_row(mem, "BitBlt", &[hx(dst), hx(x), hx(y), hx(w), hx(h), hx(src), hx(sx), hx(sy), hx(rop)], ok, false)
    }
    pub fn h_select_object(&mut self, mem: &mut Mem, dc: u32, obj: u32) -> u32 { let prev = self.gdi.select(dc, obj); self.gdi_row(mem, "SelectObject", &[hx(dc), hx(obj)], prev, true) }
    pub fn h_create_font(&mut self, mem: &mut Mem, lf: u32) -> u32 {
        let a = [logfont_s(mem, lf)];
        let h = self.gdi.create_font(mem.read_bytes(lf, 60).unwrap_or_default());
        // live runs: the fonts the game creates at its current size (the Windows text law is verified per height)
        if self.live.is_some() { eprintln!("live: font {} at client {:?}", a[0], self.win.client_size()); }
        self.gdi_row(mem, "CreateFontIndirectA", &a, h, true)
    }
    // ---- messages (messages.rs, msgreplay.rs): deliveries call generated code with this host (re-entrancy rule
    // there). Every anchor writes its trace lines (`>` / `<`) as the capture's fnhooks do; in gate runs the nested
    // deliveries and the value-like returns come from the reference log.
    fn replaying(&self) -> bool { self.replay.as_ref().is_some_and(|r| !r.exhausted()) }
    /// Gate runs: takes the anchor's `>` line, delivers the logged nested messages, takes its `<` line (logged return
    /// value and message). None in plain mode or after the end of the log.
    fn replay_anchor(&mut self, mem: &mut Mem, name: &str) -> Option<(u32, Option<[u32; 4]>)> {
        if !self.replaying() { return None; }
        self.replay.as_mut()?.enter(name);
        while let Some([h, m, wp, lp]) = self.replay.as_mut().and_then(|r| r.next_delivery()) { self.deliver(mem, h, m, wp, lp); }
        self.replay.as_mut().map(|r| r.leave(name))
    }
    /// One delivery to the window procedure, with its trace lines; in gate runs also takes the logged `< wndproc`.
    /// The procedure gets the host's window token as hwnd (the logged handle is the capture host's).
    fn deliver(&mut self, mem: &mut Mem, h: u32, m: u32, wp: u32, lp: u32) -> u32 {
        let replay = self.replaying();
        self.log.enter("wndproc", &[hx(if h == 0 { 0 } else { crate::win32::TOK_WINDOW }), hx(m), hx(wp), hx(lp)]);
        let r = crate::messages::send(self, mem, m, wp, lp);
        if replay { if let Some(rp) = self.replay.as_mut() { rp.leave("wndproc"); } }
        self.log.leave("wndproc", r, None);
        r
    }
    pub fn h_create_window(&mut self, mem: &mut Mem, ex: u32, cls: u32, title: u32, style: u32, x: u32, y: u32, w: u32, h: u32, parent: u32, menu: u32, inst: u32, param: u32) -> u32 {
        let cls_s = if cls < 0x10000 { hx(cls) } else { s(mem, cls) };
        self.log.enter("CreateWindowExA", &[hx(ex), cls_s, s(mem, title), hx(style), hx(x), hx(y), hx(w), hx(h), hx(parent), hx(menu), hx(inst), hx(param)]);
        let hwnd = self.win.window_created();
        self.win.window_shape(style, w, h);
        let wdc = self.win.window_dc();
        self.gdi.set_window_dc(wdc);
        if self.replay_anchor(mem, "CreateWindowExA").is_none() {
            for &(m, wp, lp) in crate::messages::CREATE_SEQUENCE { self.deliver(mem, hwnd, m, wp, lp); }
        }
        self.log.leave("CreateWindowExA", hwnd, None);
        hwnd
    }
    pub fn h_peek_message(&mut self, mem: &mut Mem, msg: u32, hwnd: u32, min: u32, max: u32, remove: u32) -> u32 {
        self.dinput.waiting = 0;
        // the capture proxy's anchor: every main-thread PeekMessageA call, counted before it is answered
        if let Some(f) = ANCHOR_HOOK.get() { f(mem, self.anchor, &self.gdi.window); }
        self.anchor += 1;
        self.log.enter("PeekMessageA", &[hx(msg), hx(hwnd), hx(min), hx(max), hx(remove)]);
        let (r, m) = match self.replay_anchor(mem, "PeekMessageA") {
            Some((r, m)) => {
                // the logged message, with the host's window token for the capture host's handle
                let m = m.map(|[h, id, wp, lp]| [if h == 0 { 0 } else { crate::win32::TOK_WINDOW }, id, wp, lp]);
                if let Some([h, id, wp, lp]) = m { crate::messages::write_msg(mem, msg, h, id, wp, lp, 0); }
                if r != 0 && m.is_none() { panic!("message replay: PeekMessageA returned a message the log does not carry"); }
                (r, m)
            }
            None => {
                self.live_pump(mem);
                let next = self.win.queue.front().copied().or_else(|| self.win.invalid.then_some((crate::win32::TOK_WINDOW, crate::messages::WM_PAINT, 0, 0)));
                match next {
                    None => (0, None),
                    Some((h, id, wp, lp)) => {
                        crate::messages::write_msg(mem, msg, h, id, wp, lp, 0);
                        if remove & 1 != 0 { if self.win.queue.pop_front().is_none() { self.win.invalid = false; } }
                        (1, Some([h, id, wp, lp]))
                    }
                }
            }
        };
        self.log.leave("PeekMessageA", r, m);
        r
    }
    /// Live runs, at every PeekMessageA: window events into the queue and the DirectInput keyboard, and the GDI
    /// window surface on screen when it changed while no GL frame came after it (at most once per 1/60 s).
    fn live_pump(&mut self, mem: &Mem) {
        let Some(l) = self.live.as_mut() else { return };
        hotplug_diag(mem);
        let now = crate::playrec::round(|| self.clock.peek_us()); self.dsound.flush(mem, now);
        // both regions are fixed: a line whenever one of them needed 4 MB more than ever before
        let (heap, (buffers, sound)) = (self.heap.borrow().plain_used(), self.dsound.used());
        let tour = TOUR.swap(0, std::sync::atomic::Ordering::Relaxed);
        if tour != 0 { eprintln!("tour: load {} level {}: heap {heap} sound {sound} buffers {buffers}; sound in use {:?}, free in pieces {:?}", tour >> 8, tour & 0xff, self.dsound.live(), self.dsound.free_room()); }
        if heap >> 22 > self.used.0 || sound >> 22 > self.used.1 { self.used = ((heap >> 22).max(self.used.0), (sound >> 22).max(self.used.1)); eprintln!("memory: heap {:.1} MB of 256, sound {:.1} of 128, {buffers} buffers", heap as f64 / 1048576.0, sound as f64 / 1048576.0); }
        // a play written down or played again (playrec.rs): from here on events, controllers and times are the recorded ones in a replay
        for ev in crate::playrec::events(trial_keys(l.window.pump())) {
            if let (crate::liveinput::Ev::Surface { w, h }, Some(r), false) = (ev, self.gl.render.as_mut(), crate::playrec::replaying()) { r.resize_surface(w, h); }
            if l.scripted && !matches!(ev, crate::liveinput::Ev::Close) { continue; }
            // closing the window ends the game at once, without the original's "Do you want to quit?" (as
            // the sister port): the original tears its GL context down before asking, which left a white frozen window here. The
            // game writes its saves only when the player saves, so nothing is lost. Unattended quits (quit_us) keep WM_CLOSE.
            if matches!(ev, crate::liveinput::Ev::Close) { eprintln!("live: window closed"); crate::renderthread::end_process(0); }
            if ev == crate::liveinput::Ev::AltEnter {
                let on = !l.window.fullscreen(); eprintln!("live: Alt+Enter: fullscreen {on}");
                l.window.set_fullscreen(on); crate::menu::fullscreen_is(on); continue;
            }
            // controller glyphs: device used last; Print Screen (SDL 70) and the modifiers (224-231: Ctrl, Shift, Alt, Super)
            // do not count, so a screenshot shortcut keeps the pad glyphs
            if let crate::liveinput::Ev::Key { down: true, scancode, .. } = ev { if scancode != 70 && !(224..=231).contains(&scancode) { crate::glyphs::keyboard_used(mem, crate::livekeys::win_key(scancode).map(|k| k.dik() as u32)); } }
            // while a page of the port is up in the pause menu a key press is no message for the game (menu.rs)
            if crate::menu::ours() && matches!(ev, crate::liveinput::Ev::Key { down: true, .. }) { l.input.apply(ev, &mut Default::default()); continue; }
            l.input.apply(ev, &mut self.win.queue);
        }
        for (id, v) in crate::menu::take_live() {
            if let ("rstick", Some(j)) = (id, self.dinput.live_joy.as_mut()) { j.right_stick_camera = v == 1; }
            if let ("rreverse", Some(j)) = (id, self.dinput.live_joy.as_mut()) { j.right_stick_reversed = v == 1; }
            match (id, crate::settings::opt(id).map(|o| o.values[v].1)) {
                ("fullscreen", _) => l.window.set_fullscreen(v == 1),
                ("resolution", Some(e)) => if let Some(r) = self.gl.render.as_mut() { r.set_render_target(crate::glrender::RenderTarget::parse(e[0])); }
                ("rate", Some(e)) => { let (p, why) = crate::renderthread::Pace::from_settings(e[0].parse().unwrap_or(0), e[1] != "0", l.window.refresh_hz(), 30.0); crate::renderthread::configure_pace(p); eprintln!("live: frame rate {p:?} ({why})"); }
                _ => { apply_setting(id, v == 1); continue; }
            }
            eprintln!("settings: {id} value {v}");
        }
        if !l.scripted { if let Some(s) = l.window.new_size() { crate::menu::size_is(s); } }
        if l.scripted { self.dinput.live_keys = None; }
        if l.pads.is_some() || crate::playrec::head("pads").is_some_and(|n| n != "0") {
            let one = crate::playrec::look(0, look_at(0, l.pads.as_mut()));
            let mut rd = reading(&one);
            self.dinput.latch.feed(&mut rd, one.pressed, crate::playrec::time(|| self.clock.peek_us()));
            // controller glyphs: the pad is the device used last when it gives input (or is connected before any key was pressed)
            crate::glyphs::pad_seen(0, rd.as_ref().map(|r| r.buttons.iter().any(|b| *b) || r.axes[..2].iter().any(|a| a.unsigned_abs() > 16000)), one.set);
            // B backs in menus (pad menu keys, Modern with start_esc): while the game is paused
            // (livejoy.rs `menu_open`), B sends F4 (the game's
            // "previous menu", a second key of player 1's Triangle) instead of its own button (Circle)
            if crate::playrec::replaying() { crate::playrec::menu(crate::livejoy::menu_open(mem.u8(crate::livejoy::PAUSED))); }
            let (b, hide) = crate::livejoy::menu_back(l.start_esc, mem.u8(crate::livejoy::PAUSED), rd.is_some_and(|r| r.buttons[retro_sdl::gamepad::EAST]), l.back_held); l.back_held = hide;
            if hide { if let Some(r) = rd.as_mut() { r.buttons[retro_sdl::gamepad::EAST] = false; } }
            if b != l.back_down { l.input.apply(crate::liveinput::Ev::Key { scancode: 61 /* SDL F4 */, down: b, repeat: false }, &mut self.win.queue); }
            l.back_down = b;
            // second pad: player 2's pad (its Start and B in menus go into player 2's own record: pad2.rs)
            let now = crate::playrec::time(|| self.clock.peek_us());
            let second = l.pads2.is_some() || crate::playrec::head("pads") == Some("2");
            let two = second.then(|| crate::playrec::look(1, look_at(1, l.pads2.as_mut())));
            let rd2 = two.and_then(|t| crate::pad2::feed(self.dinput.live_joy.as_ref(), self.dinput.latch.on, reading(&t), t.pressed, now));
            // its icons in player 2's prompts
            crate::glyphs::pad_seen(1, rd2.map(|r| r.buttons.iter().any(|b| *b) || r.axes[..2].iter().any(|a| a.unsigned_abs() > 16000)), two.map_or(5, |t| t.set));
            let two = rd2.is_some() && crate::pad2::two_player(mem);
            // Start or Back (pad menu keys: Back = Esc in menus) act as Escape with start_esc
            let start = rd.is_some_and(|r| r.buttons[retro_sdl::gamepad::START] || r.buttons[retro_sdl::gamepad::BACK]);
            if l.start_esc && start != l.start_down { l.input.apply(crate::liveinput::Ev::Key { scancode: 41 /* SDL escape */, down: start, repeat: false }, &mut self.win.queue); }
            l.start_down = start;
            // rumble and auto-pause on unplug (rumble.rs; Modern): the game's own actuator record drives the motors
            if let (Some((lo, hi, ms)), Some(p)) = (crate::rumble::pump(&mut l.motors[0], mem, 0, rd.is_some(), true, now), l.pads.as_mut()) { p.rumble(lo, hi, ms); }
            if second { if let (Some((lo, hi, ms)), Some(q)) = (crate::rumble::pump(&mut l.motors[1], mem, 1, rd2.is_some(), two, now), l.pads2.as_mut()) { q.rumble(lo, hi, ms); } }
            self.dinput.live_reading = rd;
        }
        if !l.scripted { self.dinput.live_keys = Some(l.input.keys); }
        // REGRANWICH_DIAG_KEYS=<seed> (test, never a gate): both players' keys pressed at random inside this program, to play every level a little (with REGRANWICH_DIAG_TOUR)
        if let (true, Some(seed)) = (!l.scripted, crate::env_set!("REGRANWICH_DIAG_KEYS").then(|| std::env::var("REGRANWICH_DIAG_KEYS").ok()?.parse::<u64>().ok()).flatten()) {
            const ONE: [u8; 12] = [0xc8, 0xd0, 0xcd, 0xcb, 0x1e, 0x20, 0x1f, 0x21, 0x11, 0x10, 0x12, 0x13]; const TWO: [u8; 12] = [0x48, 0x4c, 0x4d, 0x4b, 0x26, 0x27, 0x25, 0x28, 0x18, 0x17, 0x19, 0x1a];
            let mut k = [0u8; 256]; let t = crate::playrec::time(|| self.clock.peek_us()) / 300_000;   // new keys about three times a second
            for (n, keys) in [ONE, TWO].iter().enumerate() {
                let mut x = (seed << 32 | (t / 4) << 1 | n as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15); let mut next = |m: u64| { x ^= x >> 29; x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9); x ^= x >> 32; x % m };
                // a direction for a second or so, mostly forward, and now and then one of the others
                k[keys[[0, 0, 0, 1, 2, 3][next(6) as usize]] as usize] = 0x80; if next(3) == 0 { k[keys[2 + next(2) as usize] as usize] = 0x80; }
                let mut y = (seed << 32 | t << 1 | n as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15); y ^= y >> 31; y = y.wrapping_mul(0x94d0_49bb_1331_11eb); y ^= y >> 30; if y % 3 > 0 { k[keys[4 + (y / 3 % 8) as usize] as usize] = 0x80; }
            }
            self.dinput.live_keys = Some(k);
        }
        // REGRANWICH_DIAG_PANIC=game|render (diagnostic: the forced-panic exit test, smooth frames): 8 s into the run
        if let Ok(which) = std::env::var("REGRANWICH_DIAG_PANIC") {
            if self.clock.peek_us().saturating_sub(l.start_us) > 8_000_000 {
                match which.as_str() {
                    "game" => panic!("REGRANWICH_DIAG_PANIC=game: forced panic on the game thread"),
                    "render" => { if let Some(r) = self.gl.render.as_mut() { if r.diag_panic_render() { std::env::remove_var("REGRANWICH_DIAG_PANIC"); } } }
                    _ => {}
                }
            }
        }
        let Some(r) = self.gl.render.as_mut() else { return };
        // the game's client size (its CreateWindowExA / SetWindowPos), not a constant: the GDI window surface, the GL
        // internal size and the mouse mapping follow it (live only; gate runs keep their fixed surface)
        let client = self.win.client_size();
        if client != l.input.client() && client.0 > 0 && client.1 > 0 {
            l.input.set_client(client);
            r.set_internal(client.0, client.1);
            self.gdi.window = crate::gdi::Surface::new(client.0, client.1);
            self.gdi.window_gen += 1;
            eprintln!("live: client {}x{}", client.0, client.1);
        }
        let now = self.clock.peek_us();
        let since = now.saturating_sub(l.start_us);
        if let Some(i) = l.shots.iter().position(|&t| since >= t) {
            let t = l.shots.remove(i);
            r.shot_next = Some(l.shots_dir.join(format!("live_{}s", t / 1_000_000)));
            // GDI screens (no GL frame for 0.5 s): present the surface now; while GL owns the screen the next GL frame
            // takes the shot (forcing the GDI present here captured the in-game GDI surface, which is black: 2026-12-08)
            if now.saturating_sub(l.gl_us) > 500_000 { l.shown_gen = u64::MAX; }
        }
        while let Some(i) = l.clicks.iter().position(|c| since >= c.0) {
            let (_, x, y) = l.clicks.remove(i);
            let lp = y << 16 | x;
            for (m, wp) in [(crate::liveinput::WM_MOUSEMOVE, 0), (crate::liveinput::WM_LBUTTONDOWN, 1), (crate::liveinput::WM_LBUTTONUP, 0)] { self.win.queue.push_back((crate::win32::TOK_WINDOW, m, wp, lp)); }
            eprintln!("live: scripted click at {x},{y}");
        }
        if l.quit_us.is_some_and(|q| since >= q) && !l.input.closed { crate::playrec::finish(); l.input.apply(crate::liveinput::Ev::Close, &mut self.win.queue); }
        if l.input.closed {
            let c = *l.closed_us.get_or_insert(now);
            if now >= c + 2_000_000 { eprintln!("live: window closed"); crate::renderthread::end_process(0); }
        }
        if r.swaps != l.shown_swaps { l.shown_swaps = r.swaps; l.shown_gen = self.gdi.window_gen; l.gl_us = now; return; }   // GL owns the screen
        if self.gdi.window_gen == l.shown_gen || now < l.shown_us + 16_667 { return; }
        let w = &self.gdi.window;
        if let Err(e) = r.present_surface(&w.px, w.w, w.h) { eprintln!("live: GDI present: {e}"); }
        l.shown_gen = self.gdi.window_gen; l.shown_us = now;
    }
    /// MessageBoxA: gate and dry runs fail loudly with the text (a dialog there is a difference to find); live runs
    /// show it over the window; unattended smoke runs (a quit time set) answer the first button and log it.
    pub fn h_message_box(&mut self, mem: &mut Mem, _hwnd: u32, text: u32, caption: u32, ty: u32) -> u32 {
        let l1 = |b: Vec<u8>| b.into_iter().map(|c| c as char).collect::<String>();   // Windows-1252 as Latin-1
        let (t, c) = (l1(mem.cstr_bytes(text)), l1(mem.cstr_bytes(caption)));
        let Some(l) = self.live.as_mut() else { panic!("MessageBoxA outside a live run: \"{c}\": \"{t}\" (type {ty:#x})") };
        let buttons = crate::liveinput::mb_buttons(ty);
        if l.quit_us.is_some() { eprintln!("live: MessageBoxA \"{c}\": \"{t}\" -> {} (unattended)", buttons[0].1); return buttons[0].0; }
        crate::playrec::value(|| l.window.message_box(&c, &t, buttons))
    }
    /// 0x42fc70 (host row dll_load): loads the Windows-key blocker WKeyKill.dll into 0x4d200c and calls its hook with
    /// 0xd. The port loads no such DLL: as the original when LoadLibraryA fails (handle below 0x20 -> 0, nothing called).
    pub fn h_dll_load(&mut self, mem: &mut Mem) { mem.set_u32(0x4d200c, 0); }
    /// 0x42fcb0 (host row dll_free): with a loaded blocker (0x4d200c != 0) the original calls its hook with 0, frees it
    /// and clears the handle; without one it does nothing. The port never loads it, so only the clear is reachable.
    pub fn h_dll_free(&mut self, mem: &mut Mem) { if mem.u32(0x4d200c) != 0 { mem.set_u32(0x4d200c, 0); } }
    pub fn h_dispatch_message(&mut self, mem: &mut Mem, msg: u32) -> u32 {
        self.log.enter("DispatchMessageA", &[hx(msg)]);
        let r = match self.replay_anchor(mem, "DispatchMessageA") {
            Some((r, _)) => r,
            None => match crate::messages::read_msg(mem, msg) {
                Some((h, m, wp, lp)) if h != 0 => self.deliver(mem, h, m, wp, lp),
                _ => 0,   // thread messages (WM_QUIT) reach no window procedure
            },
        };
        self.log.leave("DispatchMessageA", r, None);
        r
    }
    pub fn h_def_window_proc(&mut self, mem: &mut Mem, h: u32, m: u32, wp: u32, lp: u32) -> u32 {
        self.log.enter("DefWindowProcA", &[hx(h), hx(m), hx(wp), hx(lp)]);
        let r = match self.replay_anchor(mem, "DefWindowProcA") {
            Some((r, _)) => r,
            // WM_CLOSE: DefWindowProc destroys the window (WM_DESTROY, WM_NCDESTROY to the game), as Win32 does
            None if m == 0x10 => { self.h_destroy_window(mem, h); 0 }
            None => crate::messages::def_window_proc(m),
        };
        self.log.leave("DefWindowProcA", r, None);
        r
    }
    pub fn h_update_window(&mut self, mem: &mut Mem, h: u32) -> u32 {
        self.log.enter("UpdateWindow", &[hx(h)]);
        let r = match self.replay_anchor(mem, "UpdateWindow") {
            Some((r, _)) => { self.win.invalid = false; r }
            None => {
                if self.win.invalid { self.win.invalid = false; self.deliver(mem, h, crate::messages::WM_PAINT, 0, 0); }
                1
            }
        };
        self.log.leave("UpdateWindow", r, None);
        r
    }
    pub fn h_post_quit(&mut self, _mem: &mut Mem, code: u32) { self.win.quit = Some(code); self.win.queue.push_back((0, crate::messages::WM_QUIT, code, 0)); }
    pub fn h_register_class(&mut self, mem: &mut Mem, wc: u32) -> u32 {
        self.win.wndproc = mem.read_bytes(wc + 4, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0);
        crate::win32::ATOM_CLASS
    }
    pub fn h_load_icon(&mut self, _mem: &mut Mem, _inst: u32, _id: u32) -> u32 { crate::win32::TOK_ICON }
    pub fn h_load_cursor(&mut self, _mem: &mut Mem, _inst: u32, _id: u32) -> u32 { crate::win32::TOK_CURSOR }
    pub fn h_set_bk_color(&mut self, mem: &mut Mem, dc: u32, c: u32) -> u32 {
        let prev = match self.gdi.dc_mut(dc) { Some(d) => std::mem::replace(&mut d.bk_color, c), None => { self.win.set_bk_color(c) } };
        self.gdi_row(mem, "SetBkColor", &[hx(dc), hx(c)], prev, false)
    }
    pub fn h_set_bk_mode(&mut self, mem: &mut Mem, dc: u32, m: u32) -> u32 {
        let prev = match self.gdi.dc_mut(dc) { Some(d) => std::mem::replace(&mut d.bk_mode, m), None => self.win.set_bk_mode(m) };
        self.gdi_row(mem, "SetBkMode", &[hx(dc), hx(m)], prev, false)
    }
    pub fn h_set_text_color(&mut self, mem: &mut Mem, dc: u32, c: u32) -> u32 {
        let prev = self.gdi.dc_mut(dc).map(|d| std::mem::replace(&mut d.text_color, c)).unwrap_or(0xffff_ffff);
        self.gdi_row(mem, "SetTextColor", &[hx(dc), hx(c)], prev, false)
    }
    pub fn h_set_text_align(&mut self, mem: &mut Mem, dc: u32, a: u32) -> u32 {
        let prev = self.gdi.dc_mut(dc).map(|d| std::mem::replace(&mut d.align, a)).unwrap_or(0xffff_ffff);
        self.gdi_row(mem, "SetTextAlign", &[hx(dc), hx(a)], prev, false)
    }
    /// DrawTextA: no pixels (text law: drawn by the rasteriser later, masked in the frame gate); gate runs replay the
    /// logged height and the logged rect (DT_CALCRECT) as recorded metrics
    pub fn h_draw_text_a(&mut self, mem: &mut Mem, dc: u32, text: u32, n: i32, rect: u32, fmt: u32) -> i32 {
        let a = [hx(dc), s(mem, text), hx(n as u32), rect_s(mem, rect), hx(fmt)];
        let traced = self.replay.as_ref().is_some_and(|r| r.has("DrawTextA"));
        if traced { self.log.enter("DrawTextA", &a); }
        let bytes = { let b = mem.cstr_bytes(text); if n >= 0 { b[..(n as usize).min(b.len())].to_vec() } else { b } };
        let rw = |k: u32| mem.read_bytes(rect + 4 * k, 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0);
        let r0 = if rect != 0 { [rw(0), rw(1), rw(2), rw(3)] } else { [0; 4] };
        let native = if rect != 0 { self.draw_text_native(dc, &bytes, r0, fmt) } else { None };
        let r = match self.replay_anchor(mem, "DrawTextA").filter(|_| traced) {
            Some((logged, _)) => {
                let e = self.replay.as_ref().map(|r| r.last_extra.clone()).unwrap_or_default();
                let mut lr = None;
                for (tag, v) in crate::msgreplay::outs(&e) { if tag == "R3" && rect != 0 && v.len() == 4 { put_words(mem, rect, &v); lr = Some([v[0], v[1], v[2], v[3]]); } }
                let ok = native.is_some_and(|(h, nr)| h == logged as i32 && lr.map_or(true, |l| l == nr));
                self.text_agree(format!("DrawTextA {:?} fmt {fmt:#x}: native {native:?}, logged {logged} {lr:?}", String::from_utf8_lossy(&bytes)), ok);
                logged
            }
            None => match native {
                Some((h, nr)) => { if rect != 0 { put_words(mem, rect, &nr); } h as u32 }
                None => { *self.gdi.unmodelled.entry("DrawTextA (no registered face)".into()).or_insert(0) += 1; 0 }
            },
        };
        if traced { let x = if rect != 0 { format!(" R3 {}", rect_s(mem, rect)) } else { String::new() }; self.log.leave_text("DrawTextA", r, &x); }
        r as i32
    }
    pub fn h_fill_rect(&mut self, mem: &mut Mem, dc: u32, rect: u32, brush: u32) -> i32 {
        let a = [hx(dc), rect_s(mem, rect), hx(brush)];
        let w = |k: u32| mem.read_bytes(rect + 4 * k, 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0);
        let ok = rect != 0 && self.gdi.fill_rect(dc, [w(0), w(1), w(2), w(3)], brush);
        self.gdi_row(mem, "FillRect", &a, ok as u32, false) as i32
    }
    pub fn h_create_solid_brush(&mut self, mem: &mut Mem, c: u32) -> u32 { let h = self.gdi.create_brush(c); self.gdi_row(mem, "CreateSolidBrush", &[hx(c)], h, true) }
    /// AddFontResourceA: the font file (through loadio: the virtual C:\\windows\\Fonts) registered with the text layer
    pub fn h_add_font_resource(&mut self, mem: &mut Mem, name: u32) -> i32 {
        let a = [s(mem, name)];
        let path = String::from_utf8_lossy(&mem.cstr_bytes(name)).to_string();
        let fd = self.io.open(&path, 0x8000);
        let ok = fd >= 0 && {
            let len = self.io.filelength(fd as u32).max(0) as usize;
            let data = self.io.read_fd(fd as u32, len).unwrap_or_default();
            self.io.close(fd as u32);
            self.fonts.add(data)
        };
        self.gdi_row(mem, "AddFontResourceA", &a, ok as u32, false) as i32
    }
    /// The DC's selected font as (face name, LOGFONT height), copied out of the GDI layer.
    /// The DC's selected font as (face, pixel size), when its face is registered.
    fn dc_face(&self, dc: u32) -> Option<(&crate::text::Face, crate::text::Size)> { crate::text::dc_face(&self.gdi, &self.fonts, dc, self.law()) }
    /// The run's text law (set by the runner from the run mode; a text call without one is a setup error)
    fn law(&self) -> crate::text::Law { self.text_law.expect("no text law chosen for this run (runner setup)") }
    /// One computed text metric against the logged one (text_agreement.txt in the run folder).
    fn text_agree(&mut self, what: String, ok: bool) {
        if ok { self.text_agree.0 += 1; } else { self.text_agree.1 += 1; self.text_agree.2.push(what); }
        if let Ok(dir) = std::env::var("REGRANWICH_OUT") {
            let t = format!("agree {} differ {}\n{}", self.text_agree.0, self.text_agree.1, self.text_agree.2.iter().map(|l| format!("{l}\n")).collect::<String>());
            let _ = std::fs::write(std::path::Path::new(&dir).join("text_agreement.txt"), t);
        }
    }
    /// DrawTextA on the DC's surface (a2m-gdi text layer): (returned height, rect after the call).
    fn draw_text_native(&mut self, dc: u32, text: &[u8], r: [i32; 4], fmt: u32) -> Option<(i32, [i32; 4])> {
        let law = self.law();
        crate::text::draw_text(&mut self.gdi, &self.fonts, dc, text, r, fmt, law)
    }
    pub fn h_remove_font_resource(&mut self, mem: &mut Mem, name: u32) -> i32 { let a = [s(mem, name)]; self.gdi_row(mem, "RemoveFontResourceA", &a, 1, false) as i32 }
    /// GetTextExtentPoint32A: gate runs write the logged SIZE (recorded metrics); otherwise not modelled yet (0 x 0)
    pub fn h_text_extent(&mut self, mem: &mut Mem, dc: u32, text: u32, n: u32, size: u32) -> u32 {
        let a = [hx(dc), s(mem, text), hx(n), hx(size)];
        let traced = self.replay.as_ref().is_some_and(|r| r.has("GetTextExtentPoint32A"));
        if traced { self.log.enter("GetTextExtentPoint32A", &a); }
        let bytes = { let b = mem.cstr_bytes(text); b[..(n as usize).min(b.len())].to_vec() };
        // the DC's stock font (no TrueType face): its extents are a measured table (text law: keyed by face and string;
        // the menu measures one string, "X", before it selects its own font; Wine answered 9 x 16, m2aref5)
        const STOCK_EXTENTS: &[(&[u8], (i32, i32))] = &[(b"X", (9, 16))];
        let native = match self.dc_face(dc) {
            Some((f, sz)) => Some(f.extent(&bytes, &sz)),
            None if self.gdi.dc_font(dc).is_none() => STOCK_EXTENTS.iter().find(|(t, _)| *t == bytes.as_slice()).map(|(_, e)| *e),
            None => None,
        };
        let r = match self.replay_anchor(mem, "GetTextExtentPoint32A").filter(|_| traced) {
            Some((logged, _)) => {
                let e = self.replay.as_ref().map(|r| r.last_extra.clone()).unwrap_or_default();
                let mut lz = None;
                for (tag, v) in crate::msgreplay::outs(&e) { if tag == "Z3" && size != 0 && v.len() == 2 { put_words(mem, size, &v); lz = Some((v[0], v[1])); } }
                self.text_agree(format!("GetTextExtentPoint32A {:?}: native {native:?}, logged {lz:?}", String::from_utf8_lossy(&bytes)), native.is_some() && native == lz);
                logged
            }
            None => match native {
                Some((cx, cy)) => { if size != 0 { put_words(mem, size, &[cx, cy]); } 1 }
                None => { *self.gdi.unmodelled.entry("GetTextExtentPoint32A (no registered face)".into()).or_insert(0) += 1; if size != 0 { put_words(mem, size, &[0, 0]); } 1 }
            },
        };
        if traced {
            let x = if size != 0 { let w = |k: u32| mem.read_bytes(size + 4 * k, 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0); format!(" Z3 {{{},{}}}", w(0), w(1)) } else { String::new() };
            self.log.leave_text("GetTextExtentPoint32A", r, &x);
        }
        r
    }
    /// LoadImageA: bitmaps from BMP files (LR_LOADFROMFILE 0x10) through loadio's path resolution; 0 when missing
    pub fn h_load_image(&mut self, mem: &mut Mem, inst: u32, name: u32, ty: u32, cx: u32, cy: u32, flags: u32) -> u32 {
        let a = [hx(inst), s(mem, name), hx(ty), hx(cx), hx(cy), hx(flags)];
        let mut h = 0;
        if ty == 0 && flags & 0x10 != 0 && name != 0 {
            let path = String::from_utf8_lossy(&mem.cstr_bytes(name)).to_string();
            let fd = self.io.open(&path, 0x8000);
            if fd >= 0 {
                let len = self.io.filelength(fd as u32).max(0) as usize;
                let data = self.io.read_fd(fd as u32, len).unwrap_or_default();
                self.io.close(fd as u32);
                if let Some(bmp) = crate::gdi::decode_bmp(&data) {
                    if (cx != 0 && cx != bmp.w) || (cy != 0 && cy != bmp.h) { *self.gdi.unmodelled.entry("LoadImageA stretch".into()).or_insert(0) += 1; }
                    h = self.gdi.load_bitmap(bmp);
                }
            }
        } else { *self.gdi.unmodelled.entry(format!("LoadImageA type {ty} flags {flags:#x}")).or_insert(0) += 1; }
        self.gdi_row(mem, "LoadImageA", &a, h, true)
    }
    /// GetObjectA of a bitmap: BITMAP at the 32-bit screen depth (a device-dependent bitmap)
    pub fn h_gdi_object(&mut self, mem: &mut Mem, h: u32, size: u32, buf: u32) -> u32 {
        let a = [hx(h), hx(size), hx(buf)];
        let r = match self.gdi.bitmap_info(h, 32) {
            Some(w) if size >= 24 && buf != 0 => { for (k, x) in w.iter().enumerate() { mem.write_bytes(buf + 4 * k as u32, &x.to_le_bytes()); } 24 }
            _ => 0,
        };
        self.gdi_row(mem, "GetObjectA", &a, r, false)
    }
    /// SendMessageA: synchronous delivery (an anchor of the message log)
    pub fn h_send_message(&mut self, mem: &mut Mem, hwnd: u32, msg: u32, wp: u32, lp: u32) -> u32 {
        self.log.enter("SendMessageA", &[hx(hwnd), hx(msg), hx(wp), hx(lp)]);
        let r = match self.replay_anchor(mem, "SendMessageA") { Some((r, _)) => r, None => self.deliver(mem, hwnd, msg, wp, lp) };
        self.log.leave("SendMessageA", r, None);
        r
    }
    /// A logged GDI/USER row (the M2a menu hook table): trace lines when the reference log carries this import; in gate
    /// runs the logged return value for value rows and the host's own handle for handle rows (0 when the log says 0).
    /// The host's own effect (surfaces, DC state) is always done by the caller.
    fn gdi_row(&mut self, mem: &mut Mem, name: &str, args: &[String], native: u32, handle: bool) -> u32 {
        if !self.replay.as_ref().is_some_and(|r| r.has(name)) { return native; }
        self.log.enter(name, args);
        let r = match self.replay_anchor(mem, name) { Some((logged, _)) => if handle { if logged == 0 { 0 } else { native } } else { logged }, None => native };
        self.log.leave(name, r, None);
        r
    }
    pub fn h_set_cursor(&mut self, _mem: &mut Mem, c: u32) -> u32 { self.win.set_cursor(c) }
    pub fn h_show_window(&mut self, mem: &mut Mem, hwnd: u32, cmd: u32) -> u32 {
        self.log.enter("ShowWindow", &[hx(hwnd), hx(cmd)]);
        let prev = self.win.show_window(cmd);
        let r = self.replay_anchor(mem, "ShowWindow").map_or(prev, |x| x.0);
        self.log.leave("ShowWindow", r, None);
        r
    }
    pub fn h_set_window_pos(&mut self, mem: &mut Mem, a0: u32, a1: u32, a2: u32, a3: u32, a4: u32, a5: u32, a6: u32) -> u32 {
        self.log.enter("SetWindowPos", &[hx(a0), hx(a1), hx(a2), hx(a3), hx(a4), hx(a5), hx(a6)]);
        self.win.window_pos(a4, a5, a6);
        let r = self.replay_anchor(mem, "SetWindowPos").map_or(1, |x| x.0);
        self.log.leave("SetWindowPos", r, None);
        r
    }
    pub fn h_invalidate_rect(&mut self, mem: &mut Mem, hwnd: u32, r: u32, erase: u32) -> u32 { self.win.invalid = true;
        let all = [0, 0, i32::MAX, i32::MAX]; let area = mem.read_bytes(r, 16).filter(|_| r != 0).map_or(all, |b| std::array::from_fn(|i| i32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]])));
        if self.win.region.len() < 64 { self.win.region.push(area); } else { self.win.region = vec![all]; }
        let a = [hx(hwnd), rect_s(mem, r), hx(erase)]; self.gdi_row(mem, "InvalidateRect", &a, 1, false) }
    pub fn h_create_compatible_dc(&mut self, mem: &mut Mem, dc: u32) -> u32 { let t = self.win.new_dc(); self.gdi.create_compatible_dc(t); self.gdi_row(mem, "CreateCompatibleDC", &[hx(dc)], t, true) }
    pub fn h_delete_dc(&mut self, mem: &mut Mem, dc: u32) -> u32 { let ok = self.gdi.delete_dc(dc) as u32; self.gdi_row(mem, "DeleteDC", &[hx(dc)], ok, false) }
    pub fn h_delete_object(&mut self, mem: &mut Mem, o: u32) -> u32 { let ok = self.gdi.delete_object(o) as u32; self.gdi_row(mem, "DeleteObject", &[hx(o)], ok, false) }
    pub fn h_end_paint(&mut self, mem: &mut Mem, hwnd: u32, ps: u32) -> u32 {
        self.win.painting = None;
        self.log.enter("EndPaint", &[hx(hwnd), hx(ps)]);
        let r = self.replay_anchor(mem, "EndPaint").map_or(1, |x| x.0);
        self.log.leave("EndPaint", r, None);
        r
    }
    pub fn h_destroy_window(&mut self, mem: &mut Mem, hwnd: u32) -> u32 {
        self.log.enter("DestroyWindow", &[hx(hwnd)]);
        let r = match self.replay_anchor(mem, "DestroyWindow") {
            Some((r, _)) => r,
            None => {
                self.deliver(mem, hwnd, crate::messages::WM_DESTROY, 0, 0);
                self.deliver(mem, hwnd, crate::messages::WM_NCDESTROY, 0, 0);
                1
            }
        };
        self.win.window_destroyed();
        self.log.leave("DestroyWindow", r, None);
        r
    }

    // ---- string resources (strings.rs)
    pub fn h_load_string_res(&mut self, mem: &mut Mem, _inst: u32, id: u32, buf: u32, max: u32) -> u32 { self.strings.load_string_a(mem, id, buf, max) }
    /// 0x42ef20: returns nothing in the original (void); 0 here
    pub fn h_load_string(&mut self, mem: &mut Mem, id: u32, out: u32, _size: u32) -> u32 { self.strings.load_lang_string(mem, id, out); 0 }
    /// 0x46f030 = strcspn
    pub fn h_crt_f_0046f030(&mut self, mem: &mut Mem, s: u32, set: u32) -> u32 { crate::strings::strcspn(mem, s, set) }

    // ---- C library helpers (cfmt.rs); not hooked file calls in the capture (no call-log lines)
    pub fn h_crt_sprintf(&mut self, mem: &mut Mem, buf: u32, fmt: u32, va: &[u32]) -> i32 { crate::cfmt::sprintf(mem, buf, fmt, va) }
    pub fn h_crt_strlwr(&mut self, mem: &mut Mem, p: u32) -> u32 { crate::cfmt::strcase(mem, p, false) }
    pub fn h_crt_strupr(&mut self, mem: &mut Mem, p: u32) -> u32 { crate::cfmt::strcase(mem, p, true) }
    pub fn h_crt_atoi(&mut self, mem: &mut Mem, p: u32) -> i32 { crate::cfmt::atoi(mem, p) }
    pub fn h_crt_memcpy(&mut self, mem: &mut Mem, d: u32, s: u32, n: u32) -> u32 { crate::cfmt::memcpy(mem, d, s, n) }
    /// The start-up file ..\bin\bugs.ini (0x416290: "Language=%i", "FirstTime=%i"); the disc has none, a player may.
    pub fn h_crt_sscanf(&mut self, mem: &mut Mem, s: u32, fmt: u32, va: &[u32]) -> i32 { crate::cfmt::sscanf(mem, s, fmt, va) }

    // ---- films (AVIFIL32). No film is played: opening one answers "could not be opened" (2, 0x409df0's own code), and both callers (the start 0x4147f0,
    // the menu's demo 0x41c0f0) go on as if there was none. The other five are only called on an open film and stay traps.
    pub fn h_avi_open(&mut self, mem: &mut Mem, _hwnd: u32, w: u32, h: u32, name: u32, film: u32) -> u32 {
        mem.write_bytes(film + 4, &w.to_le_bytes()); mem.write_bytes(film + 8, &h.to_le_bytes());
        eprintln!("film {} not played", String::from_utf8_lossy(&mem.cstr_bytes(name)));
        2
    }
    // ---- the sound page of the game's first menu (0x41b060): the volume of the first aux device (the CD drive's) and a "bong". No aux device, as on
    // today's PCs: the game then does neither. Its own volumes are set before that.
    pub fn h_aux_num_devs(&mut self, _mem: &mut Mem) -> u32 { 0 }
    pub fn h_aux_set_volume(&mut self, _mem: &mut Mem, _dev: u32, _volume: u32) -> u32 { 2 }   // MMSYSERR_BADDEVICEID
    pub fn h_play_sound(&mut self, _mem: &mut Mem, _name: u32, _module: u32, _flags: u32) -> i32 { 0 }   // not played

    // _tzset / _strtime / _strdate: the save slot's name (date and time of saving; 0x428xxx save list). Live runs only:
    // the local wall time, as the original shows it. A scripted run reaching a save has no reference values for them
    // yet, so it stops (the live game crashed on saving with these unimplemented).
    pub fn h_crt_tzset(&mut self, _mem: &mut Mem) { self.need_live_time("_tzset"); }
    pub fn h_crt_strtime(&mut self, mem: &mut Mem, buf: u32) -> u32 {
        self.need_live_time("_strtime");
        let t = self.save_time();
        mem.write_bytes(buf, format!("{:02}:{:02}:{:02}\0", t.hour, t.min, t.sec).as_bytes());
        buf
    }
    pub fn h_crt_strdate(&mut self, mem: &mut Mem, buf: u32) -> u32 {
        self.need_live_time("_strdate");
        let t = self.save_time();
        mem.write_bytes(buf, format!("{:02}/{:02}/{:02}\0", t.mon, t.mday, t.year % 100).as_bytes());
        buf
    }
    /// The save's date / time: live runs the local wall time; replays the capture's virtual clock (a2m A2M_CLOCK: epoch
    /// 946684800 = 2000-01-01 plus the clock's seconds, seen as UTC; the same clock law runs here: rec-full1-acc's save
    /// "01/01/00, 00:11:59" at step 21559 = 1.0 s start + 21559 / 30 s).
    fn need_live_time(&self, _f: &str) {}
    fn save_time(&self) -> crate::localtime::Tm {
        if self.live.is_some() { let [sec, min, hour, mday, mon, year] = crate::playrec::date(|| { let t = crate::localtime::now(); [t.sec, t.min, t.hour, t.mday, t.mon, t.year] }); crate::localtime::Tm { sec, min, hour, mday, mon, year } } else { crate::localtime::utc(946_684_800 + (self.clock.peek_us() / 1_000_000) as i64) }
    }

    // ---- registry (registry.rs)
    pub fn h_reg_read(&mut self, _mem: &mut Mem) -> u32 { self.registry.read_language() }
    pub fn h_reg_open(&mut self, mem: &mut Mem, root: u32, sub: u32, _opts: u32, _sam: u32, out: u32) -> u32 { self.registry.open(mem, root, sub, out) }
    pub fn h_reg_query(&mut self, mem: &mut Mem, key: u32, name: u32, _res: u32, ty: u32, data: u32, size: u32) -> u32 { self.registry.query(mem, key, name, ty, data, size) }
    pub fn h_reg_close(&mut self, _mem: &mut Mem, _key: u32) -> u32 { 0 }
    pub fn h_reg_create(&mut self, mem: &mut Mem, root: u32, sub: u32, _res: u32, _class: u32, _opts: u32, _sam: u32, _sa: u32, out: u32, disp: u32) -> u32 { self.registry.create(mem, root, sub, out, disp) }
    pub fn h_reg_set(&mut self, mem: &mut Mem, key: u32, name: u32, _res: u32, ty: u32, data: u32, size: u32) -> u32 { self.registry.set(mem, key, name, ty, data, size) }
    pub fn h_reg_write(&mut self, _mem: &mut Mem, v: u32) { self.registry.write_language(v); }
    /// _chdir (0x46e0d0), crt host row: not a hooked file call in the capture (no call-log line)
/// GetCurrentDirectoryA(size, buf): the path and its length; a too small buffer gets nothing and the needed size
    /// including the NUL (Win32).
    pub fn h_current_directory(&mut self, mem: &mut Mem, size: u32, buf: u32) -> u32 {
        let p = self.io.cwd_windows();
        if (size as usize) <= p.len() { return p.len() as u32 + 1; }
        let mut b = p.into_bytes(); let n = b.len(); b.push(0);
        mem.write_bytes(buf, &b);
        n as u32
    }
    /// GetSystemDirectoryA(buf, size): `C:\windows\system32`, as the capture (its file log opens the GL DLLs there)
    pub fn h_system_directory(&mut self, mem: &mut Mem, buf: u32, size: u32) -> u32 {
        let p = b"C:\\windows\\system32";
        if (size as usize) <= p.len() { return p.len() as u32 + 1; }
        let mut b = p.to_vec(); b.push(0);
        mem.write_bytes(buf, &b);
        p.len() as u32
    }
    // ---- the GL driver probe's Win32 file API (sysdir.rs) and version info (no version resources)
    pub fn h_create_file(&mut self, mem: &mut Mem, name: u32, _acc: u32, _share: u32, _sa: u32, _disp: u32, _flags: u32, _tmpl: u32) -> u32 { let n = mem.cstr_bytes(name); self.sysdir.create(&n) }
    pub fn h_file_info_by_handle(&mut self, mem: &mut Mem, h: u32, out: u32) -> u32 { self.sysdir.info(mem, h, out) }
    pub fn h_close_handle(&mut self, _mem: &mut Mem, h: u32) -> u32 { self.sysdir.close(h) }
    pub fn h_full_path_name(&mut self, mem: &mut Mem, name: u32, size: u32, buf: u32, part: u32) -> u32 { let c = self.io.cwd_windows(); crate::sysdir::full_path(mem, name, size, buf, part, &c) }
    pub fn h_version_info_size(&mut self, _mem: &mut Mem, _name: u32, _handle: u32) -> u32 { 0 }
    pub fn h_version_info_get(&mut self, _mem: &mut Mem, _a0: u32, _a1: u32, _a2: u32, _a3: u32) -> u32 { 0 }
    pub fn h_ver_query(&mut self, _mem: &mut Mem, _a0: u32, _a1: u32, _a2: u32, _a3: u32) -> u32 { 0 }
    pub fn h_user_lang(&mut self, _mem: &mut Mem) -> u32 { 0x409 }
    /// GetSystemDefaultLangID: asked only on a start without config.pc (0x415fd0), a new player's first; the language it picks is overwritten at
    /// once by the registry's (0x4146d0)
    pub fn h_system_lang(&mut self, _mem: &mut Mem) -> u32 { 0x409 }
    pub fn h_load_library(&mut self, mem: &mut Mem, name: u32) -> u32 { let n = mem.cstr_bytes(name); self.modules.load(&n) }
    /// FreeLibrary: TRUE for a module token LoadLibraryA handed out (the module stays known: its procedure tokens remain
    /// valid, as nothing calls them after the game's own unload), FALSE otherwise
    pub fn h_free_library(&mut self, _mem: &mut Mem, h: u32) -> u32 { self.modules.is_module(h) as u32 }
    pub fn h_proc_address(&mut self, mem: &mut Mem, module: u32, name: u32) -> u32 { let n = mem.cstr_bytes(name); self.modules.proc_address(module, &n) }
    /// getenv: the variables _putenv set during the run (none at start: the capture environment holds none the game reads)
    pub fn h_crt_getenv(&mut self, mem: &mut Mem, name: u32) -> u32 {
        let n = String::from_utf8_lossy(&mem.cstr_bytes(name)).to_uppercase();
        self.env.iter().find(|(k, _)| *k == n).map(|(k, p)| p + k.len() as u32 + 1).unwrap_or(0)
    }
    /// _putenv("NAME=value"): stored in the host region; "NAME=" removes the variable (MSVC). 0, or -1 without '='.
    pub fn h_crt_putenv(&mut self, mem: &mut Mem, s: u32) -> i32 {
        let b = mem.cstr_bytes(s);
        let Some(eq) = b.iter().position(|&c| c == b'=') else { return -1 };
        let name = String::from_utf8_lossy(&b[..eq]).to_uppercase();
        self.env.retain(|(k, _)| *k != name);
        if eq + 1 == b.len() { return 0; }
        if self.env_next == ENV_REGION { mem.add(ENV_REGION, vec![0; 0x1_0000]); }
        let at = self.env_next;
        let mut v = b.clone(); v.push(0);
        if !mem.write_bytes(at, &v) { return -1; }
        self.env_next += (v.len() as u32 + 3) & !3;
        self.env.push((name, at));
        0
    }
    /// QueryPerformanceCounter / Frequency, GetTickCount, Sleep: the a2m clock law (the capture's parameters)
    pub fn h_qpc(&mut self, mem: &mut Mem, out: u32) -> u32 {
        if crate::playrec::replaying() {   // no time passes but the recorded one
            let v = if out == 0x6396c0 { crate::playrec::wait(0, mem.u32(0x6396d0) as u64 | (mem.u32(0x6396d4) as u64) << 32) } else { crate::playrec::time(|| 0) };
            mem.write_bytes(out, &v.to_le_bytes()); return 1;
        }
        let (mut v, _) = self.clock.qpc(CLOCK_THREAD);
        // the game's wait for its next step (0x4156c0): the time now at 0x6396c0, the step's at 0x6396d0
        if out == 0x6396c0 && crate::playtimes::waited(mem.u32(0x6396d0) as u64 | (mem.u32(0x6396d4) as u64) << 32, v, a2m_clocklaw::QPF as u64) { v = self.clock.qpc(CLOCK_THREAD).0; }
        if out == 0x6396c0 { crate::playrec::wait(v, mem.u32(0x6396d0) as u64 | (mem.u32(0x6396d4) as u64) << 32); } else { crate::playrec::time(|| v); }
        CLOCK_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        mem.write_bytes(out, &v.to_le_bytes());
        1
    }
    pub fn h_qpf(&mut self, mem: &mut Mem, out: u32) -> u32 { mem.write_bytes(out, &a2m_clocklaw::QPF.to_le_bytes()); 1 }
    pub fn h_tick_count(&mut self, _mem: &mut Mem) -> u32 {
        CLOCK_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::playrec::value(|| self.clock.tick_count(CLOCK_THREAD).0)
    }
    pub fn h_sleep(&mut self, _mem: &mut Mem, ms: u32) { if !crate::playrec::replaying() { self.clock.sleep(CLOCK_THREAD, ms); } }
    /// keynames.txt rows `<scan hex> <return> <15 bytes hex>` (the probe prefilled 0xee: Wine's bytes run to its 0).
    pub fn load_keynames(&mut self, text: &str) {
        for l in text.lines() {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 3 { continue; }
            let (Ok(scan), Ok(n)) = (u32::from_str_radix(f[0], 16), f[1].parse::<usize>()) else { continue };
            let bytes: Vec<u8> = (0..f[2].len() / 2).filter_map(|i| u8::from_str_radix(&f[2][2 * i..2 * i + 2], 16).ok()).collect();
            let end = bytes.iter().position(|&b| b == 0).map(|p| p + 1).unwrap_or(0);
            assert!(end == 0 || end == n + 1, "keynames: row {scan:#x} returns {n} but its 0 is at {end}");
            self.keynames.insert(scan, bytes[..end].to_vec());
        }
    }
    /// 0x40fba0: GetKeyNameTextA(scan << 16, buf, 15) from the measured table.
    /// 0x40fc30: the PadInfoMode / PadSetActAlign stub (0 = no DualShock, as the original); rumble.rs answers 7 inside
    /// the pad decode 0x461100 for the live pad's port when rumble is on.
    pub fn h_pad_answer(&mut self, _mem: &mut Mem) -> u32 {
        crate::rumble::answer(a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().contains(&0x461100)))
    }
    pub fn h_key_name_text(&mut self, mem: &mut Mem, scan: u32, buf: u32) {
        // no table (real play): the system's names
        let Some(b) = self.keynames.get(&scan).cloned().or_else(|| self.keynames.is_empty().then(|| crate::keynames::name(scan))) else { panic!("native host: key name for scan {scan:#x} not measured (keynames table)") };
        if !b.is_empty() { mem.write_bytes(buf, &b); }
        // the user32 call is logged every time, as the original's hook logs it (never conditioned on the
        // reference). A reference captured without that hook (base table fnhooks_eu.tsv before 2026-12-07) cannot show
        // these rows; native_gate.sh drops them for such a reference only and says how many. Result: the name's length.
        let len = b.iter().position(|&c| c == 0).unwrap_or(b.len()) as u32;
        // the original draws Enter as a font sign and asks for no name: the icons' own question is no call of the game's (a recording has none there)
        if buf == 0x4d5ba1 && crate::glyphs::own_question() { crate::glyphs::key_name(mem); return; }
        let args = [hx(scan << 16), hx(buf), hx(0xf)];
        self.log.enter("GetKeyNameTextA", &args);
        let r = if self.replay.as_ref().is_some_and(|r| r.has("GetKeyNameTextA")) { self.replay_anchor(mem, "GetKeyNameTextA").map_or(len, |x| x.0) } else { len };
        // a reference from another keyboard layout: the text drawn would silently differ (joy2p2, 2026-12-23)
        assert!(r == len, "key name table: scan {scan:#x} has {len} letters, the reference {r}: run tools/game/keynames_from_capture.py -w on it");
        self.log.leave("GetKeyNameTextA", r, None);
        // controller glyphs: the text engine's key name (0x466d50 asks for 0x4d5ba1) may become a pad glyph (glyphs.rs)
        if buf == 0x4d5ba1 && a2m_gen_runtime::calls::CALLS.with(|c| c.borrow().contains(&0x466d50)) { crate::glyphs::key_name(mem); }
    }
    pub fn h_dsound_create_api(&mut self, mem: &mut Mem, _guid: u32, out: u32, _outer: u32) -> u32 { self.dsound.create(mem, out) }
    pub fn h_dinput_create_api(&mut self, mem: &mut Mem, _inst: u32, _ver: u32, out: u32, _outer: u32) -> u32 { self.dinput.create(mem, out) }
        pub fn h_crt_chdir(&mut self, mem: &mut Mem, path: u32) -> u32 { let p = String::from_utf8_lossy(&mem.cstr_bytes(path)).into_owned(); self.io.chdir(&p) as u32 }

    /// 0x422b30 / 0x422c10: GetDC, the fixed pixel-format request (flags 0x25, RGBA, 16 colour bits) through gdi32's
    /// ChoosePixelFormat, the descriptor checks and (0x422b30) SetPixelFormat; both store their success in 0x4d1e68 and
    /// return it. The capture's answer for that request: accepted (0x4d1e68 = 1, m1ref9). The decompiles lose the
    /// descriptor reads (a register the decompile leaves unassigned), so these stay host rows with the capture's result as their contract. The GL
    /// context itself comes with the wgl slot calls (GL host).
    /// 0x422b30: GetDC(window) .. pixel format .. ReleaseDC, as the original (logged rows where the reference has them)
    pub fn h_gl_pixel_format(&mut self, mem: &mut Mem) -> u32 {
        let dc = self.h_get_dc(mem, crate::win32::TOK_WINDOW);
        mem.write_bytes(0x4d1e68, &1u32.to_le_bytes());
        self.h_release_dc(mem, crate::win32::TOK_WINDOW, dc);
        1
    }
    /// 0x422c10: GetDC(window) .. pixel-format query .. ReleaseDC, as the original; the two user32 calls are logged rows
    /// where the reference's hook table has them (M2a menu captures)
    pub fn h_gl_context(&mut self, mem: &mut Mem) -> u32 {
        let dc = self.h_get_dc(mem, crate::win32::TOK_WINDOW);
        mem.write_bytes(0x4d1e68, &1u32.to_le_bytes());
        self.h_release_dc(mem, crate::win32::TOK_WINDOW, dc);
        1
    }

    /// 0x414370, single-instance check, in a single-instance run (decompile): the first call creates the mutex and
    /// sets 0x4d1dcc = 1; every call stores the toolhelp entry points (0x6396a0 CreateToolhelp32Snapshot, 0x639690
    /// Process32First, 0x6396d8 Process32Next; masked `proc`, so non-zero tokens here), finds one process of this exe
    /// and either no window yet or its own window, and returns 1. Its other state is local.
    pub fn h_single_instance(&mut self, mem: &mut Mem) -> u32 {
        if mem.read_bytes(0x4d1dcc, 4).map(|b| b == [0, 0, 0, 0]).unwrap_or(false) { mem.write_bytes(0x4d1dcc, &1u32.to_le_bytes()); }
        for (a, t) in [(0x6396a0u32, 0x0002_0010u32), (0x639690, 0x0002_0020), (0x6396d8, 0x0002_0030)] { mem.write_bytes(a, &t.to_le_bytes()); }
        1
    }
}

/// The three dynamic call kinds of generated code (COM objects, GL slots, unknown indirect calls): traps until the
/// GL / DirectInput / sound hosts implement them.
impl sim::OutsideB for NativeHost {
    fn com_call(&mut self, mem: &mut Mem, obj: u32, slot: u32, args: &[u32]) -> u32 {
        // EnumDevices(type all 0 / joystick 4, callback, ref, flags) with the live joystick: the game's own callback
        // gets one DIDEVICEINSTANCEA (generated code, called as Win32 would)
        if obj == crate::dinput::TOK_DI && slot == 0x10 && (self.dinput.live_joy.is_some() || self.dinput.pad_joystick()) && matches!(args.get(1), Some(0) | Some(4)) {
            let (cb, r) = (args.get(2).copied().unwrap_or(0), args.get(3).copied().unwrap_or(0));
            self.dinput.joy_setup_done();
            if mem.read_bytes(JOY_INSTANCE, 4).is_none() { mem.add(JOY_INSTANCE, vec![0; 0x1000]); }
            let mut inst = vec![0u8; 0x244];
            inst[0..4].copy_from_slice(&0x244u32.to_le_bytes());
            inst[4..0x14].copy_from_slice(&crate::dinput::replay_joy());
            inst[0x14..0x24].copy_from_slice(&crate::dinput::replay_joy());
            inst[0x24..0x28].copy_from_slice(&0x0204u32.to_le_bytes());   // DIDEVTYPE_JOYSTICK, gamepad subtype
            for o in [0x28usize, 0x12c] { inst[o..o + 7].copy_from_slice(b"Gamepad"); }
            // a recorded joystick: the very instance the capture's proxy reports
            if self.dinput.live_joy.is_none() { inst = crate::dinput::pad::joystick_instance(&crate::dinput::replay_joy()).to_vec(); }
            mem.write_bytes(JOY_INSTANCE, &inst);
            eprintln!("live: DirectInput joystick offered to the game (callback {cb:#x})");
            if cb != 0 {
                match sim::gen::byaddr::call(mem, &sim::Sim::default(), self, cb, &[JOY_INSTANCE, r]) {
                    Some(_) => {}
                    None => panic!("native host: EnumDevices callback {cb:#x} is not generated code"),
                }
            }
            return crate::dinput::DI_OK;
        }
        if self.dinput.is_object(obj) {
            // REGRANWICH_DIAG_HOTPLUG in a scripted live replay (the live pump does not run there): attach / detach the
            // virtual pad and poll the pads here, so the joystick read sees them (diagnostic smoke only)
            if crate::env_set!("REGRANWICH_DIAG_HOTPLUG") {
                hotplug_diag(mem);
                if let Some(l) = self.live.as_mut().filter(|l| l.scripted) {
                    if let Some(p) = l.pads.as_mut() { self.dinput.live_reading = p.poll().map(|s| crate::livejoy::Reading { axes: s.axes, buttons: s.buttons }); }
                    if let Some(q) = l.pads2.as_mut() {
                        let r = q.poll().map(|s| crate::livejoy::Reading { axes: s.axes, buttons: s.buttons });
                        crate::pad2::feed(self.dinput.live_joy.as_ref(), self.dinput.latch.on, r, q.pressed(), self.clock.peek_us());
                    }
                }
            }
            return self.dinput.call(mem, obj, slot, args, crate::calllog::step_now());
        }
        if self.dsound.is_object(obj) { let now = crate::playrec::time(|| self.clock.peek_us()); return self.dsound.call(mem, obj, slot, args, now); }
        panic!("native host: not implemented yet: com_call obj {obj:#x} slot {slot:#x}")
    }
    fn gl_call(&mut self, mem: &mut Mem, slot: u32, args: &[u32]) -> u32 {
        if crate::env_set!("REGRANWICH_DIAG_PROMPTS") { crate::glyphs::prompts(mem, self); }
        if self.live.is_some() && crate::env_set!("REGRANWICH_DIAG_TEXTS") { crate::glyphs::texts(mem); }
        let Some(name) = self.gl.slots.get(&slot).copied() else { panic!("native host: gl_call to an unknown slot {slot:#x}") };
        // the frame flush 0x422eb0 clears before and after the world layer: the far objects' polygons go around that layer (farobj.rs)
        match if slot == 0x4d16b4 { crate::farobj::due(args.first().copied().unwrap_or(0)) } else { None } {
            Some(false) => { let r = self.gl.call(mem, name, args); crate::farobj::flush(self, false); r }
            Some(true) => { crate::farobj::flush(self, true); self.gl.call(mem, name, args) }
            None => self.gl.call(mem, name, args),
        }
    }
    fn indirect_unknown(&mut self, mem: &mut Mem, ptr: u32, target: u32, args: &[u32]) -> u32 {
        // 0x40fc30 (PadInfoMode / PadSetActAlign return-0 stub) is a host function (rumble, rumble.rs); the game also calls
        // it through a pointer (found by the rec-full1 replay at step 21540): the same answer as the direct calls
        if target == 0x40fc30 { return self.h_pad_answer(mem); }
        let name = self.gl.slots.get(&ptr).map(|s| s.to_string()).or_else(|| self.modules.name_of(target).map(String::from));
        match name {
            Some(n) => self.gl.call(mem, &n, args),
            None => panic!("native host: not implemented yet: indirect {ptr:#x} -> {target:#x}"),
        }
    }
}

/// REGRANWICH_DIAG_PADS=<seed>[m] (test, never a gate): two controllers and now and then a key, played at random inside this program and taken for real ones: what the
/// recording of plays is tried with. With `m` Start and Back are among the buttons. (seed, tenths of a second since the first look)
fn trial() -> Option<(u64, u64)> {
    if !crate::env_set!("REGRANWICH_DIAG_PADS") || crate::playrec::replaying() { return None; }
    static T: std::sync::OnceLock<(u64, std::time::Instant)> = std::sync::OnceLock::new();
    let (s, t) = T.get_or_init(|| { let v = std::env::var("REGRANWICH_DIAG_PADS").unwrap_or_default(); (v.trim_end_matches('m').parse::<u64>().unwrap_or(1) * 2 + v.ends_with('m') as u64 * (1 << 40), std::time::Instant::now()) });
    Some((*s, t.elapsed().as_millis() as u64 / 100))
}
/// A number below `m` that belongs to these two.
fn dice(a: u64, b: u64, m: u64) -> u64 { let mut x = (a.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ b).wrapping_mul(0xbf58_476d_1ce4_e5b9); x ^= x >> 31; x = x.wrapping_mul(0x94d0_49bb_1331_11eb); (x ^ x >> 30) % m }
fn trial_look(seed: u64, t: u64) -> crate::playrec::Look {
    // the left stick keeps a direction for about a second and trembles as a real one does; the camera now and then; a button about every third of a second
    let (far, tremble) = (dice(seed, t / 12, 5) > 0, |k: u64| dice(seed + 100 + k, t, 900) as i16 - 450); let way = dice(seed + 1, t / 12, 628) as f64 / 100.0; let r = if far { 30000.0 } else { 0.0 };
    let cam = if dice(seed + 2, t / 9, 4) == 0 { 24000 } else { 0 }; let sign = if dice(seed + 3, t / 9, 2) == 0 { 1 } else { -1 };
    let n = if seed >> 40 != 0 { 15 } else { 4 }; let b = dice(seed + 4, t / 3, n + 3); let buttons = if b < n && t % 3 < 2 { 1u32 << b } else { 0 };
    // unplugged for five seconds every ten minutes
    let there = t % 6000 < 5950; if !there { return crate::playrec::Look { set: 0, ..Default::default() }; }
    crate::playrec::Look { axes: [(r * way.cos()) as i16 + tremble(0), (r * way.sin()) as i16 + tremble(1), cam * sign + tremble(2), tremble(3), 0, 0], buttons, there, pressed: 0, set: 0 }
}
/// The window's events; in a trial also a key of its own (W, pressed or let go) about every four seconds.
fn trial_keys(mut v: Vec<crate::liveinput::Ev>) -> Vec<crate::liveinput::Ev> {
    if let Some((seed, t)) = trial() {
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0); let now = t / 40;
        if LAST.swap(now, std::sync::atomic::Ordering::Relaxed) != now { let _ = seed; v.push(crate::liveinput::Ev::Key { scancode: 26, down: now % 2 == 1, repeat: false }); }
    }
    v
}
/// Controller `k` at this moment, with its set of button pictures; without one: nothing there.
fn look_at(k: usize, p: Option<&mut retro_sdl::gamepad::Pads>) -> crate::playrec::Look {
    if let Some((seed, t)) = trial() { return trial_look(seed + k as u64, t); }
    let Some(p) = p else { return crate::playrec::Look { set: 5, ..Default::default() } };
    let (s, pressed) = (p.poll(), p.pressed());
    let set = if crate::glyphs::on() { crate::glyphs::connected_set(k, p.id()) } else { 5 };
    let bits = s.map_or(0, |s| s.buttons.iter().enumerate().fold(0u32, |a, (i, b)| a | (*b as u32) << i));
    crate::playrec::Look { axes: s.map_or([0; 6], |s| s.axes), buttons: bits, there: s.is_some(), pressed, set }
}
fn reading(l: &crate::playrec::Look) -> Option<crate::livejoy::Reading> { l.there.then(|| crate::livejoy::Reading { axes: l.axes, buttons: std::array::from_fn(|i| l.buttons >> i & 1 != 0) }) }

/// A setting changed in the pause menu that takes effect at once, or, called at a level's load, for that level (menu.rs).
pub fn apply_setting(id: &str, on: bool) {
    match id {
        "brightness" => crate::ps1light::configure(on.then_some(crate::ps1light::GENERAL_GAIN)),
        "buttons" => crate::glyphs::switch(on),
        "jump" => crate::jumpbuf::configure(if on { crate::jumpbuf::DEFAULT_TICKS } else { 0 }),
        "letters" => { crate::hires::configure(on); crate::evenhud::configure(on); }
        "hud" => crate::widescreen::configure_hud(on),
        "vibration" => crate::rumble::switch_rumble(on),
        "unplug" => crate::rumble::switch_autopause(on),
        "distance" => { crate::widescreen::configure_draw_dist(on); crate::farobj::configure(on); crate::farobj::configure_edge(on); }
        "wake" => crate::widescreen::configure_actor_cone(on),
        "models" => crate::fullset::configure(on),
        _ => {}
    }
    eprintln!("settings: {id} {}", if on { "on" } else { "off" });
}

/// The call log is line-buffered (calllog.rs LineWriter): every line is on disk when it is written, so a trap or the
/// quit step loses nothing. Kept as the runner's one place to call before it exits.
pub fn flush_logs() {}

/// host memory for environment strings (_putenv / getenv)
pub const ENV_REGION: u32 = 0x7f20_0000;
/// live builds: the DIDEVICEINSTANCEA the host hands the game's EnumDevices callback (a host page, mapped on first use)
pub const JOY_INSTANCE: u32 = 0x7f10_0000;

/// the game thread's id for the clock law (the native host has one thread: every read advances the clock)
pub const CLOCK_THREAD: u64 = 1;
/// main-thread clock reads so far (the capture's T-line read count)
pub static CLOCK_READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// REGRANWICH_DIAG_HOTPLUG=<attach step>:<detach step>:<left x>,<left y>[,<button>...] (diagnostic smoke only):
/// an in-process SDL virtual gamepad (never real input) attached at the first step, held at that state, and detached
/// at the second; REGRANWICH_DIAG_HOTPLUG2 the same for a second pad (player 2's); every step logs the game's pad record mode (*0x4d096c + 1: 0x41 digital / keyboard, 0x73 analogue).
fn hotplug_diag(mem: &Mem) { hotplug_one(mem, 0, "REGRANWICH_DIAG_HOTPLUG"); hotplug_one(mem, 1, "REGRANWICH_DIAG_HOTPLUG2"); }
fn hotplug_one(_mem: &Mem, which: usize, var: &str) {
    use sdl3_sys::everything::*;
    thread_local! { static HPS: [std::cell::Cell<(u32, u32, u32)>; 2] = const { [const { std::cell::Cell::new((0, u32::MAX, 0)) }; 2] }; }
    let Ok(v) = std::env::var(var) else { return };
    let Some(st) = crate::calllog::step_now() else { return };
    let mut f = v.splitn(3, ':');
    let (Some(on), Some(off)) = (f.next().and_then(|x| x.parse::<u32>().ok()), f.next().and_then(|x| x.parse::<u32>().ok())) else { return };
    let vals: Vec<i32> = f.next().unwrap_or("").split(',').filter_map(|x| x.trim().parse().ok()).collect();
    HPS.with(|h| {
        let h = &h[which];
        let (id, last, _) = h.get();
        if st == last { return; }
        let mut id = id;
        unsafe {
            if st >= on && st < off && id == 0 {
                SDL_InitSubSystem(SDL_INIT_GAMEPAD);
                let mut d = SDL_VirtualJoystickDesc { ..Default::default() };
                d.version = core::mem::size_of::<SDL_VirtualJoystickDesc>() as u32;
                d.r#type = SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16;
                d.naxes = SDL_GAMEPAD_AXIS_COUNT.0 as u16;
                d.nbuttons = SDL_GAMEPAD_BUTTON_COUNT.0 as u16;
                d.name = c"reGranwich hotplug test pad".as_ptr();
                d.vendor_id = 0x045e; d.product_id = 0x02ea;
                let j = SDL_AttachVirtualJoystick(&d);
                id = j.0;
                let joy = SDL_OpenJoystick(j);
                if !joy.is_null() {
                    for (i, x) in vals.iter().take(2).enumerate() { SDL_SetJoystickVirtualAxis(joy, i as i32, (*x).clamp(-32768, 32767) as i16); }
                    for b in vals.iter().skip(2) { SDL_SetJoystickVirtualButton(joy, *b, true); }
                }
                eprintln!("hotplug: virtual pad attached at step {st} (id {id})");
            } else if let Some((b, down)) = (id != 0 && st < off).then(|| std::env::var("REGRANWICH_DIAG_PADPRESS").ok()).flatten().and_then(|v| v.split(';').find_map(|p| {
                // REGRANWICH_DIAG_PADPRESS=<pad 1 or 2>:<step>:<SDL button>[;...]: that button is down for four steps
                let n: Vec<u32> = p.split(':').filter_map(|x| x.trim().parse().ok()).collect(); if n.len() != 3 || n[0] != which as u32 + 1 { return None; }
                if st == n[1] { Some((n[2], true)) } else if st == n[1] + 4 { Some((n[2], false)) } else { None }
            })) {
                SDL_SetJoystickVirtualButton(SDL_GetJoystickFromID(SDL_JoystickID(id)), b as i32, down); eprintln!("padpress: pad {} button {b} {} at step {st}", which + 1, if down { "down" } else { "up" });
            } else if id != 0 && std::env::var("REGRANWICH_DIAG_PADTAP").ok().and_then(|v| v.parse::<u32>().ok()).is_some_and(|n| n != 0 && st < off && st % n == 0) {
                // REGRANWICH_DIAG_PADTAP=<n> (short presses): every n-th step a press of the south button that is over before the next poll
                let joy = SDL_GetJoystickFromID(SDL_JoystickID(id));
                for down in [true, false] { SDL_SetJoystickVirtualButton(joy, 0, down); SDL_UpdateJoysticks(); }
                eprintln!("padtap: step {st}");
            } else if st >= off && id != 0 {
                SDL_DetachVirtualJoystick(SDL_JoystickID(id));
                eprintln!("hotplug: virtual pad detached at step {st}");
                id = 0;
            }
        }
        h.set((id, st, 0));
    });
}

/// REGRANWICH_DIAG_HOTPLUG: the game's pad record after the tick's input read (*0x4d096c: +1 mode 0x41 digital / 0x73
/// analogue, +2 / +3 buttons, +6 / +7 stick), logged by native_run at the tick hook.
pub fn hotplug_record(mem: &Mem) {
    if !crate::env_set!("REGRANWICH_DIAG_HOTPLUG") { return; }
    if let r2 @ 1.. = mem.u32(0x4d0974) { if crate::env_set!("REGRANWICH_DIAG_HOTPLUG2") { eprintln!("hotplug2: step {:?} two-player {} record {:02x?}", crate::calllog::step_now(), crate::pad2::two_player(mem), (1..8).map(|i| mem.u8(r2 + i)).collect::<Vec<_>>()); } }
    let rec = mem.u32(0x4d096c);
    if rec == 0 { return; }
    eprintln!("hotplug: step {:?} pad record mode {:#x} stick {:#x} {:#x} buttons {:#x} {:#x}", crate::calllog::step_now(), mem.u8(rec + 1), mem.u8(rec + 6), mem.u8(rec + 7), mem.u8(rec + 2), mem.u8(rec + 3));
}
