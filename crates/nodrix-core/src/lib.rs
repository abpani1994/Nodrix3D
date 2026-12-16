//! Nodrix core: the small set of primitives every other crate shares.
//!
//! * [`math`] re-exports `glam` so all crates agree on vector types.
//! * [`BitSet`] is the dense selection/flag container (1 bit per element).
//! * [`undo`] is a byte-budgeted, step-limited undo history.

pub mod bitset;
pub mod undo;

pub use bitset::BitSet;

/// Math types. `Vec3` is 12 bytes (no SIMD padding), which matters for
/// per-vertex storage; use `Vec3A` only for transient SIMD work.
pub mod math {
    pub use glam::*;
}

/// Reserved index meaning "no element" (boundary face, unset anchor, ...).
pub const INVALID: u32 = u32::MAX;

/// Anything that can report how much heap it owns. Implementations must
/// report *capacity*, not length: over-allocation is real memory.
pub trait HeapSize {
    fn heap_bytes(&self) -> usize;
}

impl<T> HeapSize for Vec<T> {
    fn heap_bytes(&self) -> usize {
        self.capacity() * std::mem::size_of::<T>()
    }
}

impl<T: HeapSize> HeapSize for Option<T> {
    fn heap_bytes(&self) -> usize {
        self.as_ref().map_or(0, HeapSize::heap_bytes)
    }
}
