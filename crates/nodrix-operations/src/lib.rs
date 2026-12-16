//! Polygon modelling operations built on the Nodrix geometry kernel.
//!
//! Every topology operation returns an [`EditResult`] holding the
//! invertible [`MeshPatch`] it applied. Interactive operations (extrude,
//! inset) also return a [`VertexDriver`]: the new vertices' positions as
//! `base + dir * t`, so dragging the mouse only rewrites positions instead
//! of re-running the topology change every frame.

pub mod delete;
pub mod extrude;
pub mod bevel;
pub mod inset;
pub mod loopcut;
pub mod loops;
pub mod merge;
pub mod mirror;
pub mod modifiers;
pub mod pick;
pub mod selection;
pub mod subdivide;
pub mod transform;

pub use selection::{SelectMode, Selection};
pub use transform::PositionDelta;

use nodrix_core::math::Vec3;
use nodrix_geometry::{GeometryError, Mesh, MeshPatch};

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum OpError {
    #[error(transparent)]
    Geometry(#[from] GeometryError),
    #[error("nothing selected")]
    NothingSelected,
    #[error("{0}")]
    Invalid(String),
}

/// Positions of a set of vertices as a function of one parameter.
#[derive(Clone, Debug, Default)]
pub struct VertexDriver {
    pub verts: Vec<u32>,
    pub base: Vec<Vec3>,
    pub dir: Vec<Vec3>,
    /// Valid parameter range, when the operation has one (bevel width,
    /// loop slide). Callers clamp to it.
    pub range: Option<(f32, f32)>,
}

impl VertexDriver {
    pub fn push(&mut self, v: u32, base: Vec3, dir: Vec3) {
        self.verts.push(v);
        self.base.push(base);
        self.dir.push(dir);
    }

    pub fn clamp(&self, t: f32) -> f32 {
        match self.range {
            Some((lo, hi)) => t.clamp(lo, hi),
            None => t,
        }
    }

    pub fn apply(&self, mesh: &mut Mesh, t: f32) {
        let (mut lo, mut hi) = (u32::MAX, 0);
        for i in 0..self.verts.len() {
            let v = self.verts[i];
            mesh.geometry.positions[v as usize] = self.base[i] + self.dir[i] * t;
            lo = lo.min(v);
            hi = hi.max(v);
        }
        if lo <= hi {
            mesh.mark_positions_dirty(lo, hi);
        }
    }

    /// Record the driven positions at `t` in the patch so undo/redo of the
    /// operation reproduces the final shape in one step.
    pub fn fold_into(&self, patch: &mut MeshPatch, t: f32) {
        for i in 0..self.verts.len() {
            patch.set_final_position(self.verts[i], self.base[i], self.base[i] + self.dir[i] * t);
        }
    }
}

/// Outcome of a topology operation.
#[derive(Clone, Debug, Default)]
pub struct EditResult {
    pub patch: MeshPatch,
    /// Faces to select afterwards (indices valid after the patch).
    pub select_faces: Vec<u32>,
    /// Vertices to select afterwards.
    pub select_verts: Vec<u32>,
    pub driver: Option<VertexDriver>,
    /// Primary direction for interactive adjustment (local space).
    pub axis: Vec3,
    /// Centre of the affected region (local space).
    pub pivot: Vec3,
    pub message: String,
}

/// Vertices whose every surviving face was removed become loose; tombstone
/// those among `candidates` so deletes do not leave stray points.
pub(crate) fn unused_after(mesh: &Mesh, removed: &nodrix_core::BitSet, candidates: &[u32]) -> Vec<u32> {
    let mut used = nodrix_core::BitSet::new(mesh.vertex_count());
    for f in 0..mesh.face_count() as u32 {
        if !removed.get(f as usize) {
            for v in mesh.topology.face_vertices(f) {
                used.insert(v as usize);
            }
        }
    }
    candidates.iter().copied().filter(|&v| !used.get(v as usize)).collect()
}
