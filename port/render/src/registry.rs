//! The game's registry, host side (boot closure rows: reg_read 0x4146d0, RegOpenKeyExA, RegQueryValueExA, RegCloseKey).
//! The values are the capture prefix's (tools/game/wine_capture.sh): under HKCU\Software\Infogrames\Bugs Bunny & Taz -
//! Time Busters, "installation path" = "C:\tb" (a virtual path: loadio maps it to the real install folder) and
//! "language" = 0 (DWORD). Every other key or value is ERROR_FILE_NOT_FOUND (2).

use sim::mem::Mem;

pub const HKCU: u32 = 0x8000_0001;
pub const HKLM: u32 = 0x8000_0002;
pub const KEY_TOKEN: u32 = 0x0003_0010;
pub const SGI_KEY_TOKEN: u32 = 0x0003_0020;
pub const GAME_KEY: &str = "software\\infogrames\\bugs bunny & taz - time busters";
/// HKLM\Software\Silicon Graphics\OpenGL (the capture prefix: present, OverrideDispatch absent: reset before every run)
pub const SGI_KEY: &str = "software\\silicon graphics\\opengl";
pub const INSTALL_PATH: &str = "C:\\tb";

pub enum Value { Str(Vec<u8>), Dword(u32) }

pub struct Registry { pub values: Vec<(String, Value)>, /// values of the SGI OpenGL key (empty at start)
    pub sgi: Vec<(String, Value)> }

impl Default for Registry {
    fn default() -> Self {
        Registry { values: vec![("installation path".into(), Value::Str(INSTALL_PATH.as_bytes().to_vec())), ("language".into(), Value::Dword(0))], sgi: Vec::new() }
    }
}

impl Registry {
    pub fn get(&self, name: &str) -> Option<&Value> { self.values.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v) }
    fn key_token(mem: &Mem, root: u32, sub: u32) -> Option<u32> {
        let s = String::from_utf8_lossy(&mem.cstr_bytes(sub)).to_lowercase();
        match (root, s.trim_matches('\\')) { (HKCU, GAME_KEY) => Some(KEY_TOKEN), (HKLM, SGI_KEY) => Some(SGI_KEY_TOKEN), _ => None }
    }
    fn store(&self, key: u32) -> Option<&Vec<(String, Value)>> { match key { KEY_TOKEN => Some(&self.values), SGI_KEY_TOKEN => Some(&self.sgi), _ => None } }
    fn store_mut(&mut self, key: u32) -> Option<&mut Vec<(String, Value)>> { match key { KEY_TOKEN => Some(&mut self.values), SGI_KEY_TOKEN => Some(&mut self.sgi), _ => None } }

    /// RegCreateKeyExA(root, sub, res, class, opts, sam, sa, &key, &disposition): the two known keys open
    /// (REG_OPENED_EXISTING_KEY 2); others ERROR_ACCESS_DENIED 5 (no new keys).
    pub fn create(&self, mem: &mut Mem, root: u32, sub: u32, out: u32, disp: u32) -> u32 {
        let Some(t) = Self::key_token(mem, root, sub) else { return 5 };
        if out != 0 { mem.write_bytes(out, &t.to_le_bytes()); }
        if disp != 0 { mem.write_bytes(disp, &2u32.to_le_bytes()); }
        0
    }
    /// RegSetValueExA(key, name, res, type, data, size): REG_DWORD 4 / REG_SZ 1 stored for the run (never persisted).
    pub fn set(&mut self, mem: &mut Mem, key: u32, name: u32, ty: u32, data: u32, size: u32) -> u32 {
        let n = String::from_utf8_lossy(&mem.cstr_bytes(name)).into_owned();
        let v = match ty {
            4 => Value::Dword(mem.read_bytes(data, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0)),
            1 => Value::Str(mem.read_bytes(data, size as usize).unwrap_or_default().into_iter().take_while(|&c| c != 0).collect()),
            _ => return 87,   // ERROR_INVALID_PARAMETER
        };
        let Some(st) = self.store_mut(key) else { return 6 };
        st.retain(|(k, _)| !k.eq_ignore_ascii_case(&n));
        st.push((n, v));
        0
    }

    /// RegOpenKeyExA(root, subkey, opts, sam, &key): the game key under HKCU opens.
    pub fn open(&self, mem: &mut Mem, root: u32, sub: u32, out: u32) -> u32 {
        let Some(t) = Self::key_token(mem, root, sub) else { return 2 };
        if out != 0 { mem.write_bytes(out, &t.to_le_bytes()); }
        0
    }

    /// RegQueryValueExA(key, name, reserved, &type, data, &size): REG_SZ 1 / REG_DWORD 4; ERROR_MORE_DATA 234 if the
    /// size is too small (size set to the needed one).
    pub fn query(&self, mem: &mut Mem, key: u32, name: u32, ty: u32, data: u32, size: u32) -> u32 {
        let n = String::from_utf8_lossy(&mem.cstr_bytes(name)).into_owned();
        let Some(st) = self.store(key) else { return 6 };   // ERROR_INVALID_HANDLE
        let Some((_, v)) = st.iter().find(|(k, _)| k.eq_ignore_ascii_case(&n)) else { return 2 };
        let (t, bytes) = match v { Value::Str(s) => { let mut b = s.clone(); b.push(0); (1u32, b) } Value::Dword(d) => (4u32, d.to_le_bytes().to_vec()) };
        if ty != 0 { mem.write_bytes(ty, &t.to_le_bytes()); }
        let have = if size != 0 { mem.read_bytes(size, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0) } else { 0 };
        if size != 0 { mem.write_bytes(size, &(bytes.len() as u32).to_le_bytes()); }
        if data == 0 { return 0; }
        if (have as usize) < bytes.len() { return 234; }
        mem.write_bytes(data, &bytes);
        0
    }

    /// 0x414770: language = arg & 0xff as a DWORD (decompile; kept in memory for the run)
    pub fn write_language(&mut self, v: u32) {
        if let Some((_, x)) = self.values.iter_mut().find(|(n, _)| n == "language") { *x = Value::Dword(v & 0xff); }
    }

    /// 0x4146d0: the low byte of "language", 0xff when the key or value is missing.
    pub fn read_language(&self) -> u32 {
        match self.get("language") { Some(Value::Dword(d)) => d & 0xff, _ => 0xff }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn game_key_values() {
        let r = Registry::default();
        let mut m = Mem::default();
        m.add(0x500000, vec![0; 0x1000]);
        m.write_bytes(0x500000, b"Software\\Infogrames\\Bugs Bunny & Taz - Time Busters\0");
        m.write_bytes(0x500100, b"installation path\0");
        assert_eq!(r.open(&mut m, HKCU, 0x500000, 0x500200), 0);
        assert_eq!(m.read_bytes(0x500200, 4).unwrap(), KEY_TOKEN.to_le_bytes());
        m.write_bytes(0x500204, &0x104u32.to_le_bytes());
        assert_eq!(r.query(&mut m, KEY_TOKEN, 0x500100, 0x500208, 0x500300, 0x500204), 0);
        assert_eq!(m.cstr_bytes(0x500300), b"C:\\tb");
        assert_eq!(m.read_bytes(0x500204, 4).unwrap(), 6u32.to_le_bytes());
        m.write_bytes(0x500204, &2u32.to_le_bytes());
        assert_eq!(r.query(&mut m, KEY_TOKEN, 0x500100, 0, 0x500300, 0x500204), 234);
        assert_eq!(r.read_language(), 0);
        m.write_bytes(0x500400, b"Software\\Silicon Graphics\\OpenGL\0");
        m.write_bytes(0x500500, b"OverrideDispatch\0");
        assert_eq!(r.open(&mut m, HKLM, 0x500400, 0x500200), 0);
        assert_eq!(r.query(&mut m, SGI_KEY_TOKEN, 0x500500, 0, 0x500300, 0x500204), 2);   // absent, as the capture
        let mut r = r;
        m.write_bytes(0x500600, &1u32.to_le_bytes());
        assert_eq!(r.set(&mut m, SGI_KEY_TOKEN, 0x500500, 4, 0x500600, 4), 0);
        m.write_bytes(0x500204, &4u32.to_le_bytes());
        assert_eq!(r.query(&mut m, SGI_KEY_TOKEN, 0x500500, 0, 0x500300, 0x500204), 0);
        m.write_bytes(0x500000, b"Software\\Other\0");
        assert_eq!(r.open(&mut m, HKCU, 0x500000, 0x500200), 2);
    }
}
