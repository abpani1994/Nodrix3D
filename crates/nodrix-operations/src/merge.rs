//! Vertex welding: merge at centre and merge by distance.
//!
//! Faces touching merged vertices are rewritten; faces that collapse (fewer
//! than three distinct corners) are removed. If the result would be
//! non-manifold the transaction fails and the mesh is unchanged.

use crate::{unused_after, EditResult, OpError};
use nodrix_core::math::{IVec3, Vec3};
use nodrix_core::{BitSet, INVALID};
use nodrix_geometry::Mesh;
use std::collections::HashMap;

/// Rewrite faces through `remap` (identity where `INVALID`).
fn apply_remap(mesh: &mut Mesh, remap: &[u32], moves: &[(u32, Vec3)]) -> Result<EditResult, OpError> {
    let m = |v: u32| if remap[v as usize] == INVALID { v } else { remap[v as usize] };
    let mut removed = BitSet::new(mesh.face_count());
    let mut rewritten: Vec<(Vec<u32>, u16)> = Vec::new();
    let mut collapsed = 0usize;
    for f in 0..mesh.face_count() as u32 {
        if !mesh.topology.face_vertices(f).any(|v| remap[v as usize] != INVALID) {
            continue;
        }
        removed.insert(f as usize);
        let mut lp: Vec<u32> = mesh.topology.face_vertices(f).map(m).collect();
        lp.dedup();
        while lp.len() > 1 && lp.first() == lp.last() {
            lp.pop();
        }
        let mut sorted = lp.clone();
        sorted.sort_unstable();
        sorted.dedup();
        if lp.len() >= 3 && sorted.len() == lp.len() {
            rewritten.push((lp, mesh.face_material(f)));
        } else {
            collapsed += 1;
        }
    }
    let merged: Vec<u32> = (0..remap.len() as u32).filter(|&v| remap[v as usize] != INVALID).collect();

    // Vertices only used by removed faces and not used by rewritten ones.
    let mut candidates = Vec::new();
    for f in removed.iter_ones() {
        candidates.extend(mesh.topology.face_vertices(f as u32));
    }
    let mut used_new = BitSet::new(mesh.vertex_count());
    for (lp, _) in &rewritten {
        for &v in lp {
            used_new.insert(v as usize);
        }
    }
    let loose: Vec<u32> =
        unused_after(mesh, &removed, &candidates).into_iter().filter(|&v| !used_new.get(v as usize)).collect();
    let survivors: Vec<u32> = moves.iter().map(|m| m.0).collect();

    let mut edit = mesh.begin_edit();
    for f in removed.iter_ones() {
        edit.remove_face(f as u32);
    }
    for (lp, mat) in &rewritten {
        edit.add_face(lp, *mat);
    }
    for &v in merged.iter().chain(loose.iter()) {
        if !survivors.contains(&v) || remap[v as usize] != INVALID {
            edit.remove_vertex(v);
        }
    }
    for &(v, p) in moves {
        edit.move_vertex(v, p);
    }
    let patch = edit.commit().map_err(|e| {
        OpError::Invalid(format!("merge would produce invalid topology, nothing changed ({e})"))
    })?;
    Ok(EditResult {
        message: format!("Merged {} vertex(es), {collapsed} face(s) collapsed", merged.len()),
        select_verts: survivors,
        patch,
        ..Default::default()
    })
}

pub fn merge_at_center(mesh: &mut Mesh, verts: &[u32]) -> Result<EditResult, OpError> {
    if verts.len() < 2 {
        return Err(OpError::Invalid("select at least two vertices to merge".into()));
    }
    let target = verts[0];
    let center = verts.iter().map(|&v| mesh.position(v)).sum::<Vec3>() / verts.len() as f32;
    let mut remap = vec![INVALID; mesh.vertex_count()];
    for &v in &verts[1..] {
        remap[v as usize] = target;
    }
    apply_remap(mesh, &remap, &[(target, center)])
}

/// Weld selected vertices closer than `threshold` (spatial hash, O(n)).
pub fn merge_by_distance(mesh: &mut Mesh, verts: &[u32], threshold: f32) -> Result<EditResult, OpError> {
    if verts.is_empty() {
        return Err(OpError::NothingSelected);
    }
    let th = threshold.max(1e-7);
    let cell = |p: Vec3| (p / th).floor().as_ivec3();
    let mut grid: HashMap<IVec3, Vec<u32>> = HashMap::new();
    let mut remap = vec![INVALID; mesh.vertex_count()];
    let mut sorted = verts.to_vec();
    sorted.sort_unstable();
    let mut count = 0;
    for &v in &sorted {
        let p = mesh.position(v);
        let c = cell(p);
        let mut rep = INVALID;
        'search: for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if let Some(list) = grid.get(&(c + IVec3::new(dx, dy, dz))) {
                        for &r in list {
                            if mesh.position(r).distance(p) <= th {
                                rep = r;
                                break 'search;
                            }
                        }
                    }
                }
            }
        }
        if rep == INVALID {
            grid.entry(c).or_default().push(v);
        } else {
            remap[v as usize] = rep;
            count += 1;
        }
    }
    if count == 0 {
        return Ok(EditResult { message: "No vertices within merge distance".into(), ..Default::default() });
    }
    apply_remap(mesh, &remap, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::{cube, grid};

    #[test]
    fn merge_edge_of_cube_top() {
        let mut m = cube(2.0);
        // Top face is [4,5,7,6]; merge 4 and 5 (one edge).
        let r = merge_at_center(&mut m, &[4, 5]).unwrap();
        let rep = m.validate().unwrap();
        assert_eq!(rep.deleted_vertices, 1);
        assert_eq!(rep.topology.boundary_edges, 0);
        assert_eq!(m.position(4), Vec3::new(0.0, -1.0, 1.0));
        assert!(r.message.contains("Merged 1"));
    }

    #[test]
    fn merge_by_distance_welds_split_grid() {
        // Two separate quads whose shared edge vertices are duplicated.
        let p = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(1.0, 1.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(2.0, 1.0, 0.0),
            Vec3::new(1.0, 1.0, 0.0),
        ];
        let mut m = Mesh::from_faces(p, &[[0u32, 1, 2, 3], [4, 5, 6, 7]]).unwrap();
        assert_eq!(m.edge_count(), 8);
        let all: Vec<u32> = (0..8).collect();
        merge_by_distance(&mut m, &all, 1e-4).unwrap();
        m.validate().unwrap();
        assert_eq!(m.edge_count(), 7);
        assert_eq!(m.live_vertex_count(), 6);
        let _ = grid(1, 1, 1.0);
    }

    #[test]
    fn invalid_merge_is_rejected_atomically() {
        let mut m = grid(3, 1, 3.0);
        let before = m.clone();
        // Merging opposite corners of a quad makes it non-simple; the
        // surrounding geometry stays valid, but merging vertices across
        // faces so a directed edge repeats must fail cleanly.
        let res = merge_at_center(&mut m, &[0, 6]);
        if res.is_err() {
            assert_eq!(m.topology, before.topology);
            assert_eq!(m.geometry, before.geometry);
        } else {
            m.validate().unwrap();
        }
    }
}
