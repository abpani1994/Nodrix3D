//! Delete vertices, edges or faces. Vertices left without faces by the
//! deletion are removed too (wire edges are not part of the MVP model).

use crate::{unused_after, EditResult, OpError};
use nodrix_core::BitSet;
use nodrix_geometry::{Mesh, MeshTopology};

fn finish(mesh: &mut Mesh, removed: BitSet, mut tombstone: Vec<u32>, what: &str) -> Result<EditResult, OpError> {
    let mut candidates: Vec<u32> = Vec::new();
    for f in removed.iter_ones() {
        candidates.extend(mesh.topology.face_vertices(f as u32));
    }
    tombstone.extend(unused_after(mesh, &removed, &candidates));
    let nfaces = removed.count();
    let mut edit = mesh.begin_edit();
    for f in removed.iter_ones() {
        edit.remove_face(f as u32);
    }
    for v in tombstone {
        edit.remove_vertex(v);
    }
    let patch = edit.commit()?;
    Ok(EditResult {
        message: format!(
            "Deleted {what}: {nfaces} face(s), {} vertex(es)",
            patch.removed_vertices.len()
        ),
        patch,
        ..Default::default()
    })
}

pub fn delete_faces(mesh: &mut Mesh, faces: &[u32]) -> Result<EditResult, OpError> {
    if faces.is_empty() {
        return Err(OpError::NothingSelected);
    }
    let mut removed = BitSet::new(mesh.face_count());
    for &f in faces {
        removed.insert(f as usize);
    }
    finish(mesh, removed, Vec::new(), "faces")
}

pub fn delete_vertices(mesh: &mut Mesh, verts: &[u32]) -> Result<EditResult, OpError> {
    if verts.is_empty() {
        return Err(OpError::NothingSelected);
    }
    let mut vsel = BitSet::new(mesh.vertex_count());
    for &v in verts {
        vsel.insert(v as usize);
    }
    let mut removed = BitSet::new(mesh.face_count());
    for f in 0..mesh.face_count() as u32 {
        if mesh.topology.face_vertices(f).any(|v| vsel.get(v as usize)) {
            removed.insert(f as usize);
        }
    }
    finish(mesh, removed, verts.to_vec(), "vertices")
}

pub fn delete_edges(mesh: &mut Mesh, edges: &[u32]) -> Result<EditResult, OpError> {
    if edges.is_empty() {
        return Err(OpError::NothingSelected);
    }
    let mut removed = BitSet::new(mesh.face_count());
    for &e in edges {
        let (a, b) = mesh.topology.edge_faces(e);
        for f in [a, b] {
            if f != nodrix_core::INVALID {
                removed.insert(f as usize);
            }
        }
    }
    let _ = MeshTopology::edge_of;
    finish(mesh, removed, Vec::new(), "edges")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::{cube, grid};

    #[test]
    fn delete_face_opens_cube() {
        let mut m = cube(1.0);
        delete_faces(&mut m, &[0]).unwrap();
        let r = m.validate().unwrap();
        assert_eq!(m.face_count(), 5);
        assert_eq!(r.topology.boundary_loops, 1);
        assert_eq!(r.deleted_vertices, 0);
    }

    #[test]
    fn delete_vertex_removes_fan_and_loose_vertices() {
        let mut m = grid(2, 2, 2.0);
        // Centre vertex of a 3x3-vertex grid is 4.
        let r = delete_vertices(&mut m, &[4]).unwrap();
        assert_eq!(m.face_count(), 0);
        assert_eq!(r.patch.removed_vertices.len(), 9);
        m.validate().unwrap();
    }

    #[test]
    fn delete_corner_vertex_creates_bowtie_safely() {
        let mut m = grid(2, 2, 2.0);
        // Deleting faces 1 and 2 leaves faces 0 and 3 touching at vertex 4.
        delete_faces(&mut m, &[1, 2]).unwrap();
        let r = m.validate().unwrap();
        assert_eq!(r.topology.nonmanifold_vertices, 1);
    }
}
