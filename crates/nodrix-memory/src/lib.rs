//! Nodrix memory system.
//!
//! * [`CountingAllocator`]: wraps the system allocator and tracks live heap,
//!   peak heap and allocation counts. The standard allocator is kept on
//!   purpose: alternatives should be adopted only after profiling.
//! * [`process_memory`]: OS-reported resident/virtual memory. This includes
//!   driver and OS allocations that heap counters cannot see.
//! * [`MemoryProfile`]: Economy / Balanced / Performance budgets.
//! * [`ScratchPool`]: reusable temporary buffers for hot paths.
//! * [`Telemetry`]: latency + heap delta of recent operations.

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ENABLED: AtomicUsize = AtomicUsize::new(0);

/// Install with `#[global_allocator] static A: CountingAllocator = CountingAllocator;`
pub struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            track_add(layout.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            track_add(layout.size());
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        CURRENT.fetch_sub(layout.size(), Ordering::Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            CURRENT.fetch_sub(layout.size(), Ordering::Relaxed);
            track_add(new_size);
        }
        p
    }
}

#[inline]
fn track_add(size: usize) {
    ENABLED.store(1, Ordering::Relaxed);
    let now = CURRENT.fetch_add(size, Ordering::Relaxed) + size;
    ALLOCS.fetch_add(1, Ordering::Relaxed);
    PEAK.fetch_max(now, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HeapStats {
    /// False when `CountingAllocator` is not installed as global allocator.
    pub tracking: bool,
    pub current_bytes: usize,
    pub peak_bytes: usize,
    pub allocation_count: u64,
}

pub fn heap_stats() -> HeapStats {
    HeapStats {
        tracking: ENABLED.load(Ordering::Relaxed) != 0,
        current_bytes: CURRENT.load(Ordering::Relaxed),
        peak_bytes: PEAK.load(Ordering::Relaxed),
        allocation_count: ALLOCS.load(Ordering::Relaxed),
    }
}

/// Reset the peak to the current value (e.g. before measuring one operation).
pub fn reset_peak() {
    PEAK.store(CURRENT.load(Ordering::Relaxed), Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessMemory {
    /// Resident set / working set size.
    pub resident_bytes: usize,
    pub virtual_bytes: usize,
}

pub fn process_memory() -> Option<ProcessMemory> {
    memory_stats::memory_stats().map(|m| ProcessMemory {
        resident_bytes: m.physical_mem,
        virtual_bytes: m.virtual_mem,
    })
}

/// Operating profile. Budgets are targets to validate, not guarantees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MemoryProfile {
    Economy,
    #[default]
    Balanced,
    Performance,
}

#[derive(Clone, Copy, Debug)]
pub struct MemoryBudget {
    pub undo_bytes: usize,
    pub undo_steps: usize,
    /// Scratch buffers larger than this are released after an operation.
    pub scratch_retain_bytes: usize,
    /// Keep smooth vertex normals cached between edits.
    pub cache_normals: bool,
}

impl MemoryProfile {
    pub const ALL: [MemoryProfile; 3] = [Self::Economy, Self::Balanced, Self::Performance];

    pub fn name(self) -> &'static str {
        match self {
            Self::Economy => "Economy",
            Self::Balanced => "Balanced",
            Self::Performance => "Performance",
        }
    }

    pub fn budget(self) -> MemoryBudget {
        const MB: usize = 1024 * 1024;
        match self {
            Self::Economy => MemoryBudget {
                undo_bytes: 32 * MB,
                undo_steps: 64,
                scratch_retain_bytes: 4 * MB,
                cache_normals: false,
            },
            Self::Balanced => MemoryBudget {
                undo_bytes: 90 * MB,
                undo_steps: 256,
                scratch_retain_bytes: 32 * MB,
                cache_normals: true,
            },
            Self::Performance => MemoryBudget {
                undo_bytes: 512 * MB,
                undo_steps: 1024,
                scratch_retain_bytes: 256 * MB,
                cache_normals: true,
            },
        }
    }
}

/// A pool of reusable vectors. `take` returns an empty vector that keeps its
/// previous capacity; `give` returns it. `trim` releases buffers above the
/// retention limit so one huge operation does not pin memory forever.
pub struct ScratchPool<T> {
    free: Vec<Vec<T>>,
}

impl<T> Default for ScratchPool<T> {
    fn default() -> Self {
        Self { free: Vec::new() }
    }
}

impl<T> ScratchPool<T> {
    pub fn take(&mut self) -> Vec<T> {
        self.free.pop().unwrap_or_default()
    }
    pub fn give(&mut self, mut v: Vec<T>) {
        v.clear();
        self.free.push(v);
    }
    pub fn trim(&mut self, retain_bytes: usize) {
        let mut kept = 0usize;
        self.free.retain_mut(|v| {
            let b = v.capacity() * std::mem::size_of::<T>();
            if kept + b <= retain_bytes {
                kept += b;
                true
            } else {
                false
            }
        });
    }
    pub fn heap_bytes(&self) -> usize {
        self.free.iter().map(|v| v.capacity() * std::mem::size_of::<T>()).sum()
    }
}

#[derive(Clone, Debug)]
pub struct OpRecord {
    pub name: String,
    pub duration: Duration,
    /// Live-heap change caused by the operation (signed).
    pub heap_delta: i64,
    /// Peak live heap reached during the operation, above its starting point.
    pub peak_extra: usize,
}

/// Ring buffer of recent operation measurements.
pub struct Telemetry {
    records: VecDeque<OpRecord>,
    capacity: usize,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self { records: VecDeque::new(), capacity: 32 }
    }
}

impl Telemetry {
    pub fn measure<R>(&mut self, name: &str, f: impl FnOnce() -> R) -> R {
        let before = heap_stats().current_bytes;
        reset_peak();
        let t = Instant::now();
        let r = f();
        let duration = t.elapsed();
        let after = heap_stats();
        self.push(OpRecord {
            name: name.to_string(),
            duration,
            heap_delta: after.current_bytes as i64 - before as i64,
            peak_extra: after.peak_bytes.saturating_sub(before),
        });
        r
    }

    pub fn push(&mut self, r: OpRecord) {
        if self.records.len() == self.capacity {
            self.records.pop_front();
        }
        self.records.push_back(r);
    }

    pub fn records(&self) -> impl DoubleEndedIterator<Item = &OpRecord> {
        self.records.iter()
    }
}

/// Human-readable byte size.
pub fn fmt_bytes(b: usize) -> String {
    const K: f64 = 1024.0;
    let f = b as f64;
    if f < K {
        format!("{b} B")
    } else if f < K * K {
        format!("{:.1} KB", f / K)
    } else if f < K * K * K {
        format!("{:.1} MB", f / (K * K))
    } else {
        format!("{:.2} GB", f / (K * K * K))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_reuses_capacity() {
        let mut p: ScratchPool<u32> = ScratchPool::default();
        let mut v = p.take();
        v.extend(0..1000);
        let cap = v.capacity();
        p.give(v);
        let v2 = p.take();
        assert!(v2.is_empty() && v2.capacity() == cap);
        p.give(v2);
        p.trim(0);
        assert_eq!(p.heap_bytes(), 0);
    }

    #[test]
    fn fmt() {
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(2048), "2.0 KB");
    }
}
