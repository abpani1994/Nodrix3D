//! Region extrusion.
//!
//! Adjacent selected faces are extruded as one region, so no internal walls
//! are created. Only vertices on the region boundary are duplicated; the
//! cap re-uses interior vertices and moves them.

use crate::{EditResult, OpError, VertexDriver};
use nodrix_core::math::Vec3;
use nodrix_core::{BitSet, INVALID};
use nodrix_geometry::Mesh;

pub fn extrude_faces(mesh: &mut Mesh, faces: &[u32]) -> Result<EditResult, OpError> {
    if faces.is_empty() {
        return Err(OpError::NothingSelected);
    }
    let t = &mesh.topology;
    let nv = mesh.vertex_count();
    let mut sel = BitSet::new(mesh.face_count());
    for &f in faces {
        sel.insert(f as usize);
    }

    // 1-2. Region boundary half-edges and connected regions.
    let mut boundary_he = Vec::new();
    let mut boundary_vert = BitSet::new(nv);
    let mut region = vec![INVALID; mesh.face_count()];
    let mut region_normal: Vec<Vec3> = Vec::new();
    let mut stack = Vec::new();
    for &f0 in faces {
        if region[f0 as usize] != INVALID {
            continue;
        }
        let r = region_normal.len() as u32;
        region_normal.push(Vec3::ZERO);
        region[f0 as usize] = r;
        stack.push(f0);
        while let Some(f) = stack.pop() {
            region_normal[r as usize] += mesh.face_area_vector(f);
            for h in t.face_halfedges(f) {
                let tf = t.face(h ^ 1);
                if tf == INVALID || !sel.get(tf as usize) {
                    boundary_he.push(h);
                    boundary_vert.insert(t.origin(h) as usize);
                    boundary_vert.insert(t.dest(h) as usize);
                } else if region[tf as usize] == INVALID {
                    region[tf as usize] = r;
                    stack.push(tf);
                }
            }
        }
    }
    let total: Vec3 = region_normal.iter().copied().sum();
    for n in &mut region_normal {
        *n = n.try_normalize().unwrap_or_else(|| total.try_normalize().unwrap_or(Vec3::Z));
    }

    // Per-vertex direction = normal of the region it belongs to.
    let mut vdir = vec![Vec3::ZERO; 0];
    let mut cap_verts = Vec::new();
    let mut in_cap = BitSet::new(nv);
    for &f in faces {
        for v in t.face_vertices(f) {
            if !in_cap.get(v as usize) {
                in_cap.insert(v as usize);
                cap_verts.push(v);
                vdir.push(region_normal[region[f as usize] as usize]);
            }
        }
    }

    let loops: Vec<(Vec<u32>, u16)> =
        faces.iter().map(|&f| (t.face_vertices(f).collect(), mesh.face_material(f))).collect();
    let sides: Vec<(u32, u32, u16)> =
        boundary_he.iter().map(|&h| (t.origin(h), t.dest(h), mesh.face_material(t.face(h)))).collect();
    let pivot = cap_verts.iter().map(|&v| mesh.position(v)).sum::<Vec3>() / cap_verts.len() as f32;

    // 3-6. Stage topology.
    let mut edit = mesh.begin_edit();
    let mut dup = vec![INVALID; nv];
    let mut driver = VertexDriver::default();
    for (i, &v) in cap_verts.iter().enumerate() {
        let p = edit.mesh().position(v);
        if boundary_vert.get(v as usize) {
            let d = edit.add_vertex(p);
            dup[v as usize] = d;
            driver.push(d, p, vdir[i]);
        } else {
            driver.push(v, p, vdir[i]);
        }
    }
    let map = |v: u32| if dup[v as usize] != INVALID { dup[v as usize] } else { v };
    for (&f, (lp, mat)) in faces.iter().zip(&loops) {
        edit.remove_face(f);
        let cap: Vec<u32> = lp.iter().map(|&v| map(v)).collect();
        edit.add_face(&cap, *mat);
    }
    for &(a, b, mat) in &sides {
        edit.add_face(&[a, b, map(b), map(a)], mat);
    }

    // 8. Validate + apply atomically.
    let patch = edit.commit()?;
    let start = patch.added_face_range().start;
    let select_faces: Vec<u32> = (start..start + faces.len() as u32).collect();
    let axis = total.try_normalize().unwrap_or(region_normal[0]);
    Ok(EditResult {
        message: format!("Extruded {} face(s), {} side face(s)", faces.len(), sides.len()),
        patch,
        select_faces,
        select_verts: Vec::new(),
        driver: Some(driver),
        axis,
        pivot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::{cube, grid};

    #[test]
    fn extrude_single_cube_face() {
        let mut m = cube(2.0);
        let r = extrude_faces(&mut m, &[1]).unwrap();
        r.driver.as_ref().unwrap().apply(&mut m, 1.0);
        let rep = m.validate().unwrap();
        assert_eq!(m.face_count(), 6 + 4);
        assert_eq!(m.vertex_count(), 8 + 4);
        assert_eq!(rep.topology.boundary_edges, 0);
        assert_eq!(rep.topology.euler_characteristic, 2);
        let cap = r.select_faces[0];
        assert!((m.face_centroid(cap).z - 2.0).abs() < 1e-5);
        assert!(m.face_normal(cap).z > 0.99);
    }

    #[test]
    fn adjacent_faces_form_one_region() {
        let mut m = grid(3, 3, 3.0);
        // Middle row of three quads.
        let r = extrude_faces(&mut m, &[3, 4, 5]).unwrap();
        m.validate().unwrap();
        // Region boundary: 8 edges (3 top, 3 bottom, 2 ends) -> 8 side faces.
        assert_eq!(m.face_count(), 9 + 8);
        // Only boundary vertices of the region are duplicated: all 8 here.
        assert_eq!(r.patch.added_positions.len(), 8);
    }

    #[test]
    fn interior_vertices_are_reused() {
        let mut m = grid(3, 3, 3.0);
        let all: Vec<u32> = (0..9).collect();
        let r = extrude_faces(&mut m, &all).unwrap();
        m.validate().unwrap();
        // 12 boundary vertices duplicated, 4 interior ones moved in place.
        assert_eq!(r.patch.added_positions.len(), 12);
        assert_eq!(r.driver.unwrap().verts.len(), 16);
    }

    #[test]
    fn undo_restores_exactly() {
        let mut m = cube(1.0);
        let orig = m.clone();
        let mut r = extrude_faces(&mut m, &[0, 2]).unwrap();
        let d = r.driver.take().unwrap();
        d.apply(&mut m, 0.5);
        d.fold_into(&mut r.patch, 0.5);
        let shaped = m.geometry.positions.clone();
        m.revert_patch(&r.patch).unwrap();
        assert_eq!(m.geometry, orig.geometry);
        assert_eq!(m.topology, orig.topology);
        m.apply_patch(&r.patch).unwrap();
        assert_eq!(m.geometry.positions, shaped);
        m.validate().unwrap();
    }
}
