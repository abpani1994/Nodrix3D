//! Catmull-Clark subdivision (whole mesh, one level), with standard
//! boundary rules. Non-manifold vertices keep their position.

use crate::{EditResult, OpError};
use nodrix_core::math::Vec3;
use nodrix_core::INVALID;
use nodrix_geometry::{Mesh, MeshTopology};

pub fn catmull_clark(mesh: &mut Mesh) -> Result<EditResult, OpError> {
    let t = &mesh.topology;
    let (nv, ne, nf) = (mesh.vertex_count(), t.edge_count(), t.face_count());
    if nf == 0 {
        return Err(OpError::Invalid("mesh has no faces".into()));
    }
    let pos = &mesh.geometry.positions;

    let face_pt: Vec<Vec3> = (0..nf as u32).map(|f| mesh.face_centroid(f)).collect();
    let mut edge_pt = Vec::with_capacity(ne);
    let mut face_sum = vec![Vec3::ZERO; nv];
    let mut face_n = vec![0u32; nv];
    let mut mid_sum = vec![Vec3::ZERO; nv];
    let mut valence = vec![0u32; nv];
    let mut bnd_sum = vec![Vec3::ZERO; nv];
    let mut bnd_n = vec![0u32; nv];

    for e in 0..ne as u32 {
        let (a, b) = t.edge_vertices(e);
        let (fa, fb) = t.edge_faces(e);
        let (pa, pb) = (pos[a as usize], pos[b as usize]);
        let mid = (pa + pb) * 0.5;
        if fa != INVALID && fb != INVALID {
            edge_pt.push((pa + pb + face_pt[fa as usize] + face_pt[fb as usize]) * 0.25);
        } else {
            edge_pt.push(mid);
            bnd_sum[a as usize] += pb;
            bnd_sum[b as usize] += pa;
            bnd_n[a as usize] += 1;
            bnd_n[b as usize] += 1;
        }
        for v in [a, b] {
            mid_sum[v as usize] += mid;
            valence[v as usize] += 1;
        }
    }
    for f in 0..nf as u32 {
        for v in t.face_vertices(f) {
            face_sum[v as usize] += face_pt[f as usize];
            face_n[v as usize] += 1;
        }
    }

    let mut moves = Vec::new();
    for v in 0..nv {
        if valence[v] == 0 {
            continue;
        }
        let p = pos[v];
        let np = match bnd_n[v] {
            0 => {
                let n = valence[v] as f32;
                let q = face_sum[v] / face_n[v] as f32;
                let r = mid_sum[v] / n;
                (q + 2.0 * r + (n - 3.0) * p) / n
            }
            2 => 0.75 * p + 0.125 * bnd_sum[v],
            _ => p,
        };
        moves.push((v as u32, np));
    }

    let mut quads: Vec<([u32; 4], u16)> = Vec::with_capacity(t.halfedge_count());
    for f in 0..nf as u32 {
        let hs: Vec<u32> = t.face_halfedges(f).collect();
        let k = hs.len();
        let fp = (nv + ne) as u32 + f;
        for i in 0..k {
            let h = hs[i];
            let hp = hs[(i + k - 1) % k];
            let ep = nv as u32 + MeshTopology::edge_of(h);
            let epp = nv as u32 + MeshTopology::edge_of(hp);
            quads.push(([t.origin(h), ep, fp, epp], mesh.face_material(f)));
        }
    }

    let mut edit = mesh.begin_edit();
    for f in 0..nf as u32 {
        edit.remove_face(f);
    }
    for p in edge_pt.into_iter().chain(face_pt) {
        edit.add_vertex(p);
    }
    for (q, m) in &quads {
        edit.add_face(q, *m);
    }
    for (v, p) in moves {
        edit.move_vertex(v, p);
    }
    let patch = edit.commit()?;
    Ok(EditResult { message: format!("Subdivided into {} quads", quads.len()), patch, ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::{cube, grid};

    #[test]
    fn cube_subdivision_counts() {
        let mut m = cube(2.0);
        catmull_clark(&mut m).unwrap();
        let r = m.validate().unwrap();
        assert_eq!(m.face_count(), 24);
        assert_eq!(r.topology.used_vertices, 8 + 12 + 6);
        assert_eq!(r.topology.euler_characteristic, 2);
        // Corners pull inward: original corner (1,1,1) -> 5/9 of the way.
        let c = m.position(7);
        assert!((c.x - 5.0 / 9.0).abs() < 1e-5, "{c}");
    }

    #[test]
    fn open_grid_keeps_boundary() {
        let mut m = grid(2, 2, 2.0);
        catmull_clark(&mut m).unwrap();
        let r = m.validate().unwrap();
        assert_eq!(m.face_count(), 16);
        assert_eq!(r.topology.boundary_loops, 1);
        // Boundary corners keep their x/y extent on the boundary edges.
        let (lo, hi) = m.bounds().unwrap();
        assert!(lo.x < -0.7 && hi.x > 0.7);
    }
}

#[cfg(test)]
mod color_tests {
    use super::*;
    use nodrix_geometry::primitives;

    #[test]
    fn vertex_colors_follow_subdivision_and_undo() {
        let mut m = primitives::cube(2.0);
        m.attributes.colors = Some(vec![[200, 10, 10, 255]; 8]);
        let r = catmull_clark(&mut m).unwrap();
        let c = m.attributes.colors.as_ref().unwrap();
        assert_eq!(c.len(), m.vertex_count());
        // Every new vertex took the (uniform) colour of its neighbours.
        assert!(c.iter().all(|&x| x == [200, 10, 10, 255]));
        m.revert_patch(&r.patch).unwrap();
        assert_eq!(m.attributes.colors.as_ref().unwrap().len(), 8);
        m.apply_patch(&r.patch).unwrap();
        assert_eq!(m.attributes.colors.as_ref().unwrap().len(), m.vertex_count());
    }
}
