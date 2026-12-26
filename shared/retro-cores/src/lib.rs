//! Keeps a game's busy threads on the fast cores of a CPU that has fast and slow ones. Call [`pin_current_thread`] at the
//! start of each busy thread. CPUs with equal cores, or whose cores cannot be told apart, are left alone.
//!
//! Linux: the kernel's list of performance cores (Intel hybrid CPUs), else the cores' top frequencies; a hard affinity, inherited by
//! threads started afterwards. Windows: the cores' efficiency classes; CPU sets, a preference the system may override.
//! Elsewhere: nothing.

use std::fmt;

/// Fewer fast CPUs than this: no pinning (the game's threads would crowd each other).
pub const MIN_FAST: usize = 3;

/// What [`pin_current_thread`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Kept on `fast` (logical CPU numbers; on Windows CPU set ids) of `total` usable CPUs.
    Pinned { fast: Vec<usize>, total: usize },
    /// All cores are equal, too few are fast, or their speeds are unknown: nothing changed.
    NotNeeded,
    /// The system refused.
    Failed(String),
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Outcome::Pinned { fast, total } => write!(f, "kept on the {} fast of {total} CPUs {fast:?}", fast.len()),
            Outcome::NotNeeded => write!(f, "not pinned (equal cores, too few fast ones, or speeds unknown)"),
            Outcome::Failed(e) => write!(f, "not pinned ({e})"),
        }
    }
}

/// The fast CPUs among `cpus` (number, top frequency in kHz; 0 = unknown), or None when there is nothing to choose.
///
/// Fast means above the largest relative gap between neighbouring frequencies, if that gap is at least 10 %. A fixed distance from
/// the fastest CPU would pick only the favoured cores of a CPU whose other fast cores clock a few percent lower.
pub fn fast_by_frequency(cpus: &[(usize, u64)]) -> Option<Vec<usize>> {
    if cpus.iter().any(|c| c.1 == 0) { return None; }
    let mut f: Vec<u64> = cpus.iter().map(|c| c.1).collect();
    f.sort_unstable();
    f.dedup();
    let floor = f.windows(2).filter(|w| w[0] * 10 <= w[1] * 9).max_by(|a, b| (a[1] * b[0]).cmp(&(b[1] * a[0])))?[1];
    enough(cpus.iter().filter(|c| c.1 >= floor).map(|c| c.0).collect(), cpus.len())
}

/// The CPUs of the highest class (Windows: a higher efficiency class is a faster core), or None when there is nothing to choose.
pub fn fast_by_class(cpus: &[(usize, u8)]) -> Option<Vec<usize>> {
    let top = cpus.iter().map(|c| c.1).max()?;
    enough(cpus.iter().filter(|c| c.1 == top).map(|c| c.0).collect(), cpus.len())
}

fn enough(fast: Vec<usize>, total: usize) -> Option<Vec<usize>> { (fast.len() >= MIN_FAST && fast.len() < total).then_some(fast) }

/// A kernel CPU list ("0-3,8,10-11"); None if it is malformed or empty.
pub fn parse_cpu_list(s: &str) -> Option<Vec<usize>> {
    let mut v = Vec::new();
    for part in s.trim().split(',') {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let (a, b): (usize, usize) = (a.parse().ok()?, b.parse().ok()?);
        if a > b || b > 4095 { return None; }
        v.extend(a..=b);
    }
    Some(v)
}

/// The fast CPUs among `usable`, read below `sys` (normally `/sys/devices`).
pub fn fast_from_sysfs(sys: &std::path::Path, usable: &[usize]) -> Option<Vec<usize>> {
    let read = |p: String| std::fs::read_to_string(sys.join(p)).ok();
    if let Some(p) = read("cpu_core/cpus".into()).and_then(|s| parse_cpu_list(&s)) {
        return enough(usable.iter().copied().filter(|c| p.contains(c)).collect(), usable.len());
    }
    let f: Vec<(usize, u64)> = usable.iter()
        .map(|&c| (c, read(format!("system/cpu/cpu{c}/cpufreq/cpuinfo_max_freq")).and_then(|s| s.trim().parse().ok()).unwrap_or(0))).collect();
    fast_by_frequency(&f)
}

/// Keeps the calling thread on the fast cores, within the CPUs it may use now.
#[cfg(target_os = "linux")]
pub fn pin_current_thread() -> Outcome { pin_linux(std::path::Path::new("/sys/devices")) }

#[cfg(target_os = "linux")]
fn pin_linux(sys: &std::path::Path) -> Outcome {
    let size = std::mem::size_of::<libc::cpu_set_t>();
    // SAFETY: cpu_set_t is plain data; the calls get its real size and act on the calling thread (pid 0)
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    if unsafe { libc::sched_getaffinity(0, size, &mut set) } != 0 { return Outcome::Failed(std::io::Error::last_os_error().to_string()); }
    let usable: Vec<usize> = (0..libc::CPU_SETSIZE as usize).filter(|&c| unsafe { libc::CPU_ISSET(c, &set) }).collect();
    let Some(fast) = fast_from_sysfs(sys, &usable) else { return Outcome::NotNeeded };
    set = unsafe { std::mem::zeroed() };
    for &c in &fast { unsafe { libc::CPU_SET(c, &mut set) } }
    if unsafe { libc::sched_setaffinity(0, size, &set) } != 0 { return Outcome::Failed(std::io::Error::last_os_error().to_string()); }
    Outcome::Pinned { fast, total: usable.len() }
}

/// Keeps the calling thread preferably on the fast cores.
#[cfg(windows)]
pub fn pin_current_thread() -> Outcome {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemCpuSetInformation(info: *mut c_void, len: u32, returned: *mut u32, process: *mut c_void, flags: u32) -> i32;
        fn SetThreadSelectedCpuSets(thread: *mut c_void, ids: *const u32, count: u32) -> i32;
        fn GetCurrentThread() -> *mut c_void;
    }
    let mut need = 0u32;
    // SAFETY: the first call only asks for the size; the second gets a buffer of that size
    unsafe { GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut need, std::ptr::null_mut(), 0) };
    let mut buf = vec![0u8; need as usize];
    if need == 0 || unsafe { GetSystemCpuSetInformation(buf.as_mut_ptr().cast(), need, &mut need, std::ptr::null_mut(), 0) } == 0 {
        return Outcome::Failed(std::io::Error::last_os_error().to_string());
    }
    let cpus = parse_cpu_sets(&buf[..(need as usize).min(buf.len())]);
    let Some(fast) = fast_by_class(&cpus) else { return Outcome::NotNeeded };
    let ids: Vec<u32> = fast.iter().map(|&i| i as u32).collect();
    // SAFETY: ids outlives the call; GetCurrentThread is a pseudo handle
    if unsafe { SetThreadSelectedCpuSets(GetCurrentThread(), ids.as_ptr(), ids.len() as u32) } == 0 {
        return Outcome::Failed(std::io::Error::last_os_error().to_string());
    }
    Outcome::Pinned { fast, total: cpus.len() }
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn pin_current_thread() -> Outcome { Outcome::NotNeeded }

/// SYSTEM_CPU_SET_INFORMATION records: size at 0, type at 4 (0 = CPU set), id at 8, efficiency class at 18.
/// Returns (id, efficiency class).
pub fn parse_cpu_sets(mut b: &[u8]) -> Vec<(usize, u8)> {
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let mut v = Vec::new();
    while b.len() >= 20 {
        let size = u32_at(b, 0) as usize;
        if size < 20 || size > b.len() { break; }
        if u32_at(b, 4) == 0 { v.push((u32_at(b, 8) as usize, b[18])); }
        b = &b[size..];
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cpus(f: &[u64]) -> Vec<(usize, u64)> { f.iter().copied().enumerate().collect() }

    #[test]
    fn by_frequency() {
        // three fast cores, five slow ones
        assert_eq!(fast_by_frequency(&cpus(&[5_100, 5_100, 5_050, 3_300, 3_300, 3_300, 3_300, 3_300])), Some(vec![0, 1, 2]));
        // two favoured cores a little above the other fast ones: all fast ones count
        assert_eq!(fast_by_frequency(&cpus(&[5_500, 5_500, 5_800, 5_800, 4_300, 4_300])), Some(vec![0, 1, 2, 3]));
        // small steps only, equal cores, an unknown one, none, too few fast ones
        assert_eq!(fast_by_frequency(&cpus(&[5_000, 5_100, 5_200, 5_300])), None);
        assert_eq!(fast_by_frequency(&cpus(&[4_000; 8])), None);
        assert_eq!(fast_by_frequency(&cpus(&[5_000, 5_000, 5_000, 0])), None);
        assert_eq!(fast_by_frequency(&[]), None);
        assert_eq!(fast_by_frequency(&cpus(&[5_000, 5_000, 3_000, 3_000])), None);
    }

    #[test]
    fn largest_gap_wins() {
        // 5000 / 4400 is a 14 % step, 4400 / 2500 a 76 % one: the split is at the larger
        assert_eq!(fast_by_frequency(&cpus(&[2_500, 4_400, 4_400, 5_000, 2_500])), Some(vec![1, 2, 3]));
    }

    #[test]
    fn by_class() {
        assert_eq!(fast_by_class(&[(256, 1), (257, 1), (258, 1), (259, 0)]), Some(vec![256, 257, 258]));
        assert_eq!(fast_by_class(&[(256, 0), (257, 0), (258, 0)]), None);
        assert_eq!(fast_by_class(&[]), None);
    }

    #[test]
    fn cpu_lists() {
        assert_eq!(parse_cpu_list("0-3,8,10-11\n"), Some(vec![0, 1, 2, 3, 8, 10, 11]));
        for bad in ["", "x", "3-1", "0-99999", "1,,2"] { assert_eq!(parse_cpu_list(bad), None, "{bad:?}"); }
    }

    #[test]
    fn windows_records() {
        let rec = |ty: u32, id: u32, class: u8| { let mut r = vec![0u8; 32]; r[0] = 32; r[4..8].copy_from_slice(&ty.to_le_bytes()); r[8..12].copy_from_slice(&id.to_le_bytes()); r[18] = class; r };
        let mut b = rec(0, 256, 1);
        b.extend(rec(7, 999, 9));   // another record type: skipped
        b.extend(rec(0, 257, 0));
        assert_eq!(parse_cpu_sets(&b), vec![(256, 1), (257, 0)]);
        b.truncate(b.len() - 1);    // cut short: the partial record is dropped
        assert_eq!(parse_cpu_sets(&b), vec![(256, 1)]);
        assert_eq!(parse_cpu_sets(&[0; 64]), vec![]);
    }

    #[test]
    fn sysfs() {
        let d = std::env::temp_dir().join(format!("retro-cores-{}", std::process::id()));
        for c in 0..6 { let p = d.join(format!("system/cpu/cpu{c}/cpufreq")); std::fs::create_dir_all(&p).unwrap(); std::fs::write(p.join("cpuinfo_max_freq"), if c < 3 { "5000000\n" } else { "3000000\n" }).unwrap(); }
        let all: Vec<usize> = (0..6).collect();
        let by_freq = fast_from_sysfs(&d, &all);
        let limited = fast_from_sysfs(&d, &[1, 2, 3, 4]);          // only two fast CPUs allowed: left alone
        std::fs::create_dir_all(d.join("cpu_core")).unwrap();
        std::fs::write(d.join("cpu_core/cpus"), "2-5\n").unwrap();
        let by_list = fast_from_sysfs(&d, &all);                   // the kernel's own list goes first
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!((by_freq, limited, by_list), (Some(vec![0, 1, 2]), None, Some(vec![2, 3, 4, 5])));
        assert_eq!(fast_from_sysfs(&d, &all), None);
    }

    /// The real system call with a made-up list of fast CPUs: afterwards the thread may run on exactly those.
    #[cfg(target_os = "linux")]
    #[test]
    fn pins_the_thread() {
        let allowed = || { let s = std::fs::read_to_string("/proc/thread-self/status").unwrap(); parse_cpu_list(s.lines().find_map(|l| l.strip_prefix("Cpus_allowed_list:")).unwrap()).unwrap() };
        let before = allowed();
        assert!(before.len() > MIN_FAST, "needs more than {MIN_FAST} CPUs");
        let want = before[before.len() - MIN_FAST..].to_vec();
        let d = std::env::temp_dir().join(format!("retro-cores-pin-{}", std::process::id()));
        std::fs::create_dir_all(d.join("cpu_core")).unwrap();
        std::fs::write(d.join("cpu_core/cpus"), want.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(",")).unwrap();
        let dir = d.clone();
        let (o, after) = std::thread::spawn(move || (pin_linux(&dir), allowed())).join().unwrap();
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(o, Outcome::Pinned { fast: want.clone(), total: before.len() });
        assert_eq!(after, want);
        assert_eq!(allowed(), before);   // only that thread
    }

    #[test]
    fn this_machine() { println!("this machine: {}", pin_current_thread()); }
}
