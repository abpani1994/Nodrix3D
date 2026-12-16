//! Compact index-based half-edge topology.
//!
//! Every undirected edge `e` owns the two directed half-edges `2e` and `2e+1`,
//! so the twin of half-edge `h` is `h ^ 1` and its edge is `h >> 1`: no twin
//! index is stored. A half-edge is 12 bytes (`origin`, `next`, `face`).
//!
//! Boundary half-edges have `face == INVALID` and are linked into boundary
//! loops through `next`, so traversal never needs special cases.
//!
//! Invariants enforced by [`MeshTopology::build`] and checked by
//! [`MeshTopology::validate`]:
//! * every edge has at most two incident faces (manifold edges),
//! * neighbouring faces have consistent winding,
//! * faces have at least three distinct corners,
//! * boundary loops are closed.
//!
//! Non-manifold *vertices* (two fans touching at one vertex, "bowties") are
//! allowed and reported: deleting faces produces them routinely, and they
//! are valid for every operation that does not rotate around the vertex.

use nodrix_core::INVALID;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HalfEdge {
    /// Vertex this half-edge starts at.
    pub origin: u32,
    /// Next half-edge around the face (or boundary loop).
    pub next: u32,
    /// Incident face, or `INVALID` for a boundary half-edge.
    pub face: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Face {
    pub first_halfedge: u32,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum TopologyError {
    #[error("face {face} references vertex {vertex}, but the mesh has {count} vertices")]
    VertexOutOfRange { face: u32, vertex: u32, count: usize },
    #[error("face {face} has {degree} corners; at least 3 are required")]
    FaceTooSmall { face: u32, degree: u32 },
    #[error("face {face} uses vertex {vertex} more than once")]
    RepeatedVertex { face: u32, vertex: u32 },
    #[error("edge {a}-{b} would be non-manifold or have inconsistent winding (directed edge already used when adding face {face})")]
    NonManifoldEdge { a: u32, b: u32, face: u32 },
    #[error("too many elements for 32-bit indices ({0})")]
    Overflow(&'static str),
    #[error("corrupt topology: {0}")]
    Corrupt(String),
}

/// Summary produced by [`MeshTopology::validate`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TopologyReport {
    pub vertices: usize,
    pub used_vertices: usize,
    pub edges: usize,
    pub faces: usize,
    pub boundary_edges: usize,
    pub boundary_loops: usize,
    pub nonmanifold_vertices: usize,
    pub isolated_vertices: usize,
    /// V - E + F over used vertices.
    pub euler_characteristic: i64,
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct MeshTopology {
    pub halfedges: Vec<HalfEdge>,
    pub faces: Vec<Face>,
    /// One outgoing half-edge per vertex (a boundary one when the vertex is
    /// on a boundary), `INVALID` for isolated vertices. 4 bytes per vertex;
    /// it is what makes vertex traversal O(valence) instead of O(F).
    pub vertex_halfedge: Vec<u32>,
}

/// Fast hasher for packed `u64` edge keys (multiply-xorshift). Edge keys are
/// not attacker-controlled, so SipHash's DoS resistance is not needed.
#[derive(Default)]
struct EdgeHasher(u64);
impl Hasher for EdgeHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x100000001b3);
        }
    }
    fn write_u64(&mut self, k: u64) {
        let mut x = k.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x ^= x >> 32;
        self.0 = x;
    }
}
type EdgeMap = HashMap<u64, u32, BuildHasherDefault<EdgeHasher>>;

#[inline]
fn edge_key(a: u32, b: u32) -> u64 {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    ((lo as u64) << 32) | hi as u64
}

fn check_unique(face: u32, verts: &[u32]) -> Result<(), TopologyError> {
    if verts.len() <= 12 {
        for i in 0..verts.len() {
            for j in i + 1..verts.len() {
                if verts[i] == verts[j] {
                    return Err(TopologyError::RepeatedVertex { face, vertex: verts[i] });
                }
            }
        }
    } else {
        let mut s = verts.to_vec();
        s.sort_unstable();
        if let Some(w) = s.windows(2).find(|w| w[0] == w[1]) {
            return Err(TopologyError::RepeatedVertex { face, vertex: w[0] });
        }
    }
    Ok(())
}

impl MeshTopology {
    /// Build topology from polygon loops (`face_sizes[i]` corners each,
    /// concatenated in `corners`). Loops must be counter-clockwise when seen
    /// from the front.
    pub fn build(vertex_count: usize, face_sizes: &[u32], corners: &[u32]) -> Result<Self, TopologyError> {
        let total: usize = face_sizes.iter().map(|&s| s as usize).sum();
        if total != corners.len() {
            return Err(TopologyError::Corrupt(format!(
                "face sizes sum to {total} but {} corners were given",
                corners.len()
            )));
        }
        if corners.len() >= (u32::MAX as usize) / 2 - 2 || vertex_count >= u32::MAX as usize {
            return Err(TopologyError::Overflow("corners"));
        }

        let mut edges: EdgeMap = EdgeMap::with_capacity_and_hasher(corners.len() / 2 + 16, Default::default());
        let mut halfedges: Vec<HalfEdge> = Vec::with_capacity(corners.len() + corners.len() / 8 + 8);
        let mut faces: Vec<Face> = Vec::with_capacity(face_sizes.len());
        let mut loop_he: Vec<u32> = Vec::new();

        let mut offset = 0usize;
        for (f, &size) in face_sizes.iter().enumerate() {
            let f = f as u32;
            if size < 3 {
                return Err(TopologyError::FaceTooSmall { face: f, degree: size });
            }
            let size = size as usize;
            let lp = &corners[offset..offset + size];
            check_unique(f, lp)?;
            loop_he.clear();
            for i in 0..size {
                let a = lp[i];
                let b = lp[(i + 1) % size];
                if a as usize >= vertex_count {
                    return Err(TopologyError::VertexOutOfRange { face: f, vertex: a, count: vertex_count });
                }
                let e = *edges.entry(edge_key(a, b)).or_insert_with(|| {
                    let e = (halfedges.len() / 2) as u32;
                    halfedges.push(HalfEdge { origin: a, next: INVALID, face: INVALID });
                    halfedges.push(HalfEdge { origin: b, next: INVALID, face: INVALID });
                    e
                });
                let h = if halfedges[(2 * e) as usize].origin == a { 2 * e } else { 2 * e + 1 };
                let he = &mut halfedges[h as usize];
                if he.face != INVALID {
                    return Err(TopologyError::NonManifoldEdge { a, b, face: f });
                }
                he.face = f;
                loop_he.push(h);
            }
            for i in 0..size {
                halfedges[loop_he[i] as usize].next = loop_he[(i + 1) % size];
            }
            faces.push(Face { first_halfedge: loop_he[0] });
            offset += size;
        }
        drop(edges);

        // Link boundary half-edges into loops by rotating around their
        // destination through faces until the next boundary half-edge.
        let n = halfedges.len();
        for h in 0..n {
            if halfedges[h].face != INVALID {
                continue;
            }
            let mut g = (h ^ 1) as u32;
            let mut guard = 0usize;
            loop {
                let p = prev_in_loop(&halfedges, g)?;
                let t = p ^ 1;
                if halfedges[t as usize].face == INVALID {
                    halfedges[h].next = t;
                    break;
                }
                g = t;
                guard += 1;
                if guard > n {
                    return Err(TopologyError::Corrupt("boundary rotation did not terminate".into()));
                }
            }
        }

        let mut vertex_halfedge = vec![INVALID; vertex_count];
        for (h, he) in halfedges.iter().enumerate() {
            let slot = &mut vertex_halfedge[he.origin as usize];
            if *slot == INVALID || he.face == INVALID {
                *slot = h as u32;
            }
        }

        halfedges.shrink_to_fit();
        Ok(Self { halfedges, faces, vertex_halfedge })
    }

    // ---- element access ------------------------------------------------

    #[inline]
    pub fn twin(h: u32) -> u32 {
        h ^ 1
    }
    #[inline]
    pub fn edge_of(h: u32) -> u32 {
        h >> 1
    }
    #[inline]
    pub fn origin(&self, h: u32) -> u32 {
        self.halfedges[h as usize].origin
    }
    #[inline]
    pub fn dest(&self, h: u32) -> u32 {
        self.halfedges[(h ^ 1) as usize].origin
    }
    #[inline]
    pub fn next(&self, h: u32) -> u32 {
        self.halfedges[h as usize].next
    }
    #[inline]
    pub fn face(&self, h: u32) -> u32 {
        self.halfedges[h as usize].face
    }
    pub fn prev(&self, h: u32) -> u32 {
        prev_in_loop(&self.halfedges, h).expect("corrupt loop")
    }

    pub fn vertex_count(&self) -> usize {
        self.vertex_halfedge.len()
    }
    pub fn face_count(&self) -> usize {
        self.faces.len()
    }
    pub fn edge_count(&self) -> usize {
        self.halfedges.len() / 2
    }
    pub fn halfedge_count(&self) -> usize {
        self.halfedges.len()
    }

    pub fn edge_vertices(&self, e: u32) -> (u32, u32) {
        (self.halfedges[(2 * e) as usize].origin, self.halfedges[(2 * e + 1) as usize].origin)
    }

    /// Faces on both sides of an edge (either may be `INVALID`).
    pub fn edge_faces(&self, e: u32) -> (u32, u32) {
        (self.halfedges[(2 * e) as usize].face, self.halfedges[(2 * e + 1) as usize].face)
    }

    pub fn is_boundary_edge(&self, e: u32) -> bool {
        let (a, b) = self.edge_faces(e);
        a == INVALID || b == INVALID
    }

    pub fn face_halfedges(&self, f: u32) -> LoopIter<'_> {
        let start = self.faces[f as usize].first_halfedge;
        LoopIter { topo: self, start, cur: Some(start), guard: self.halfedges.len() }
    }

    /// Iterate any loop (face or boundary) starting at half-edge `h`.
    pub fn loop_halfedges(&self, h: u32) -> LoopIter<'_> {
        LoopIter { topo: self, start: h, cur: Some(h), guard: self.halfedges.len() }
    }

    pub fn face_vertices(&self, f: u32) -> impl Iterator<Item = u32> + '_ {
        self.face_halfedges(f).map(|h| self.origin(h))
    }

    pub fn face_degree(&self, f: u32) -> usize {
        self.face_halfedges(f).count()
    }

    /// Outgoing half-edges of `v` within its fan (all of them for manifold
    /// vertices). Empty for isolated vertices.
    pub fn vertex_outgoing(&self, v: u32) -> VertexIter<'_> {
        let start = self.vertex_halfedge[v as usize];
        VertexIter {
            topo: self,
            start,
            cur: if start == INVALID { None } else { Some(start) },
            guard: self.halfedges.len(),
        }
    }

    /// Half-edge from `a` to `b`, searched in `a`'s fan.
    pub fn find_halfedge(&self, a: u32, b: u32) -> Option<u32> {
        self.vertex_outgoing(a).find(|&h| self.dest(h) == b)
    }

    /// Extract polygon loops (inverse of [`build`](Self::build)).
    pub fn face_loops(&self) -> (Vec<u32>, Vec<u32>) {
        let mut sizes = Vec::with_capacity(self.faces.len());
        let mut corners = Vec::with_capacity(self.halfedges.len());
        for f in 0..self.faces.len() as u32 {
            let before = corners.len();
            corners.extend(self.face_vertices(f));
            sizes.push((corners.len() - before) as u32);
        }
        (sizes, corners)
    }

    pub fn heap_bytes(&self) -> usize {
        self.halfedges.capacity() * std::mem::size_of::<HalfEdge>()
            + self.faces.capacity() * std::mem::size_of::<Face>()
            + self.vertex_halfedge.capacity() * 4
    }

    /// Check every structural invariant. O(H).
    pub fn validate(&self) -> Result<TopologyReport, TopologyError> {
        let nv = self.vertex_halfedge.len();
        let nh = self.halfedges.len();
        let nf = self.faces.len();
        let corrupt = |m: String| Err(TopologyError::Corrupt(m));

        if nh % 2 != 0 {
            return corrupt("odd number of half-edges".into());
        }
        let mut face_he = 0usize;
        let mut boundary_he = 0usize;
        for (h, he) in self.halfedges.iter().enumerate() {
            if he.origin as usize >= nv {
                return corrupt(format!("half-edge {h} origin {} out of range", he.origin));
            }
            if he.next as usize >= nh {
                return corrupt(format!("half-edge {h} has invalid next"));
            }
            if he.face != INVALID && he.face as usize >= nf {
                return corrupt(format!("half-edge {h} face out of range"));
            }
            if he.origin == self.halfedges[h ^ 1].origin {
                return corrupt(format!("edge {} is degenerate (both ends at vertex {})", h / 2, he.origin));
            }
            let next = &self.halfedges[he.next as usize];
            if next.origin != self.halfedges[h ^ 1].origin {
                return corrupt(format!("half-edge {h}: next does not start at its destination"));
            }
            if next.face != he.face {
                return corrupt(format!("half-edge {h}: next belongs to another face"));
            }
            if he.face == INVALID {
                boundary_he += 1;
                if self.halfedges[h ^ 1].face == INVALID {
                    return corrupt(format!("edge {} has no faces (wire edges unsupported)", h / 2));
                }
            } else {
                face_he += 1;
            }
        }

        let mut degree_sum = 0usize;
        for (f, face) in self.faces.iter().enumerate() {
            let first = face.first_halfedge as usize;
            if first >= nh || self.halfedges[first].face as usize != f {
                return corrupt(format!("face {f} anchor does not belong to it"));
            }
            let mut deg = 0usize;
            let mut h = face.first_halfedge;
            loop {
                deg += 1;
                h = self.halfedges[h as usize].next;
                if h == face.first_halfedge {
                    break;
                }
                if deg > nh {
                    return corrupt(format!("face {f} loop does not close"));
                }
            }
            if deg < 3 {
                return Err(TopologyError::FaceTooSmall { face: f as u32, degree: deg as u32 });
            }
            degree_sum += deg;
        }
        if degree_sum != face_he {
            return corrupt(format!(
                "face loops cover {degree_sum} half-edges but {face_he} reference a face"
            ));
        }

        // Boundary loops.
        let mut visited = vec![false; nh];
        let mut loops = 0usize;
        for h in 0..nh {
            if self.halfedges[h].face != INVALID || visited[h] {
                continue;
            }
            loops += 1;
            let mut g = h;
            let mut steps = 0usize;
            while !visited[g] {
                visited[g] = true;
                g = self.halfedges[g].next as usize;
                steps += 1;
                if steps > nh {
                    return corrupt("boundary loop does not close".into());
                }
            }
            if g != h {
                return corrupt(format!("boundary loop through half-edge {h} is not a cycle"));
            }
        }

        // Vertex anchors and fan completeness.
        let mut out_count = vec![0u32; nv];
        for he in &self.halfedges {
            out_count[he.origin as usize] += 1;
        }
        let mut nonmanifold = 0usize;
        let mut isolated = 0usize;
        let mut used = 0usize;
        for v in 0..nv {
            let a = self.vertex_halfedge[v];
            if out_count[v] == 0 {
                if a != INVALID {
                    return corrupt(format!("isolated vertex {v} has an anchor"));
                }
                isolated += 1;
                continue;
            }
            used += 1;
            if a == INVALID || self.halfedges[a as usize].origin as usize != v {
                return corrupt(format!("vertex {v} anchor is wrong"));
            }
            let fan = self.vertex_outgoing(v as u32).count() as u32;
            if fan != out_count[v] {
                nonmanifold += 1;
            }
        }

        let edges = nh / 2;
        Ok(TopologyReport {
            vertices: nv,
            used_vertices: used,
            edges,
            faces: nf,
            boundary_edges: boundary_he,
            boundary_loops: loops,
            nonmanifold_vertices: nonmanifold,
            isolated_vertices: isolated,
            euler_characteristic: used as i64 - edges as i64 + nf as i64,
        })
    }
}

fn prev_in_loop(halfedges: &[HalfEdge], h: u32) -> Result<u32, TopologyError> {
    let mut p = h;
    let mut guard = 0usize;
    loop {
        let n = halfedges[p as usize].next;
        if n == h {
            return Ok(p);
        }
        if n == INVALID {
            return Err(TopologyError::Corrupt(format!("loop through half-edge {h} is open")));
        }
        p = n;
        guard += 1;
        if guard > halfedges.len() {
            return Err(TopologyError::Corrupt(format!("loop through half-edge {h} does not close")));
        }
    }
}

pub struct LoopIter<'a> {
    topo: &'a MeshTopology,
    start: u32,
    cur: Option<u32>,
    guard: usize,
}

impl Iterator for LoopIter<'_> {
    type Item = u32;
    fn next(&mut self) -> Option<u32> {
        let h = self.cur?;
        let n = self.topo.next(h);
        self.guard = self.guard.saturating_sub(1);
        self.cur = if n == self.start || self.guard == 0 { None } else { Some(n) };
        Some(h)
    }
}

pub struct VertexIter<'a> {
    topo: &'a MeshTopology,
    start: u32,
    cur: Option<u32>,
    guard: usize,
}

impl Iterator for VertexIter<'_> {
    type Item = u32;
    fn next(&mut self) -> Option<u32> {
        let h = self.cur?;
        // twin(h) arrives at v; its next leaves v.
        let n = self.topo.next(h ^ 1);
        self.guard = self.guard.saturating_sub(1);
        self.cur = if n == self.start || self.guard == 0 { None } else { Some(n) };
        Some(h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad_strip() -> MeshTopology {
        // 0-1-2
        // | | |
        // 3-4-5   two quads, CCW seen from +Z with y up: rows top 0,1,2
        MeshTopology::build(6, &[4, 4], &[3, 4, 1, 0, 4, 5, 2, 1]).unwrap()
    }

    #[test]
    fn build_and_validate_open_mesh() {
        let t = quad_strip();
        let r = t.validate().unwrap();
        assert_eq!(r.faces, 2);
        assert_eq!(r.edges, 7);
        assert_eq!(r.boundary_edges, 6);
        assert_eq!(r.boundary_loops, 1);
        assert_eq!(r.nonmanifold_vertices, 0);
        assert_eq!(r.euler_characteristic, 1);
        // Implicit twin round-trip.
        for h in 0..t.halfedge_count() as u32 {
            assert_eq!(t.dest(h), t.origin(t.next(h)));
            assert_eq!(MeshTopology::twin(MeshTopology::twin(h)), h);
        }
        // Shared edge 1-4 is interior.
        let h = t.find_halfedge(4, 1).unwrap();
        assert!(!t.is_boundary_edge(MeshTopology::edge_of(h)));
        assert_eq!(t.vertex_outgoing(4).count(), 3);
    }

    #[test]
    fn closed_tetrahedron() {
        let t = MeshTopology::build(4, &[3, 3, 3, 3], &[0, 2, 1, 0, 1, 3, 1, 2, 3, 0, 3, 2]).unwrap();
        let r = t.validate().unwrap();
        assert_eq!(r.boundary_edges, 0);
        assert_eq!(r.euler_characteristic, 2);
        assert_eq!(t.face_loops().1.len(), 12);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(matches!(
            MeshTopology::build(3, &[3, 3], &[0, 1, 2, 0, 1, 2]),
            Err(TopologyError::NonManifoldEdge { .. })
        ));
        assert!(matches!(
            MeshTopology::build(3, &[3], &[0, 1, 1]),
            Err(TopologyError::RepeatedVertex { .. })
        ));
        assert!(matches!(
            MeshTopology::build(3, &[3], &[0, 1, 7]),
            Err(TopologyError::VertexOutOfRange { .. })
        ));
        assert!(matches!(MeshTopology::build(3, &[2], &[0, 1]), Err(TopologyError::FaceTooSmall { .. })));
    }

    #[test]
    fn bowtie_vertex_is_reported_not_rejected() {
        // Two triangles sharing only vertex 0.
        let t = MeshTopology::build(5, &[3, 3], &[0, 1, 2, 0, 3, 4]).unwrap();
        let r = t.validate().unwrap();
        assert_eq!(r.nonmanifold_vertices, 1);
        assert_eq!(r.boundary_loops, 2);
    }

    #[test]
    fn halfedge_is_twelve_bytes() {
        assert_eq!(std::mem::size_of::<HalfEdge>(), 12);
    }
}
