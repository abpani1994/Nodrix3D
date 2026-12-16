//! Nodrix geometry kernel.
//!
//! A [`Mesh`] is three parts with separate lifetimes:
//! * [`MeshGeometry`]: positions + per-vertex flags (vertex domain),
//! * [`MeshTopology`]: the compact half-edge structure,
//! * [`MeshAttributes`]: optional, lazily allocated attribute layers.
//!
//! All topology changes go through a transaction ([`Mesh::begin_edit`]) that
//! produces an invertible [`MeshPatch`]. A failed transaction leaves the mesh
//! untouched; the same patch drives undo and redo.
//!
//! This crate has no dependency on the renderer, UI or windowing.

mod edit;
pub mod primitives;
pub mod triangulate;

pub use edit::{MeshEdit, MeshPatch};
pub use nodrix_topology::{Face, HalfEdge, MeshTopology, TopologyError, TopologyReport};

use nodrix_core::math::Vec3;
use nodrix_core::INVALID;

/// Vertex flag: tombstoned. Deleted vertices keep their slot so indices stay
/// stable for undo; [`Mesh::compacted`] removes them for export and saving.
pub const VERTEX_DELETED: u8 = 1;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum GeometryError {
    #[error(transparent)]
    Topology(#[from] TopologyError),
    #[error("face {face} references deleted vertex {vertex}")]
    DeletedVertex { face: u32, vertex: u32 },
    #[error("vertex {0} has a non-finite position")]
    NonFinite(u32),
    #[error("patch does not match mesh state: {0}")]
    PatchMismatch(String),
    #[error("{0} positions given for a topology with {1} vertices")]
    SizeMismatch(usize, usize),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshGeometry {
    pub positions: Vec<Vec3>,
    pub flags: Vec<u8>,
}

/// Which element an attribute value belongs to. UVs and split normals live
/// on corners so a single vertex can carry several values across a seam.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeDomain {
    Vertex,
    Edge,
    Face,
    Corner,
}

/// Optional attribute layers. Nothing here is allocated until a feature
/// actually uses it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshAttributes {
    /// Vertex domain. Smooth-shading cache, regenerable, dropped on edits.
    pub normals: Option<Vec<Vec3>>,
    /// Face domain. `None` means every face uses material slot 0.
    pub face_material: Option<Vec<u16>>,
    /// Vertex domain, sRGB RGBA. Set by imports (scans, generated models);
    /// vertices added by edits take the average of their neighbours.
    pub colors: Option<Vec<[u8; 4]>>,
}

impl MeshAttributes {
    pub fn heap_bytes(&self) -> usize {
        self.normals.as_ref().map_or(0, |v| v.capacity() * 12)
            + self.face_material.as_ref().map_or(0, |v| v.capacity() * 2)
            + self.colors.as_ref().map_or(0, |v| v.capacity() * 4)
    }
}

/// What changed since the renderer last looked. Mirrors the "dirty flags"
/// idea: a camera move touches nothing here, a vertex drag dirties only a
/// position range, a topology edit forces a buffer rebuild.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshDirty {
    pub positions: Option<(u32, u32)>,
    pub topology: bool,
}

impl MeshDirty {
    pub fn is_clean(&self) -> bool {
        self.positions.is_none() && !self.topology
    }
}

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub geometry: MeshGeometry,
    pub topology: MeshTopology,
    pub attributes: MeshAttributes,
    /// Increments on every change.
    pub revision: u64,
    /// Increments only when connectivity changes.
    pub topology_revision: u64,
    dirty: MeshDirty,
}

/// Memory use of one mesh, by component (capacity based).
#[derive(Clone, Copy, Debug, Default)]
pub struct MeshMemory {
    pub positions: usize,
    pub vertex_flags: usize,
    pub halfedges: usize,
    pub faces: usize,
    pub vertex_anchors: usize,
    pub attributes: usize,
}

impl MeshMemory {
    pub fn total(&self) -> usize {
        self.positions + self.vertex_flags + self.halfedges + self.faces + self.vertex_anchors + self.attributes
    }
}

#[derive(Clone, Debug)]
pub struct MeshReport {
    pub topology: TopologyReport,
    pub deleted_vertices: usize,
}

impl Mesh {
    pub fn from_polygons(positions: Vec<Vec3>, face_sizes: &[u32], corners: &[u32]) -> Result<Self, GeometryError> {
        let topology = MeshTopology::build(positions.len(), face_sizes, corners)?;
        let n = positions.len();
        Ok(Self {
            geometry: MeshGeometry { positions, flags: vec![0; n] },
            topology,
            attributes: MeshAttributes::default(),
            revision: 1,
            topology_revision: 1,
            dirty: MeshDirty { positions: None, topology: true },
        })
    }

    pub fn from_faces<F: AsRef<[u32]>>(positions: Vec<Vec3>, faces: &[F]) -> Result<Self, GeometryError> {
        let sizes: Vec<u32> = faces.iter().map(|f| f.as_ref().len() as u32).collect();
        let corners: Vec<u32> = faces.iter().flat_map(|f| f.as_ref().iter().copied()).collect();
        Self::from_polygons(positions, &sizes, &corners)
    }

    // ---- counts ----------------------------------------------------------

    /// Vertex slots, including deleted ones.
    pub fn vertex_count(&self) -> usize {
        self.geometry.positions.len()
    }
    pub fn live_vertex_count(&self) -> usize {
        self.geometry.flags.iter().filter(|&&f| f & VERTEX_DELETED == 0).count()
    }
    pub fn face_count(&self) -> usize {
        self.topology.face_count()
    }
    pub fn edge_count(&self) -> usize {
        self.topology.edge_count()
    }
    pub fn corner_count(&self) -> usize {
        self.topology.halfedges.iter().filter(|h| h.face != INVALID).count()
    }
    pub fn triangle_count(&self) -> usize {
        (0..self.face_count() as u32).map(|f| self.topology.face_degree(f) - 2).sum()
    }

    #[inline]
    pub fn is_deleted(&self, v: u32) -> bool {
        self.geometry.flags[v as usize] & VERTEX_DELETED != 0
    }

    #[inline]
    pub fn position(&self, v: u32) -> Vec3 {
        self.geometry.positions[v as usize]
    }

    // ---- change tracking -------------------------------------------------

    pub fn set_position(&mut self, v: u32, p: Vec3) {
        self.geometry.positions[v as usize] = p;
        self.mark_positions_dirty(v, v);
    }

    /// Record that positions in `lo..=hi` changed.
    pub fn mark_positions_dirty(&mut self, lo: u32, hi: u32) {
        self.dirty.positions = Some(match self.dirty.positions {
            Some((a, b)) => (a.min(lo), b.max(hi)),
            None => (lo, hi),
        });
        self.attributes.normals = None;
        self.revision += 1;
    }

    pub fn mark_all_positions_dirty(&mut self) {
        if self.vertex_count() > 0 {
            self.mark_positions_dirty(0, self.vertex_count() as u32 - 1);
        }
    }

    fn touch_topology(&mut self) {
        self.attributes.normals = None;
        self.revision += 1;
        self.topology_revision += 1;
        self.dirty.topology = true;
    }

    /// Return and clear accumulated dirty state (single consumer: renderer).
    pub fn take_dirty(&mut self) -> MeshDirty {
        std::mem::take(&mut self.dirty)
    }

    pub fn peek_dirty(&self) -> MeshDirty {
        self.dirty
    }

    // ---- geometric queries -----------------------------------------------

    /// Newell normal (length = 2 * polygon area). Robust for non-planar and
    /// concave polygons.
    pub fn face_area_vector(&self, f: u32) -> Vec3 {
        let p = &self.geometry.positions;
        let mut n = Vec3::ZERO;
        for h in self.topology.face_halfedges(f) {
            let a = p[self.topology.origin(h) as usize];
            let b = p[self.topology.dest(h) as usize];
            n += Vec3::new((a.y - b.y) * (a.z + b.z), (a.z - b.z) * (a.x + b.x), (a.x - b.x) * (a.y + b.y));
        }
        n
    }

    pub fn face_normal(&self, f: u32) -> Vec3 {
        self.face_area_vector(f).normalize_or_zero()
    }

    pub fn face_centroid(&self, f: u32) -> Vec3 {
        let mut c = Vec3::ZERO;
        let mut n = 0.0;
        for v in self.topology.face_vertices(f) {
            c += self.position(v);
            n += 1.0;
        }
        c / n
    }

    /// Bounds of all live vertices.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        let mut it = (0..self.vertex_count() as u32).filter(|&v| !self.is_deleted(v)).map(|v| self.position(v));
        let first = it.next()?;
        Some(it.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p))))
    }

    /// Area-weighted smooth vertex normals, computed lazily and cached until
    /// the next edit.
    pub fn vertex_normals(&mut self) -> &[Vec3] {
        if self.attributes.normals.is_none() {
            let mut n = vec![Vec3::ZERO; self.vertex_count()];
            for f in 0..self.face_count() as u32 {
                let a = self.face_area_vector(f);
                for v in self.topology.face_vertices(f) {
                    n[v as usize] += a;
                }
            }
            for x in &mut n {
                *x = x.normalize_or(Vec3::Z);
            }
            self.attributes.normals = Some(n);
        }
        self.attributes.normals.as_deref().unwrap()
    }

    pub fn drop_caches(&mut self) {
        self.attributes.normals = None;
    }

    pub fn face_material(&self, f: u32) -> u16 {
        self.attributes.face_material.as_ref().map_or(0, |m| m[f as usize])
    }

    // ---- validation & memory ---------------------------------------------

    pub fn validate(&self) -> Result<MeshReport, GeometryError> {
        if self.geometry.positions.len() != self.topology.vertex_count()
            || self.geometry.flags.len() != self.geometry.positions.len()
        {
            return Err(GeometryError::SizeMismatch(self.geometry.positions.len(), self.topology.vertex_count()));
        }
        let topology = self.topology.validate()?;
        for (v, p) in self.geometry.positions.iter().enumerate() {
            if !p.is_finite() {
                return Err(GeometryError::NonFinite(v as u32));
            }
        }
        for h in &self.topology.halfedges {
            if self.is_deleted(h.origin) {
                return Err(GeometryError::DeletedVertex { face: h.face, vertex: h.origin });
            }
        }
        if let Some(m) = &self.attributes.face_material {
            if m.len() != self.face_count() {
                return Err(GeometryError::SizeMismatch(m.len(), self.face_count()));
            }
        }
        Ok(MeshReport {
            topology,
            deleted_vertices: self.geometry.flags.iter().filter(|&&f| f & VERTEX_DELETED != 0).count(),
        })
    }

    pub fn memory(&self) -> MeshMemory {
        MeshMemory {
            positions: self.geometry.positions.capacity() * 12,
            vertex_flags: self.geometry.flags.capacity(),
            halfedges: self.topology.halfedges.capacity() * std::mem::size_of::<HalfEdge>(),
            faces: self.topology.faces.capacity() * std::mem::size_of::<Face>(),
            vertex_anchors: self.topology.vertex_halfedge.capacity() * 4,
            attributes: self.attributes.heap_bytes(),
        }
    }

    /// Copy without deleted vertices, with tight allocations.
    pub fn compacted(&self) -> Mesh {
        let mut remap = vec![INVALID; self.vertex_count()];
        let mut positions = Vec::with_capacity(self.live_vertex_count());
        for v in 0..self.vertex_count() {
            if self.geometry.flags[v] & VERTEX_DELETED == 0 {
                remap[v] = positions.len() as u32;
                positions.push(self.geometry.positions[v]);
            }
        }
        let (sizes, mut corners) = self.topology.face_loops();
        for c in &mut corners {
            *c = remap[*c as usize];
        }
        let mut m = Mesh::from_polygons(positions, &sizes, &corners).expect("compaction of a valid mesh");
        m.attributes.face_material = self.attributes.face_material.clone();
        if let Some(c) = &self.attributes.colors {
            m.attributes.colors =
                Some((0..self.vertex_count()).filter(|&v| remap[v] != INVALID).map(|v| c[v]).collect());
        }
        m
    }

    pub fn apply_patch(&mut self, p: &MeshPatch) -> Result<(), GeometryError> {
        edit::apply_forward(self, p)
    }

    pub fn revert_patch(&mut self, p: &MeshPatch) -> Result<(), GeometryError> {
        edit::apply_inverse(self, p)
    }

    pub fn begin_edit(&mut self) -> MeshEdit<'_> {
        MeshEdit::new(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use primitives::*;

    #[test]
    fn primitives_are_valid_and_outward() {
        for (name, m) in [
            ("cube", cube(1.0)),
            ("plane", plane(1.0)),
            ("grid", grid(7, 5, 2.0)),
            ("sphere", uv_sphere(16, 8, 1.0)),
            ("cylinder", cylinder(12, 1.0, 2.0)),
        ] {
            let r = m.validate().unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(r.topology.nonmanifold_vertices, 0, "{name}");
            if name != "plane" && name != "grid" {
                assert_eq!(r.topology.boundary_edges, 0, "{name} should be closed");
                assert_eq!(r.topology.euler_characteristic, 2, "{name}");
                let c = m.bounds().map(|(a, b)| (a + b) * 0.5).unwrap();
                for f in 0..m.face_count() as u32 {
                    let d = m.face_normal(f).dot(m.face_centroid(f) - c);
                    assert!(d > 0.0, "{name} face {f} points inward");
                }
            } else {
                for f in 0..m.face_count() as u32 {
                    assert!(m.face_normal(f).z > 0.99, "{name} faces up");
                }
            }
        }
    }

    #[test]
    fn compaction_drops_deleted() {
        let mut m = cube(1.0);
        let mut e = m.begin_edit();
        e.remove_face(0);
        let extra = e.add_vertex(Vec3::splat(9.0));
        e.commit().unwrap();
        let mut e = m.begin_edit();
        e.remove_vertex(extra);
        e.commit().unwrap();
        assert!(m.is_deleted(extra));
        let c = m.compacted();
        assert_eq!(c.vertex_count(), 8);
        assert_eq!(c.face_count(), 5);
        c.validate().unwrap();
    }

    #[test]
    fn normals_are_lazy() {
        let mut m = uv_sphere(8, 4, 1.0);
        assert!(m.attributes.normals.is_none());
        let n = m.vertex_normals().len();
        assert_eq!(n, m.vertex_count());
        m.set_position(0, Vec3::ZERO);
        assert!(m.attributes.normals.is_none());
    }
}
