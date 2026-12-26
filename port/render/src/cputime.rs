//! This thread's processor time so far, in ns, for the timing logs (REGRANWICH_DIAG_STEPLOG, _PRESENTLOG). Linux: CLOCK_THREAD_CPUTIME_ID (/proc's
//! schedstat only moves with the scheduler's tick). Windows: QueryThreadCycleTime, whose unit is the time stamp counter's, measured once against the
//! wall clock (GetThreadTimes moves in 15.6 ms steps). Elsewhere 0. Game-agnostic. Hand-written (a few lines of FFI).

#[cfg(target_os = "linux")]
pub fn thread_ns() -> u64 {
    unsafe extern "C" { fn clock_gettime(id: i32, t: *mut [i64; 2]) -> i32; }
    let mut t = [0i64; 2]; if unsafe { clock_gettime(3, &mut t) } != 0 { return 0; }
    t[0] as u64 * 1_000_000_000 + t[1] as u64
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub fn thread_ns() -> u64 {
    unsafe extern "system" { fn GetCurrentThread() -> isize; fn QueryThreadCycleTime(h: isize, c: *mut u64) -> i32; }
    static NS_PER_TICK: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    let k = *NS_PER_TICK.get_or_init(|| {
        let tsc = || unsafe { std::arch::x86_64::_rdtsc() };
        let (a, t) = (tsc(), std::time::Instant::now());
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (ns, b) = (t.elapsed().as_nanos() as f64, tsc());
        ns / (b.wrapping_sub(a)).max(1) as f64
    });
    let mut c = 0u64; if unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut c) } == 0 { return 0; }
    (c as f64 * k) as u64
}

#[cfg(not(any(target_os = "linux", all(windows, target_arch = "x86_64"))))]
pub fn thread_ns() -> u64 { 0 }

#[cfg(test)]
mod tests {
    #[test]
    fn counts_work_not_sleep() {
        super::thread_ns();
        let (a, t) = (super::thread_ns(), std::time::Instant::now());
        std::thread::sleep(std::time::Duration::from_millis(60));
        let b = super::thread_ns();
        let mut x = 1u64; let w = std::time::Instant::now();
        while w.elapsed().as_millis() < 40 { x = std::hint::black_box(x.wrapping_mul(3)); }
        let c = super::thread_ns();
        assert!(t.elapsed().as_millis() >= 100);
        assert!(b - a < 20_000_000, "sleep counted: {}", b - a);
        assert!(c - b > 5_000_000 && c - b < 60_000_000, "work not counted: {}", c - b);
    }
}
