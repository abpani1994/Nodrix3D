//! Individual face inset with uniform edge offset.
//!
//! Each corner moves inward along the bisector of its two edge normals,
//! scaled so both adjacent edges move by exactly the inset thickness
//! (miter). Very sharp corners are clamped to avoid spikes.

use crate::{EditResult, OpError, VertexDriver};
use nodrix_core::math::Vec3;
use nodrix_geometry::Mesh;

pub fn inset_faces(mesh: &mut Mesh, faces: &[u32]) -> Result<EditResult, OpError> {
    if faces.is_empty() {
        return Err(OpError::NothingSelected);
    }
    struct Plan {
        face: u32,
        verts: Vec<u32>,
        dirs: Vec<Vec3>,
        mat: u16,
    }
    let mut plans = Vec::with_capacity(faces.len());
    let mut pivot = Vec3::ZERO;
    let mut axis = Vec3::ZERO;
    for &f in faces {
        let verts: Vec<u32> = mesh.topology.face_vertices(f).collect();
        let p: Vec<Vec3> = verts.iter().map(|&v| mesh.position(v)).collect();
        let n = mesh.face_normal(f);
        let k = p.len();
        let mut dirs = Vec::with_capacity(k);
        for i in 0..k {
            let prev = p[(i + k - 1) % k];
            let next = p[(i + 1) % k];
            let e1 = (p[i] - prev).normalize_or_zero();
            let e2 = (next - p[i]).normalize_or_zero();
            let in1 = n.cross(e1);
            let in2 = n.cross(e2);
            let m = (in1 + in2).try_normalize().unwrap_or(in1);
            let cos = m.dot(in1).max(0.25);
            dirs.push(m / cos);
        }
        pivot += mesh.face_centroid(f);
        axis += mesh.face_area_vector(f);
        plans.push(Plan { face: f, verts, dirs, mat: mesh.face_material(f) });
    }

    let mut edit = mesh.begin_edit();
    let mut driver = VertexDriver::default();
    let mut inner_local = Vec::with_capacity(plans.len());
    for plan in &plans {
        let k = plan.verts.len();
        let inner: Vec<u32> = (0..k)
            .map(|i| {
                let base = edit.mesh().position(plan.verts[i]);
                let nv = edit.add_vertex(base);
                driver.push(nv, base, plan.dirs[i]);
                nv
            })
            .collect();
        edit.remove_face(plan.face);
        inner_local.push(edit.added_face_count() as u32);
        edit.add_face(&inner, plan.mat);
        for i in 0..k {
            let j = (i + 1) % k;
            edit.add_face(&[plan.verts[i], plan.verts[j], inner[j], inner[i]], plan.mat);
        }
    }
    let patch = edit.commit()?;
    let start = patch.added_face_range().start;
    Ok(EditResult {
        message: format!("Inset {} face(s)", faces.len()),
        select_faces: inner_local.iter().map(|i| start + i).collect(),
        select_verts: Vec::new(),
        driver: Some(driver),
        axis: axis.normalize_or(Vec3::Z),
        pivot: pivot / faces.len() as f32,
        patch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::{cube, cylinder};

    #[test]
    fn inset_cube_top() {
        let mut m = cube(2.0);
        let r = inset_faces(&mut m, &[1]).unwrap();
        r.driver.as_ref().unwrap().apply(&mut m, 0.25);
        let rep = m.validate().unwrap();
        assert_eq!(m.face_count(), 6 - 1 + 5);
        assert_eq!(rep.topology.boundary_edges, 0);
        let inner = r.select_faces[0];
        // Inner face is a 1.5 x 1.5 square at z = 1.
        let a = m.face_area_vector(inner).length() * 0.5;
        assert!((a - 2.25).abs() < 1e-4, "area {a}");
        assert!(m.face_normal(inner).z > 0.99);
    }

    #[test]
    fn inset_ngon_cap() {
        let mut m = cylinder(10, 1.0, 1.0);
        let cap = m.face_count() as u32 - 2;
        let r = inset_faces(&mut m, &[cap]).unwrap();
        r.driver.as_ref().unwrap().apply(&mut m, 0.1);
        m.validate().unwrap();
        assert_eq!(m.topology.face_degree(r.select_faces[0]), 10);
    }
}
