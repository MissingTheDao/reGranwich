//! Downloads in process: on Windows through WinHTTP (a system DLL, also in Wine; no crate), elsewhere through the system's curl.
#[cfg(not(windows))]
pub fn download(url: &str, dest: &std::path::Path, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("only https downloads".to_string());
    }
    let mut cmd = std::process::Command::new("curl");
    cmd.args([
        "--fail",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--silent",
        "--show-error",
        "--output",
    ])
    .arg(dest)
    .arg(url)
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("curl did not start ({})", e))?;
    let total = None;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    let mut stderr = String::new();
                    if let Some(mut e) = child.stderr.take() { let _ = std::io::Read::read_to_string(&mut e, &mut stderr); }
                    return Err(format!("the download failed ({})", stderr.trim()));
                }
                break;
            }
            Ok(None) => {
                let size = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
                progress(size, total);
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Err(e) => return Err(format!("waiting for curl failed ({})", e)),
        }
    }

    Ok(())
}

#[cfg(windows)]
pub fn download(url: &str, dest: &std::path::Path, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<(), String> {
    use std::ffi::c_void;
    use std::io::Write;
    use std::ptr::{null, null_mut};

    type HINTERNET = *mut c_void;

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpOpen(agent: *const u16, access_type: u32, proxy: *const u16, bypass: *const u16, flags: u32) -> HINTERNET;
        fn WinHttpConnect(session: HINTERNET, server: *const u16, port: u16, reserved: u32) -> HINTERNET;
        fn WinHttpOpenRequest(connect: HINTERNET, verb: *const u16, object: *const u16, version: *const u16,
                              referrer: *const u16, accept_types: *const *const u16, flags: u32) -> HINTERNET;
        fn WinHttpSendRequest(req: HINTERNET, headers: *const u16, headers_len: u32, optional: *const c_void,
                              optional_len: u32, total_len: u32, context: usize) -> i32;
        fn WinHttpReceiveResponse(req: HINTERNET, reserved: *mut c_void) -> i32;
        fn WinHttpQueryHeaders(req: HINTERNET, info_level: u32, name: *const u16, buffer: *mut c_void,
                                buffer_len: *mut u32, index: *mut u32) -> i32;
        fn WinHttpReadData(req: HINTERNET, buffer: *mut c_void, to_read: u32, read: *mut u32) -> i32;
        fn WinHttpSetTimeouts(h: HINTERNET, resolve: i32, connect: i32, send: i32, receive: i32) -> i32;
        fn WinHttpSetOption(h: HINTERNET, option: u32, buffer: *const c_void, buffer_len: u32) -> i32;
        fn WinHttpCloseHandle(h: HINTERNET) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> u32;
    }

    const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    const WINHTTP_OPTION_SECURE_PROTOCOLS: u32 = 84;
    const WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2: u32 = 0x0000_0800;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 5;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

    #[derive(Debug)]
    struct Handle(HINTERNET);

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    if !url.starts_with("https://") {
        return Err("only https downloads".to_string());
    }

    let url = url["https://".len()..].to_string();
    let (host, path) = match url.find('/') {
        Some(pos) => (url[..pos].to_string(), url[pos..].to_string()),
        None => (url, "/".to_string()),
    };

    let (host, port) = match host.find(':') {
        Some(pos) => {
            let port_str = &host[pos + 1..];
            let port = port_str.parse::<u16>().map_err(|_| "invalid port")?;
            (host[..pos].to_string(), port)
        }
        None => (host, 443),
    };

    let last = || unsafe { GetLastError() };
    let agent = wide("reGranwich-launcher");
    let mut s = unsafe { WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0) };
    if s.is_null() { s = unsafe { WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, null(), null(), 0) }; }
    let session = Handle(s);
    if session.0.is_null() { return Err(format!("WinHTTP could not start (error {})", last())); }
    unsafe { WinHttpSetTimeouts(session.0, 30000, 30000, 30000, 60000) };
    // TLS 1.2 asked for by name: Windows 7 and 8.1 leave it out of WinHTTP's defaults, and the download servers take nothing
    // older. A system that cannot (Windows 7 without its update) says so here instead of failing at the connection
    let tls = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
    if unsafe { WinHttpSetOption(session.0, WINHTTP_OPTION_SECURE_PROTOCOLS, &tls as *const u32 as *const c_void, 4) } == 0 {
        return Err(format!("this Windows cannot make TLS 1.2 connections (error {}); install its updates", last()));
    }
    let host_w = wide(&host);
    let connect = Handle(unsafe { WinHttpConnect(session.0, host_w.as_ptr(), port, 0) });
    if connect.0.is_null() { return Err(format!("WinHTTP could not reach {host} (error {})", last())); }
    let (verb, object) = (wide("GET"), wide(&path));
    let req = Handle(unsafe { WinHttpOpenRequest(connect.0, verb.as_ptr(), object.as_ptr(), null(), null(), null(), WINHTTP_FLAG_SECURE) });
    if req.0.is_null() { return Err(format!("WinHTTP could not open the request (error {})", last())); }
    // what an attempt that broke off left in `dest` is kept: the server is asked for the rest (the caller checks the whole file's checksum)
    let have = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    let range = wide(&format!("Range: bytes={have}-"));
    let (extra, extra_len) = if have > 0 { (range.as_ptr(), u32::MAX) } else { (null(), 0) };
    let mut cut = Cut::from_env(have);
    if cut.as_ref().is_some_and(|c| c.down()) { return Err(format!("the connection to {host} failed (test)")); }
    let ok = unsafe { WinHttpSendRequest(req.0, extra, extra_len, null(), 0, 0, 0) != 0 && WinHttpReceiveResponse(req.0, null_mut()) != 0 };
    if !ok { return Err(format!("the connection to {host} failed (error {})", last())); }
    let req = req.0;

    let mut status: u32 = 0;
    let mut len = 4;
    let result = unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status as *mut _ as *mut c_void,
            &mut len,
            null_mut(),
        ) != 0
    };

    if !result { return Err(format!("no answer status from {host} (error {})", last())); }
    if status == 416 { let _ = std::fs::remove_file(dest); }   // nothing after what is there: the next attempt starts anew
    if status != 200 && !(status == 206 && have > 0) {
        return Err(format!("the server answered HTTP {}", status));
    }

    let mut content_length: u32 = 0;
    let mut len = 4;
    let has_len = unsafe { WinHttpQueryHeaders(req, WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER, null(),
        &mut content_length as *mut u32 as *mut c_void, &mut len, null_mut()) != 0 };
    let start = if status == 206 { have } else { 0 };   // 200: the server sends all of it again
    let total = has_len.then_some(start + content_length as u64);

    let mut file = if start > 0 { std::fs::OpenOptions::new().append(true).open(dest) } else { std::fs::File::create(dest) }.map_err(|e| format!("failed to create file: {}", e))?;
    let mut done = start;
    let mut buffer = vec![0u8; 64 * 1024];

    loop {
        let mut read = 0u32;
        let result = unsafe {
            WinHttpReadData(req, buffer.as_mut_ptr() as *mut c_void, buffer.len() as u32, &mut read)
        };

        if result == 0 {
            return Err(format!("the download from {host} broke off (error {})", last()));
        }

        if read == 0 {
            break;
        }

        file.write_all(&buffer[..read as usize])
            .map_err(|e| format!("failed to write to file: {}", e))?;
        done += read as u64;
        if let Some(c) = cut.as_mut() { if c.reached(done) { return Err(format!("the download from {host} broke off (test)")); } }
        progress(done, total);
    }

    if let Some(total) = total {
        if done != total {
            return Err("the download ended early".to_string());
        }
    }

    Ok(())
}

/// REGRANWICH_LAUNCHER_CUT=<bytes>:<seconds>:<file> (test): the first download that gets past so many bytes breaks off there, and no connection is made for so many seconds; `file` remembers when.
#[cfg(any(windows, test))]
struct Cut { at: u64, secs: u64, mark: std::path::PathBuf }
#[cfg(any(windows, test))]
impl Cut {
    fn from_env(have: u64) -> Option<Cut> { std::env::var("REGRANWICH_LAUNCHER_CUT").ok().and_then(|v| Cut::parse(&v)).filter(|c| c.mark.exists() || have < c.at) }
    fn parse(v: &str) -> Option<Cut> { let mut p = v.splitn(3, ':'); Some(Cut { at: p.next()?.parse().ok()?, secs: p.next()?.parse().ok()?, mark: p.next()?.into() }) }
    fn down(&self) -> bool { std::fs::metadata(&self.mark).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() < self.secs)) }
    fn reached(&mut self, done: u64) -> bool { done >= self.at && !self.mark.exists() && std::fs::write(&self.mark, b"cut").is_ok() }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_test_cut_happens_once_and_lasts() {
        let mark = std::env::temp_dir().join(format!("rg-cut-{}", std::process::id())); let _ = std::fs::remove_file(&mark);
        let mut c = super::Cut::parse(&format!("1000:60:{}", mark.display())).unwrap();
        assert!(!c.down() && !c.reached(999) && c.reached(1000) && c.down() && !c.reached(2000), "once");
        c.secs = 0; assert!(!c.down()); std::fs::remove_file(&mark).unwrap(); assert!(super::Cut::parse("x").is_none());
    }
    /// nothing is fetched without https; the error reaches the caller (seen with stock Wine 11.23)
    #[test]
    fn refuses_plain_http() {
        let out = std::env::temp_dir().join(format!("rn-net-{}", std::process::id()));
        let r = super::download("http://example.invalid/x", &out, &mut |_, _| {});
        assert!(r.as_ref().is_err_and(|e| e.contains("https")), "{r:?}");
        assert!(!out.exists());
    }
}
