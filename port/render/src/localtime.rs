//! The local wall time for the C library's _strtime / _strdate (live runs). Unix: libc localtime_r; Windows: the C
//! runtime's _localtime64_s. Game-agnostic. Hand-written (a few lines of FFI).

pub struct Tm { pub sec: i32, pub min: i32, pub hour: i32, pub mday: i32, pub mon: i32, pub year: i32 }

/// The C `struct tm` prefix both platforms share (int fields in this order; the rest is padding room).
#[repr(C)]
struct CTm { sec: i32, min: i32, hour: i32, mday: i32, mon: i32, year: i32, rest: [i32; 16] }

#[cfg(unix)]
unsafe extern "C" { fn localtime_r(t: *const i64, out: *mut CTm) -> *mut CTm; }
#[cfg(windows)]
unsafe extern "C" { fn _localtime64_s(out: *mut CTm, t: *const i64) -> i32; }

/// Now, local time: month 1..=12, full year.
pub fn now() -> Tm {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let mut c = CTm { sec: 0, min: 0, hour: 0, mday: 1, mon: 0, year: 70, rest: [0; 16] };
    #[cfg(unix)]
    let ok = unsafe { !localtime_r(&secs, &mut c).is_null() };
    #[cfg(windows)]
    let ok = unsafe { _localtime64_s(&mut c, &secs) == 0 };
    #[cfg(not(any(unix, windows)))]
    let ok = false;
    if !ok { c = CTm { sec: (secs % 60) as i32, min: (secs / 60 % 60) as i32, hour: (secs / 3600 % 24) as i32, mday: 1, mon: 0, year: 70, rest: [0; 16] }; }
    Tm { sec: c.sec, min: c.min, hour: c.hour, mday: c.mday, mon: c.mon + 1, year: c.year + 1900 }
}

/// A UTC breakdown of `secs` since 1970 (no time zone): month 1..=12, full year (Howard Hinnant's civil-from-days).
pub fn utc(secs: i64) -> Tm {
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let mday = doy - (153 * mp + 2) / 5 + 1;
    let mon = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if mon <= 2 { 1 } else { 0 };
    Tm { sec: (rem % 60) as i32, min: (rem / 60 % 60) as i32, hour: (rem / 3600) as i32, mday: mday as i32, mon: mon as i32, year: year as i32 }
}

#[cfg(test)]
mod tests {
    #[test]
    fn utc_breakdown() {
        // the capture clock's epoch + 719.6 s: the original's save "01/01/00, 00:11:59" (rec-full1-acc)
        let t = super::utc(946_684_800 + 719);
        assert_eq!((t.year, t.mon, t.mday, t.hour, t.min, t.sec), (2000, 1, 1, 0, 11, 59));
        let t = super::utc(951_782_400);   // 2000-02-29 00:00:00
        assert_eq!((t.year, t.mon, t.mday), (2000, 2, 29));
        let t = super::utc(0);
        assert_eq!((t.year, t.mon, t.mday, t.hour), (1970, 1, 1, 0));
    }
    #[test]
    fn plausible() {
        let t = super::now();
        assert!((0..=60).contains(&t.sec) && (0..60).contains(&t.min) && (0..24).contains(&t.hour));
        assert!((1..=31).contains(&t.mday) && (1..=12).contains(&t.mon) && t.year >= 2024);
    }
}
