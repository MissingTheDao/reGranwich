//! The DirectInput host: the native counterpart of the capture's a2m dinput-replay proxy, answering the
//! same calls the same way from the same pad file (A2MPAD1, one record per game step). Objects are tokens; their
//! methods arrive as com_call(object, vtable offset, args with `this` first). IDirectInputA: QueryInterface, AddRef,
//! Release, CreateDevice (system keyboard and mouse; the replay joystick only when the pad has one), EnumDevices
//! (reports the replay joystick only when the pad has one; its callback is game code, called by the host's com_call),
//! GetDeviceStatus. As in the proxy, GetVersion answers Windows 98 from DirectInputCreateA to the enumeration when the
//! pad file says so (`version`). IDirectInputDevice(2)A: GetCapabilities, SetProperty / Acquire / Unacquire / SetDataFormat /
//! SetEventNotification / SetCooperativeLevel / RunControlPanel / Initialize ok, GetDeviceState from the pad,
//! GetDeviceData no data, Poll S_FALSE, the rest E_NOTIMPL.

use sim::mem::Mem;

#[path = "../../../shared/files/pad.rs"]
pub mod pad;
use pad::Pad;

pub const DI_OK: u32 = 0;
pub const S_FALSE: u32 = 1;
pub const E_POINTER: u32 = 0x8000_4003;
pub const E_NOINTERFACE: u32 = 0x8000_4002;
pub const E_NOTIMPL: u32 = 0x8000_4001;
pub const DIERR_DEVICENOTREG: u32 = 0x8004_0154;

const TAIL: [u8; 8] = [0xbf, 0xc7, 0x44, 0x45, 0x53, 0x54, 0x00, 0x00];
fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> [u8; 16] {
    let mut g = [0u8; 16];
    g[0..4].copy_from_slice(&d1.to_le_bytes()); g[4..6].copy_from_slice(&d2.to_le_bytes()); g[6..8].copy_from_slice(&d3.to_le_bytes()); g[8..].copy_from_slice(&d4);
    g
}
fn sys_mouse() -> [u8; 16] { guid(0x6f1d_2b60, 0xd5a0, 0x11cf, TAIL) }
fn sys_keyboard() -> [u8; 16] { guid(0x6f1d_2b61, 0xd5a0, 0x11cf, TAIL) }
fn iid_unknown() -> [u8; 16] { guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]) }
fn iid_dinput_a() -> [u8; 16] { guid(0x8952_1360, 0xaa8a, 0x11cf, TAIL) }
fn iid_device_a() -> [u8; 16] { guid(0x5944_e680, 0xc92e, 0x11cf, TAIL) }
fn iid_device2_a() -> [u8; 16] { guid(0x5944_e682, 0xc92e, 0x11cf, TAIL) }
pub fn replay_joy() -> [u8; 16] { guid(0xa2a2_a2a2, 0x0a2a, 0x0001, *b"a2mpad\0\0") }

pub const TOK_DI: u32 = 0x000c_0010;
pub const TOK_DEV_BASE: u32 = 0x000c_1000;
pub const KIND_KEYBOARD: u32 = 1;
pub const KIND_MOUSE: u32 = 2;
pub const KIND_JOYSTICK: u32 = 3;

/// joystick reads in a row that may answer "unplugged"; a step of the game has two at most, with a look at its messages in between
const PATIENCE: u32 = 16;
pub struct DInput {
    pub pad: Option<Pad>,
    devices: Vec<u32>,
    /// live builds: the keyboard state by DIK code (0x80 = down), written by the window host's event pump; when set it
    /// answers the keyboard's GetDeviceState instead of the pad file
    pub live_keys: Option<[u8; 256]>,
    /// live builds with gamepad support: the joystick the game finds (EnumDevices, answered by the host's com_call so
    /// the game's own callback runs), its axis properties, and the gamepad reading of the last pump (None = no pad)
    pub live_joy: Option<crate::livejoy::LiveJoy>,
    pub live_reading: Option<crate::livejoy::Reading>,
    /// joystick reads without a pad since the game last looked at its messages
    pub waiting: u32,
    /// short presses, cleared by the game's own read
    pub latch: crate::livejoy::Latch,
    /// a pad file with a joystick: between DirectInputCreateA and EnumDevices (the proxy's window, dinput-replay lib.rs)
    joy_setup: bool,
}

impl DInput {
    pub fn new(pad: Option<Pad>) -> DInput { DInput { pad, devices: Vec::new(), live_keys: None, live_joy: None, live_reading: None, waiting: 0, latch: Default::default(), joy_setup: false } }
    pub fn pad_joystick(&self) -> bool { self.pad.as_ref().is_some_and(|p| p.has_joystick()) }
    /// the version the game sees now: Some = the joystick setup's answer (Windows 98)
    pub fn version(&self) -> Option<u32> { self.joy_setup.then_some(pad::WIN98) }
    pub fn joy_setup_done(&mut self) { self.joy_setup = false; }
    fn kind(&self, obj: u32) -> Option<u32> {
        let i = obj.checked_sub(TOK_DEV_BASE)? / 0x10;
        self.devices.get(i as usize).copied()
    }
    pub fn is_object(&self, obj: u32) -> bool { obj == TOK_DI || self.kind(obj).is_some() }
    fn put(mem: &mut Mem, at: u32, v: u32) { mem.write_bytes(at, &v.to_le_bytes()); }

    /// DirectInputCreateA(hinst, version, &out, outer)
    pub fn create(&mut self, mem: &mut Mem, out: u32) -> u32 {
        if out == 0 { return E_POINTER; }
        Self::put(mem, out, TOK_DI);
        self.joy_setup = self.pad.as_ref().is_some_and(|p| p.win98());
        DI_OK
    }

    /// A method of one of the host's DirectInput objects; `step` = the current game step (None before step 0).
    pub fn call(&mut self, mem: &mut Mem, obj: u32, slot: u32, args: &[u32], step: Option<u32>) -> u32 {
        let a = |k: usize| args.get(k).copied().unwrap_or(0);
        let g = |mem: &Mem, p: u32| mem.read_bytes(p, 16).map(|b| { let mut x = [0u8; 16]; x.copy_from_slice(&b); x });
        if obj == TOK_DI {
            return match slot {
                0x00 => { if a(2) == 0 { return E_POINTER; } let id = g(mem, a(1));
                          if id == Some(iid_unknown()) || id == Some(iid_dinput_a()) { Self::put(mem, a(2), obj); DI_OK } else { Self::put(mem, a(2), 0); E_NOINTERFACE } }
                0x04 => 2,
                0x08 => 1,
                0x0c => {
                    if a(2) == 0 || a(1) == 0 { return E_POINTER; }
                    let id = g(mem, a(1));
                    let joy = self.pad_joystick() || self.live_joy.is_some();
                    let kind = if id == Some(sys_keyboard()) { KIND_KEYBOARD } else if id == Some(sys_mouse()) { KIND_MOUSE }
                               else if id == Some(replay_joy()) && joy { KIND_JOYSTICK } else { Self::put(mem, a(2), 0); return DIERR_DEVICENOTREG };
                    self.devices.push(kind);
                    Self::put(mem, a(2), TOK_DEV_BASE + 0x10 * (self.devices.len() as u32 - 1));
                    DI_OK
                }
                0x10 => {
                    self.joy_setup = false;
                    if self.pad_joystick() && (a(1) == 0 || a(1) == 4) { panic!("native host: the joystick's EnumDevices belongs to the host's com_call"); }
                    DI_OK
                }
                0x14 => { let id = g(mem, a(1)); if id == Some(sys_keyboard()) || id == Some(sys_mouse()) || id == Some(replay_joy()) { DI_OK } else { DIERR_DEVICENOTREG } }
                0x18 | 0x1c => DI_OK,
                _ => E_NOTIMPL,
            };
        }
        let Some(kind) = self.kind(obj) else { panic!("native host: com_call on an unknown object {obj:#x}") };
        match slot {
            0x00 => { if a(2) == 0 { return E_POINTER; } let id = g(mem, a(1));
                      if id == Some(iid_unknown()) || id == Some(iid_device_a()) || id == Some(iid_device2_a()) { Self::put(mem, a(2), obj); DI_OK } else { Self::put(mem, a(2), 0); E_NOINTERFACE } }
            0x04 => 2,
            0x08 => 1,
            0x0c => {
                // DIDEVCAPS: dwSize, dwFlags, dwDevType, dwAxes, dwButtons, dwPOVs, up to the caller's dwSize
                let p = a(1); if p == 0 { return E_POINTER; }
                let size = mem.read_bytes(p, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0);
                let (ty, axes, buttons, povs) = match kind { KIND_KEYBOARD => (3, 0, 128, 0), KIND_MOUSE => (2, 3, 4, 0), _ => (4 | (1 << 8), 2, 8, 1) };
                let v = [size, 1, ty, axes, buttons, povs];
                for i in 1..(size as usize / 4).min(6) { Self::put(mem, p + 4 * i as u32, v[i]); }
                DI_OK
            }
            // SetProperty(rguidProp, DIPROPHEADER*): the live joystick keeps its axis range / dead zone
            0x18 if kind == KIND_JOYSTICK && self.live_joy.is_some() => {
                let p = a(2); if p == 0 { return E_POINTER; }
                let (obj_, how, x, y) = (mem.u32(p + 8), mem.u32(p + 12), mem.i32(p + 16), mem.i32(p + 20));
                if let Some(j) = self.live_joy.as_mut() { j.set_property(a(1), obj_, how, x, y); }
                DI_OK
            }
            0x18 | 0x1c | 0x20 | 0x2c | 0x30 | 0x34 | 0x40 | 0x44 => DI_OK,
            0x24 => {
                self.joy_setup = false;
                let (cb, data) = (a(1), a(2)); if data == 0 { return E_POINTER; }
                // pad hotplug: the live joystick is always offered; while no pad is connected
                // a read answers DIERR_UNPLUGGED, which the game's reader 0x40eaa0 takes silently (no log, no re-acquire):
                // that tick uses the keyboard path (pad record stays digital)
                if kind == KIND_JOYSTICK && crate::env_set!("REGRANWICH_DIAG_HOTPLUG") { eprintln!("hotplug: step {step:?} joystick read: {}", if self.live_reading.is_some() { "pad state" } else { "unplugged" }); }
                // the first menu waits for a button of the joystick (0x41b1f0) and looks at its messages only after a read that worked: without a pad it
                // never came back, and the window could not be closed. After a few reads in a row it gets a pad at rest, so that "back" works.
                if kind == KIND_JOYSTICK && crate::livejoy::unplugged(self.live_joy.is_some(), self.live_reading.is_some()) { self.waiting += 1; if self.waiting <= PATIENCE { crate::playrec::given(true, None); return crate::livejoy::DIERR_UNPLUGGED; } }
                if kind == KIND_JOYSTICK && self.live_joy.is_none() && self.pad.as_ref().is_some_and(|p| p.joystick_unplugged(step)) { return crate::livejoy::DIERR_UNPLUGGED; }
                let mut out = vec![0u8; cb as usize];
                if let (KIND_KEYBOARD, Some(k)) = (kind, self.live_keys.as_ref()) {
                    let n = out.len().min(256); out[..n].copy_from_slice(&k[..n]);
                } else if let (KIND_JOYSTICK, Some(j)) = (kind, self.live_joy.as_ref()) {
                    let s = j.state(self.live_reading.as_ref()); self.latch.read(); if s[0x30] != 0 && crate::env_set!("REGRANWICH_DIAG_PADTAP") { eprintln!("padtap: the game reads south pressed at step {step:?}"); } let n = out.len().min(s.len()); out[..n].copy_from_slice(&s[..n]);
                    // REGRANWICH_JOYLOG=1 (diagnostic only): every 300th joystick read, the state the game gets
                    if crate::env_set!("REGRANWICH_JOYLOG") {
                        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                        if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 300 == 0 {
                            eprintln!("live: joystick read {step:?}: x {} y {} buttons {:02x?}", i32::from_le_bytes(s[0..4].try_into().unwrap()), i32::from_le_bytes(s[4..8].try_into().unwrap()), &s[0x30..0x3c]);
                        }
                    }
                } else if let Some(p) = &self.pad {
                    match kind {
                        KIND_KEYBOARD => p.keyboard(step, &mut out),
                        KIND_JOYSTICK => { let n = out.len().min(pad::JOY_BYTES); p.joystick(step, &mut out[..n]); }
                        _ => {}
                    }
                }
                if kind != KIND_MOUSE { crate::playrec::given(kind == KIND_JOYSTICK, Some(&out)); }
                mem.write_bytes(data, &out);
                DI_OK
            }
            0x28 => { if a(3) != 0 { Self::put(mem, a(3), 0); } DI_OK }
            0x64 => S_FALSE,
            _ => E_NOTIMPL,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pad_with_return_at(step: u32, steps: u32) -> Pad {
        let mut b = pad::MAGIC.to_vec();
        b.extend(steps.to_le_bytes()); b.extend(0u32.to_le_bytes());
        for s in 0..steps { let mut k = [0u8; 32]; if s == step { k[0x1c / 8] |= 1 << (0x1c % 8); } b.extend(k); b.extend(0u32.to_le_bytes()); }
        Pad::parse(&b).unwrap()
    }
    #[test]
    fn waiting_for_a_button_without_a_pad_ends() {
        let mut d = DInput::new(None); d.live_joy = Some(crate::livejoy::LiveJoy::new()); let mut m = Mem::default(); m.add(0x500000, vec![0xff; 0x1000]);
        d.create(&mut m, 0x500000); m.write_bytes(0x500100, &replay_joy());
        assert_eq!(d.call(&mut m, TOK_DI, 0x0c, &[TOK_DI, 0x500100, 0x500004, 0], None), DI_OK); let dev = m.u32(0x500004);
        let mut read = |d: &mut DInput| d.call(&mut m, dev, 0x24, &[dev, 0x50, 0x500200], None);
        for _ in 0..5 { assert_eq!([read(&mut d), read(&mut d)], [crate::livejoy::DIERR_UNPLUGGED; 2]); d.waiting = 0; }   // in the game: two reads a step
        let n = (0..100).take_while(|_| read(&mut d) != DI_OK).count(); assert_eq!(n as u32, PATIENCE);
        assert!(m.read_bytes(0x500230, 32).unwrap().iter().all(|b| *b == 0), "no button down");
    }
    #[test]
    fn joystick_from_the_pad_file() {
        // step 0 unplugged, step 1 at x = 9; no joystick without the flag
        let mut b = pad::MAGIC.to_vec();
        b.extend(2u32.to_le_bytes()); b.extend(3u32.to_le_bytes());
        for (aux, x) in [(2u32, 0u8), (0, 9)] { b.extend([0; 32]); b.extend(aux.to_le_bytes()); let mut j = [0u8; pad::JOY_BYTES]; j[0] = x; b.extend(j); }
        let mut d = DInput::new(Some(Pad::parse(&b).unwrap()));
        let mut m = Mem::default();
        m.add(0x500000, vec![0; 0x1000]);
        assert_eq!(d.version(), None);
        d.create(&mut m, 0x500000);
        assert_eq!(d.version(), Some(0xc000_0a04));
        d.joy_setup_done();
        assert_eq!(d.version(), None);
        m.write_bytes(0x500100, &replay_joy());
        assert_eq!(d.call(&mut m, TOK_DI, 0x0c, &[TOK_DI, 0x500100, 0x500004, 0], None), DI_OK);
        let dev = m.u32(0x500004);
        let un = crate::livejoy::DIERR_UNPLUGGED;
        assert_eq!([None, Some(0), Some(1), Some(7)].map(|s| d.call(&mut m, dev, 0x24, &[dev, 0x50, 0x500200], s)), [un, un, DI_OK, un]);
        d.call(&mut m, dev, 0x24, &[dev, 0x50, 0x500200], Some(1));
        assert_eq!(m.u32(0x500200), 9);
        let mut k = DInput::new(Some(pad_with_return_at(0, 1)));
        k.create(&mut m, 0x500000);
        assert_eq!(k.version(), None, "a keyboard recording keeps the real version");
        assert_eq!(k.call(&mut m, TOK_DI, 0x0c, &[TOK_DI, 0x500100, 0x500004, 0], None), DIERR_DEVICENOTREG);
    }
    #[test]
    fn keyboard_device_from_the_pad() {
        let mut d = DInput::new(Some(pad_with_return_at(2, 4)));
        let mut m = Mem::default();
        m.add(0x500000, vec![0; 0x1000]);
        assert_eq!(d.create(&mut m, 0x500000), DI_OK);
        m.write_bytes(0x500100, &sys_keyboard());
        assert_eq!(d.call(&mut m, TOK_DI, 0x0c, &[TOK_DI, 0x500100, 0x500004, 0], None), DI_OK);
        let dev = u32::from_le_bytes(m.read_bytes(0x500004, 4).unwrap().try_into().unwrap());
        assert_eq!(d.call(&mut m, dev, 0x24, &[dev, 256, 0x500200], Some(2)), DI_OK);
        assert_eq!(m.read_bytes(0x500200 + 0x1c, 1).unwrap(), [0x80]);
        d.call(&mut m, dev, 0x24, &[dev, 256, 0x500200], Some(1));
        assert_eq!(m.read_bytes(0x500200 + 0x1c, 1).unwrap(), [0]);
        m.write_bytes(0x500300, &[9u8; 16]);
        assert_eq!(d.call(&mut m, TOK_DI, 0x0c, &[TOK_DI, 0x500300, 0x500008, 0], None), DIERR_DEVICENOTREG);
        assert_eq!(d.call(&mut m, dev, 0x64, &[dev], None), S_FALSE);
    }
}
