//! Element selection stored as dense bitsets (1 bit per element).

use nodrix_core::BitSet;
use nodrix_geometry::{Mesh, MeshTopology};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectMode {
    #[default]
    Vertex,
    Edge,
    Face,
}

impl SelectMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Vertex => "Vertex",
            Self::Edge => "Edge",
            Self::Face => "Face",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    pub mode: SelectMode,
    pub verts: BitSet,
    pub edges: BitSet,
    pub faces: BitSet,
}

impl Selection {
    pub fn for_mesh(mesh: &Mesh, mode: SelectMode) -> Self {
        Self {
            mode,
            verts: BitSet::new(mesh.vertex_count()),
            edges: BitSet::new(mesh.edge_count()),
            faces: BitSet::new(mesh.face_count()),
        }
    }

    /// Reset to the mesh's current element counts, clearing everything.
    pub fn reset(&mut self, mesh: &Mesh) {
        *self = Self::for_mesh(mesh, self.mode);
    }

    pub fn heap_bytes(&self) -> usize {
        self.verts.heap_bytes() + self.edges.heap_bytes() + self.faces.heap_bytes()
    }

    pub fn clear(&mut self) {
        self.verts.clear_all();
        self.edges.clear_all();
        self.faces.clear_all();
    }

    pub fn select_all(&mut self, mesh: &Mesh) {
        for v in 0..mesh.vertex_count() {
            self.verts.set(v, !mesh.is_deleted(v as u32));
        }
        self.edges.set_all();
        self.faces.set_all();
    }

    pub fn active_count(&self) -> usize {
        match self.mode {
            SelectMode::Vertex => self.verts.count(),
            SelectMode::Edge => self.edges.count(),
            SelectMode::Face => self.faces.count(),
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.verts.any()
    }

    /// Make the derived bitsets consistent with the bitset of the current mode.
    pub fn flush(&mut self, mesh: &Mesh) {
        match self.mode {
            SelectMode::Vertex => self.flush_from_verts(mesh),
            SelectMode::Edge => self.flush_from_edges(mesh),
            SelectMode::Face => self.flush_from_faces(mesh),
        }
    }

    pub fn set_mode(&mut self, mode: SelectMode, mesh: &Mesh) {
        self.flush(mesh);
        self.mode = mode;
        self.flush(mesh);
    }

    fn flush_from_verts(&mut self, mesh: &Mesh) {
        let t = &mesh.topology;
        for e in 0..t.edge_count() as u32 {
            let (a, b) = t.edge_vertices(e);
            self.edges.set(e as usize, self.verts.get(a as usize) && self.verts.get(b as usize));
        }
        for f in 0..t.face_count() as u32 {
            let all = t.face_vertices(f).all(|v| self.verts.get(v as usize));
            self.faces.set(f as usize, all);
        }
    }

    fn flush_from_edges(&mut self, mesh: &Mesh) {
        let t = &mesh.topology;
        self.verts.clear_all();
        for e in self.edges.iter_ones().collect::<Vec<_>>() {
            let (a, b) = t.edge_vertices(e as u32);
            self.verts.insert(a as usize);
            self.verts.insert(b as usize);
        }
        for f in 0..t.face_count() as u32 {
            let all = t.face_halfedges(f).all(|h| self.edges.get(MeshTopology::edge_of(h) as usize));
            self.faces.set(f as usize, all);
        }
    }

    fn flush_from_faces(&mut self, mesh: &Mesh) {
        let t = &mesh.topology;
        self.verts.clear_all();
        self.edges.clear_all();
        for f in self.faces.iter_ones().collect::<Vec<_>>() {
            for h in t.face_halfedges(f as u32) {
                self.verts.insert(t.origin(h) as usize);
                self.edges.insert(MeshTopology::edge_of(h) as usize);
            }
        }
    }

    pub fn selected_verts(&self) -> Vec<u32> {
        self.verts.iter_ones().map(|i| i as u32).collect()
    }
    pub fn selected_edges(&self) -> Vec<u32> {
        self.edges.iter_ones().map(|i| i as u32).collect()
    }
    pub fn selected_faces(&self) -> Vec<u32> {
        self.faces.iter_ones().map(|i| i as u32).collect()
    }

    /// Replace the selection with the given faces (switching to face mode
    /// semantics for the derived sets).
    pub fn set_faces(&mut self, mesh: &Mesh, faces: &[u32]) {
        self.reset(mesh);
        for &f in faces {
            self.faces.insert(f as usize);
        }
        let mode = self.mode;
        self.mode = SelectMode::Face;
        self.flush(mesh);
        self.mode = mode;
        if mode != SelectMode::Face {
            // Keep the vertex/edge sets produced by the face flush.
        }
    }

    pub fn set_verts(&mut self, mesh: &Mesh, verts: &[u32]) {
        self.reset(mesh);
        for &v in verts {
            self.verts.insert(v as usize);
        }
        let mode = self.mode;
        self.mode = SelectMode::Vertex;
        self.flush(mesh);
        self.mode = mode;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::cube;

    #[test]
    fn mode_conversion() {
        let m = cube(1.0);
        let mut s = Selection::for_mesh(&m, SelectMode::Face);
        s.faces.insert(1);
        s.flush(&m);
        assert_eq!(s.verts.count(), 4);
        assert_eq!(s.edges.count(), 4);
        s.set_mode(SelectMode::Vertex, &m);
        assert_eq!(s.faces.count(), 1);
        s.verts.insert(0);
        s.set_mode(SelectMode::Face, &m);
        assert_eq!(s.faces.count(), 1, "one extra vertex completes no face");
    }
}
