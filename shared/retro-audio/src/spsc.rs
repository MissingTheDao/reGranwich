//! Bounded lock-free single-producer/single-consumer queue (fixed capacity, allocated once).
//!
//! Used for the command queue (control thread -> mixer) and the event queue (mixer -> control
//! thread). Neither `push` nor `pop` allocates, locks or blocks, so both ends are safe to use on
//! the real-time audio thread. Written for this crate.

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Inner<T> {
    slots: Box<[UnsafeCell<MaybeUninit<T>>]>,
    mask: usize,
    /// Next slot the consumer reads (monotonic counter, wraps via mask).
    head: AtomicUsize,
    /// Next slot the producer writes.
    tail: AtomicUsize,
}

// The producer only touches slots in [head, tail+cap) it owns, the consumer only [head, tail).
unsafe impl<T: Send> Send for Inner<T> {}
unsafe impl<T: Send> Sync for Inner<T> {}

impl<T> Drop for Inner<T> {
    fn drop(&mut self) {
        let head = *self.head.get_mut();
        let tail = *self.tail.get_mut();
        for i in head..tail {
            unsafe { (*self.slots[i & self.mask].get()).assume_init_drop() };
        }
    }
}

/// Sending half.
pub struct Producer<T> {
    inner: Arc<Inner<T>>,
}
/// Receiving half.
pub struct Consumer<T> {
    inner: Arc<Inner<T>>,
}

/// Creates a queue holding at least `capacity` items (rounded up to a power of two).
pub fn channel<T: Send>(capacity: usize) -> (Producer<T>, Consumer<T>) {
    let cap = capacity.max(2).next_power_of_two();
    let slots = (0..cap).map(|_| UnsafeCell::new(MaybeUninit::uninit())).collect::<Vec<_>>();
    let inner = Arc::new(Inner {
        slots: slots.into_boxed_slice(),
        mask: cap - 1,
        head: AtomicUsize::new(0),
        tail: AtomicUsize::new(0),
    });
    (Producer { inner: inner.clone() }, Consumer { inner })
}

impl<T> Producer<T> {
    /// Pushes `value`; gives it back if the queue is full.
    pub fn push(&mut self, value: T) -> Result<(), T> {
        let inner = &*self.inner;
        let tail = inner.tail.load(Ordering::Relaxed);
        let head = inner.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) > inner.mask {
            return Err(value);
        }
        unsafe { (*inner.slots[tail & inner.mask].get()).write(value) };
        inner.tail.store(tail.wrapping_add(1), Ordering::Release);
        Ok(())
    }
    /// Free slots right now.
    pub fn free(&self) -> usize {
        let inner = &*self.inner;
        inner.mask + 1 - inner.tail.load(Ordering::Relaxed).wrapping_sub(inner.head.load(Ordering::Acquire))
    }
}

impl<T> Consumer<T> {
    pub fn pop(&mut self) -> Option<T> {
        let inner = &*self.inner;
        let head = inner.head.load(Ordering::Relaxed);
        let tail = inner.tail.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let v = unsafe { (*inner.slots[head & inner.mask].get()).assume_init_read() };
        inner.head.store(head.wrapping_add(1), Ordering::Release);
        Some(v)
    }
    pub fn len(&self) -> usize {
        let inner = &*self.inner;
        inner.tail.load(Ordering::Acquire).wrapping_sub(inner.head.load(Ordering::Relaxed))
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_and_capacity() {
        let (mut p, mut c) = channel::<u32>(3); // rounds to 4
        for i in 0..4 {
            p.push(i).unwrap();
        }
        assert_eq!(p.push(9), Err(9));
        assert_eq!(c.pop(), Some(0));
        p.push(4).unwrap();
        let got: Vec<_> = std::iter::from_fn(|| c.pop()).collect();
        assert_eq!(got, vec![1, 2, 3, 4]);
    }

    #[test]
    fn threaded_order_and_drop() {
        let (mut p, mut c) = channel::<Arc<u64>>(64);
        let t = std::thread::spawn(move || {
            let mut n = 0u64;
            while n < 100_000 {
                match p.push(Arc::new(n)) {
                    Ok(()) => n += 1,
                    Err(_) => std::thread::yield_now(),
                }
            }
        });
        let mut expect = 0u64;
        while expect < 100_000 {
            if let Some(v) = c.pop() {
                assert_eq!(*v, expect);
                expect += 1;
            }
        }
        t.join().unwrap();
        // items left in the queue are dropped with it
        let (mut p, c) = channel::<Arc<u8>>(4);
        let a = Arc::new(1u8);
        p.push(a.clone()).unwrap();
        drop((p, c));
        assert_eq!(Arc::strong_count(&a), 1);
    }
}
