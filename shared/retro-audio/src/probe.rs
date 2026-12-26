use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

/// Preallocated in `new`; afterwards atomics only (Relaxed stores; read after the run stops).
/// No allocation, lock or syscall on the audio thread.
pub struct ProbeLog {
    base: Instant,
    events: Box<[AtomicU64]>,
    next_event: AtomicUsize,
    cb_t_in: Box<[AtomicU64]>,
    cb_t_out: Box<[AtomicU64]>,
    cb_queued: Box<[AtomicU32]>,
    cb_frames: Box<[AtomicU32]>,
    cb_onset: Box<[AtomicI32]>,
    cb_total: Box<[AtomicU64]>,
    next_cb: AtomicUsize,
}

impl ProbeLog {
    /// Records the base Instant; `max_probes` event slots, a ring of `callback_ring` records
    /// (each >= 1).
    pub fn new(max_probes: usize, callback_ring: usize) -> Arc<ProbeLog> {
        assert!(max_probes > 0, "max_probes must be > 0");
        assert!(callback_ring > 0, "callback_ring must be > 0");

        let events: Box<[AtomicU64]> = (0..max_probes)
            .map(|_| AtomicU64::new(0))
            .collect();
        
        let cb_t_in: Box<[AtomicU64]> = (0..callback_ring)
            .map(|_| AtomicU64::new(0))
            .collect();
        let cb_t_out: Box<[AtomicU64]> = (0..callback_ring)
            .map(|_| AtomicU64::new(0))
            .collect();
        let cb_queued: Box<[AtomicU32]> = (0..callback_ring)
            .map(|_| AtomicU32::new(0))
            .collect();
        let cb_frames: Box<[AtomicU32]> = (0..callback_ring)
            .map(|_| AtomicU32::new(0))
            .collect();
        let cb_onset: Box<[AtomicI32]> = (0..callback_ring)
            .map(|_| AtomicI32::new(0))
            .collect();
        let cb_total: Box<[AtomicU64]> = (0..callback_ring)
            .map(|_| AtomicU64::new(0))
            .collect();

        Arc::new(ProbeLog {
            base: Instant::now(),
            events,
            next_event: AtomicUsize::new(0),
            cb_t_in,
            cb_t_out,
            cb_queued,
            cb_frames,
            cb_onset,
            cb_total,
            next_cb: AtomicUsize::new(0),
        })
    }

    /// Nanoseconds since the base (both threads use it).
    pub fn now_ns(&self) -> u64 {
        self.base.elapsed().as_nanos() as u64
    }

    /// Control side: stores now_ns() in the next event slot; None when full. Returns the index.
    pub fn mark_event(&self) -> Option<usize> {
        let idx = self.next_event.fetch_add(1, Relaxed);
        if idx >= self.events.len() {
            // Rollback the increment if we are full
            self.next_event.fetch_sub(1, Relaxed);
            None
        } else {
            self.events[idx].store(self.now_ns(), Relaxed);
            Some(idx)
        }
    }

    /// Audio side: one record into the ring (atomic write index fetch_add; slot = index % len;
    /// wraps).
    pub fn callback(&self, t_in: u64, t_out: u64, queued_before: u32, frames: u32, onset: i32, total: u64) {
        let idx = self.next_cb.fetch_add(1, Relaxed);
        let slot = idx % self.cb_t_in.len();
        
        self.cb_t_in[slot].store(t_in, Relaxed);
        self.cb_t_out[slot].store(t_out, Relaxed);
        self.cb_queued[slot].store(queued_before, Relaxed);
        self.cb_frames[slot].store(frames, Relaxed);
        self.cb_onset[slot].store(onset, Relaxed);
        self.cb_total[slot].store(total, Relaxed);
    }

    /// Index of the first frame of interleaved `buf` whose FIRST channel has |x| > threshold,
    /// else -1; stops at the first hit.
    pub fn onset(buf: &[f32], channels: usize, threshold: f32) -> i32 {
        let buf_len = buf.len();
        
        // We iterate through frames. Each frame has 'channels' samples.
        // Frame i starts at index i * channels.
        // We check the first channel (index 0 within the frame).
        
        let num_frames = buf_len / channels;
        
        for i in 0..num_frames {
            let idx = i * channels;
            let val = buf[idx];
            if val.abs() > threshold {
                return i as i32;
            }
        }
        
        -1
    }

    /// Off the audio thread. Exact format:
    /// line 1: `probelog,1`
    /// then one line per recorded event in index order: `event,<i>,<t_ns>`
    /// then one line per callback record in WRITE order (if the ring wrapped: only the newest
    /// `callback_ring` records, oldest first): `cb,<t_in>,<t_out>,<queued_before>,<frames>,<onset>,<total>`
    /// Lines end with `\n`.
    pub fn write_csv(&self, path: &Path) -> io::Result<()> {
        use std::fs::File;
        use std::io::Write;

        let file = File::create(path)?;
        let mut writer = io::BufWriter::new(file);
        
        // Header
        writeln!(writer, "probelog,1")?;
        
        // Events
        let next_event_idx = self.next_event.load(Relaxed);
        let num_events = std::cmp::min(next_event_idx, self.events.len());
        for i in 0..num_events {
            let t = self.events[i].load(Relaxed);
            writeln!(writer, "event,{},{}", i, t)?;
        }
        
        // Callbacks
        let next_cb_idx = self.next_cb.load(Relaxed);
        let ring_len = self.cb_t_in.len();
        
        if next_cb_idx == 0 {
            // No callbacks recorded
        } else if next_cb_idx <= ring_len {
            // No wrap occurred, write all from 0 to next_cb_idx - 1
            for i in 0..next_cb_idx {
                let slot = i;
                let t_in = self.cb_t_in[slot].load(Relaxed);
                let t_out = self.cb_t_out[slot].load(Relaxed);
                let queued = self.cb_queued[slot].load(Relaxed);
                let frames = self.cb_frames[slot].load(Relaxed);
                let onset = self.cb_onset[slot].load(Relaxed);
                let total = self.cb_total[slot].load(Relaxed);
                writeln!(writer, "cb,{},{},{},{},{},{}", t_in, t_out, queued, frames, onset, total)?;
            }
        } else {
            // Ring wrapped. We want the newest callback_ring records in WRITE order (oldest first).
            // The total number of writes is next_cb_idx.
            // The last written index is (next_cb_idx - 1) % ring_len.
            // The oldest record in the current ring buffer is the one written at index (next_cb_idx - ring_len) % ring_len.
            // However, since we just need the last 'ring_len' writes, and they are stored in a ring,
            // we can determine the starting slot.
            
            // If we have written N times and ring is R, the valid slots are the last R indices.
            // The slot corresponding to write index W is W % R.
            // The oldest valid write index is N - R.
            // Its slot is (N - R) % R.
            // We want to iterate from that slot, wrapping around, for R times.
            
            let start_write_idx = next_cb_idx - ring_len; // wrapped: next_cb_idx > ring_len
            let start_slot = start_write_idx % ring_len;
            
            for i in 0..ring_len {
                let slot = (start_slot + i) % ring_len;
                let t_in = self.cb_t_in[slot].load(Relaxed);
                let t_out = self.cb_t_out[slot].load(Relaxed);
                let queued = self.cb_queued[slot].load(Relaxed);
                let frames = self.cb_frames[slot].load(Relaxed);
                let onset = self.cb_onset[slot].load(Relaxed);
                let total = self.cb_total[slot].load(Relaxed);
                writeln!(writer, "cb,{},{},{},{},{},{}", t_in, t_out, queued, frames, onset, total)?;
            }
        }
        
        writer.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::fs;

    #[test]
    fn test_mark_event_fills_and_returns_none() {
        let log = ProbeLog::new(5, 10);
        
        for i in 0..5 {
            let idx = log.mark_event().expect("Should return Some");
            assert_eq!(idx, i);
        }
        
        assert!(log.mark_event().is_none(), "Should return None when full");
        
        // Verify times are non-decreasing
        for i in 1..5 {
            let t_prev = log.events[i-1].load(Relaxed);
            let t_curr = log.events[i].load(Relaxed);
            assert!(t_curr >= t_prev, "Times should be non-decreasing");
        }
    }

    #[test]
    fn test_concurrent_callback_writes() {
        let ring_size = 100_000;
        let log = ProbeLog::new(10, ring_size);
        
        let num_threads = 2;
        let writes_per_thread = 10_000;
        let mut handles = vec![];
        
        for t in 0..num_threads {
            let log_clone = Arc::clone(&log);
            let handle = thread::spawn(move || {
                for i in 0..writes_per_thread {
                    let total = t as u64 * writes_per_thread as u64 + i as u64;
                    let t_in = log_clone.now_ns();
                    let t_out = log_clone.now_ns();
                    log_clone.callback(t_in, t_out, 0, 1024, 0, total);
                }
            });
            handles.push(handle);
        }
        
        for handle in handles {
            handle.join().unwrap();
        }
        
        // Every record should be present exactly once.
        // We check by verifying that all 'total' values from 0 to 19999 are present.
        let expected_totals: std::collections::HashSet<u64> = (0..20_000).collect();
        let mut found_totals = std::collections::HashSet::new();
        
        // 20 000 writes into a ring of `ring_size` (larger): exactly the slots 0..20 000 are written
        let next_cb = log.next_cb.load(Relaxed);
        assert_eq!(next_cb, 20_000);
        assert!(next_cb <= ring_size);
        for slot in 0..next_cb {
            found_totals.insert(log.cb_total[slot].load(Relaxed));
        }
        assert_eq!(found_totals.len(), 20_000, "every record present exactly once (distinct totals)");
        assert_eq!(found_totals, expected_totals);
    }

    #[test]
    fn test_ring_wrap_csv_order() {
        let ring_size = 4;
        let log = ProbeLog::new(10, ring_size);
        
        // Write 10 records with total 0..9
        for i in 0..10 {
            let t_in = log.now_ns();
            let t_out = log.now_ns();
            log.callback(t_in, t_out, 0, 1024, 0, i);
        }
        
        let dir = std::env::temp_dir();
        let path = dir.join(format!("probe_wrap_test_{}.csv", std::process::id()));
        log.write_csv(&path).unwrap();
        
        let content = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        
        // Header
        assert_eq!(lines[0], "probelog,1");
        
        // no events, no separator: the callback lines follow the header directly
        let cb_lines = &lines[1..];
        assert_eq!(cb_lines.len(), 4);
        
        let mut found_totals = Vec::new();
        for line in cb_lines {
            let parts: Vec<&str> = line.split(',').collect();
            // parts: ["cb", "t_in", "t_out", "queued_before", "frames", "onset", "total"]
            let total: u64 = parts[6].parse().unwrap();
            found_totals.push(total);
        }
        
        assert_eq!(found_totals, vec![6, 7, 8, 9]);
    }

    #[test]
    fn test_csv_counts_and_parsing() {
        let log = ProbeLog::new(3, 2);
        
        log.mark_event().unwrap();
        log.mark_event().unwrap();
        
        let t_in = log.now_ns();
        let t_out = log.now_ns();
        log.callback(t_in, t_out, 100, 512, 5, 10);
        
        let t_in = log.now_ns();
        let t_out = log.now_ns();
        log.callback(t_in, t_out, 200, 256, -1, 20);
        
        let dir = std::env::temp_dir();
        let path = dir.join(format!("probe_counts_test_{}.csv", std::process::id()));
        log.write_csv(&path).unwrap();
        
        let content = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        
        // Header
        assert_eq!(lines[0], "probelog,1");
        
        // 2 event lines: index and a nanosecond time
        for (i, line) in lines[1..3].iter().enumerate() {
            let f: Vec<&str> = line.split(',').collect();
            assert_eq!((f.len(), f[0], f[1]), (3, "event", i.to_string().as_str()));
            f[2].parse::<u64>().unwrap();
        }
        assert_eq!(lines.len(), 5, "header + 2 events + 2 callbacks");
        
        // 2 cb lines
        assert_eq!(lines[3].starts_with("cb,"), true);
        assert_eq!(lines[4].starts_with("cb,"), true);
        
        // Verify parsing
        let cb_parts: Vec<&str> = lines[3].split(',').collect();
        assert_eq!(cb_parts[0], "cb");
        assert_eq!(cb_parts[3], "100");
        assert_eq!(cb_parts[4], "512");
        assert_eq!(cb_parts[5], "5");
        assert_eq!(cb_parts[6], "10");
    }

    #[test]
    fn test_onstereo_first_loud_left_at_3() {
        // Stereo buffer, 4 frames
        // Frame 0: quiet
        // Frame 1: quiet
        // Frame 2: quiet
        // Frame 3: loud left, quiet right
        let buf = vec![
            0.1, 0.1, // Frame 0
            0.1, 0.1, // Frame 1
            0.1, 0.1, // Frame 2
            0.9, 0.1, // Frame 3
        ];
        
        assert_eq!(ProbeLog::onset(&buf, 2, 0.5), 3);
    }

    #[test]
    fn test_onset_loud_right_ignored() {
        // Stereo buffer, 2 frames
        // Frame 0: quiet left, loud right
        // Frame 1: quiet
        let buf = vec![
            0.1, 0.9, // Frame 0
            0.1, 0.1, // Frame 1
        ];
        
        assert_eq!(ProbeLog::onset(&buf, 2, 0.5), -1);
    }

    #[test]
    fn test_onset_all_quiet() {
        let buf = vec![0.1, 0.1];
        assert_eq!(ProbeLog::onset(&buf, 2, 0.5), -1);
    }

    #[test]
    fn test_onset_mono() {
        let buf = vec![0.1, 0.1, 0.9, 0.1];
        assert_eq!(ProbeLog::onset(&buf, 1, 0.5), 2);
    }
}
