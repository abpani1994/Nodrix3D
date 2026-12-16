//! Mirroring across a local axis plane.
//!
//! * [`symmetrize`] cuts the mesh at the plane, throws away one side and
//!   replaces it with a reflected copy of the other.
//! * [`mirror_apply`] bakes a mirror modifier: every face gets a reflected,
//!   reversed twin. Vertices on the plane are shared (and snapped exactly
//!   onto it) so the two halves weld into one surface.
//!
//! Both run as one mesh edit, so they undo in a single step.

use crate::{EditResult, OpError};
use nodrix_core::math::Vec3;
use nodrix_geometry::Mesh;
use nodrix_topology::MeshTopology;
use std::collections::{HashMap, HashSet};

pub fn reflect(p: Vec3, axis: usize) -> Vec3 {
    let mut q = p;
    q[axis] = -q[axis];
    q
}

/// Plane tolerance scaled to the mesh size.
pub fn plane_epsilon(mesh: &Mesh) -> f32 {
    match mesh.bounds() {
        Some((lo, hi)) => ((hi - lo).max_element() * 1e-4).max(1e-6),
        None => 1e-6,
    }
}

const AXES: [&str; 3] = ["X", "Y", "Z"];

/// Make the mesh symmetric: keep the side where `axis` is positive (or
/// negative when `keep_positive` is false) and mirror it onto the other.
pub fn symmetrize(mesh: &mut Mesh, axis: usize, keep_positive: bool) -> Result<EditResult, OpError> {
    run(mesh, axis, if keep_positive { 1.0 } else { -1.0 }, true)
}

/// Add a reflected copy of every face and weld it along the plane.
pub fn mirror_apply(mesh: &mut Mesh, axis: usize) -> Result<EditResult, OpError> {
    run(mesh, axis, 1.0, false)
}

fn run(mesh: &mut Mesh, axis: usize, sign: f32, clip: bool) -> Result<EditResult, OpError> {
    if axis > 2 {
        return Err(OpError::Invalid("axis must be 0, 1 or 2".into()));
    }
    if mesh.face_count() == 0 {
        return Err(OpError::Invalid("mesh has no faces".into()));
    }
    let eps = plane_epsilon(mesh);
    let side = |p: Vec3| p[axis] * sign;

    let mut edit = mesh.begin_edit();
    let m = edit.mesh();
    let t = &m.topology;
    let vc = m.vertex_count();
    let on_plane = |v: u32| side(m.position(v)).abs() <= eps;

    // Faces of the kept half, as vertex loops (clipped where they cross).
    let mut kept: Vec<(Vec<u32>, u16, bool)> = Vec::new(); // (loop, material, is new)
    let mut removed: Vec<u32> = Vec::new();
    let mut cut_vertex: HashMap<u32, u32> = HashMap::new(); // edge -> new plane vertex
    let mut new_plane: Vec<(u32, Vec3)> = Vec::new();
    for f in 0..m.face_count() as u32 {
        let vs: Vec<u32> = t.face_vertices(f).collect();
        let mat = m.face_material(f);
        if vs.iter().all(|&v| on_plane(v)) {
            removed.push(f);
            continue;
        }
        if !clip {
            kept.push((vs, mat, false));
            continue;
        }
        let neg = vs.iter().any(|&v| side(m.position(v)) < -eps);
        let pos = vs.iter().any(|&v| side(m.position(v)) > eps);
        if !neg {
            kept.push((vs, mat, false));
            continue;
        }
        removed.push(f);
        if !pos {
            continue;
        }
        let mut lp = Vec::with_capacity(vs.len() + 2);
        for h in t.face_halfedges(f) {
            let (a, b) = (t.origin(h), t.dest(h));
            let (ca, cb) = (side(m.position(a)), side(m.position(b)));
            if ca >= -eps {
                lp.push(a);
            }
            if (ca > eps && cb < -eps) || (ca < -eps && cb > eps) {
                let e = MeshTopology::edge_of(h);
                let nv = *cut_vertex.entry(e).or_insert_with(|| {
                    let s = ca / (ca - cb);
                    let mut p = m.position(a).lerp(m.position(b), s);
                    p[axis] = 0.0;
                    let id = (vc + new_plane.len()) as u32;
                    new_plane.push((id, p));
                    id
                });
                lp.push(nv);
            }
        }
        if lp.len() >= 3 {
            kept.push((lp, mat, true));
        }
    }
    let surviving = kept.len();
    if surviving == 0 {
        return Err(OpError::Invalid(format!("nothing on the kept side of the {} plane", AXES[axis])));
    }

    // Vertices of the kept half; plane vertices map to themselves.
    let mut half: Vec<u32> = Vec::new();
    let mut in_half: HashSet<u32> = HashSet::new();
    for (lp, _, _) in &kept {
        for &v in lp {
            if in_half.insert(v) {
                half.push(v);
            }
        }
    }
    half.sort_unstable();
    let plane_new: HashSet<u32> = new_plane.iter().map(|p| p.0).collect();
    let positions: HashMap<u32, Vec3> = half
        .iter()
        .map(|&v| (v, if (v as usize) < vc { m.position(v) } else { Vec3::ZERO }))
        .collect();
    let snaps: Vec<u32> = half.iter().copied().filter(|&v| (v as usize) < vc && on_plane(v)).collect();
    let mut unused: Vec<u32> = Vec::new();
    if clip {
        let mut used = vec![false; vc];
        for &v in &half {
            if (v as usize) < vc {
                used[v as usize] = true;
            }
        }
        for f in 0..m.face_count() as u32 {
            for v in t.face_vertices(f) {
                if !used[v as usize] && !unused.contains(&v) {
                    unused.push(v);
                }
            }
        }
    }

    for (id, p) in &new_plane {
        let got = edit.add_vertex(*p);
        debug_assert_eq!(got, *id);
    }
    for &v in &snaps {
        let mut p = positions[&v];
        p[axis] = 0.0;
        edit.move_vertex(v, p);
    }
    let mut mirror_of: HashMap<u32, u32> = HashMap::new();
    for &v in &half {
        if plane_new.contains(&v) || snaps.contains(&v) {
            mirror_of.insert(v, v);
        } else {
            let nv = edit.add_vertex(reflect(positions[&v], axis));
            mirror_of.insert(v, nv);
        }
    }
    for &f in &removed {
        edit.remove_face(f);
    }
    for &v in &unused {
        edit.remove_vertex(v);
    }
    for (lp, mat, is_new) in &kept {
        if *is_new {
            edit.add_face(lp, *mat);
        }
    }
    for (lp, mat, _) in &kept {
        let rev: Vec<u32> = lp.iter().rev().map(|v| mirror_of[v]).collect();
        edit.add_face(&rev, *mat);
    }
    let patch = edit.commit().map_err(|e| {
        OpError::Invalid(format!("mirror would make the mesh non-manifold ({e}); is geometry on both sides?"))
    })?;
    Ok(EditResult {
        message: if clip {
            format!("Symmetrized {} {} -> {}", AXES[axis], if sign > 0.0 { "+" } else { "-" }, if sign > 0.0 { "-" } else { "+" })
        } else {
            format!("Applied {} mirror: {} faces", AXES[axis], 2 * surviving)
        },
        patch,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::{cube, uv_sphere};

    #[test]
    fn symmetrize_off_center_cube() {
        // Shift a cube so it straddles x = 0 unevenly, then symmetrize.
        let mut m = cube(2.0);
        for v in 0..m.vertex_count() as u32 {
            let p = m.position(v) + Vec3::new(0.5, 0.0, 0.0);
            m.set_position(v, p);
        }
        let before = m.topology.face_loops();
        let r = symmetrize(&mut m, 0, true).unwrap();
        let rep = m.validate().unwrap();
        assert_eq!(rep.topology.boundary_edges, 0);
        let (lo, hi) = m.bounds().unwrap();
        assert!((lo.x + 1.5).abs() < 1e-5 && (hi.x - 1.5).abs() < 1e-5, "{lo} {hi}");
        m.revert_patch(&r.patch).unwrap();
        assert_eq!(m.topology.face_loops(), before);
    }

    #[test]
    fn symmetrize_sphere_closed() {
        let mut m = uv_sphere(12, 8, 1.0);
        symmetrize(&mut m, 1, false).unwrap();
        let rep = m.validate().unwrap();
        assert_eq!(rep.topology.boundary_edges, 0);
    }

    #[test]
    fn apply_on_half_cube() {
        // A cube with its -X face open, sitting on the plane: mirror welds it.
        let p = vec![
            Vec3::new(0.0, -1.0, -1.0),
            Vec3::new(1.0, -1.0, -1.0),
            Vec3::new(1.0, 1.0, -1.0),
            Vec3::new(0.0, 1.0, -1.0),
            Vec3::new(0.0, -1.0, 1.0),
            Vec3::new(1.0, -1.0, 1.0),
            Vec3::new(1.0, 1.0, 1.0),
            Vec3::new(0.0, 1.0, 1.0),
        ];
        let faces: Vec<Vec<u32>> =
            vec![vec![0, 3, 2, 1], vec![4, 5, 6, 7], vec![0, 1, 5, 4], vec![2, 3, 7, 6], vec![1, 2, 6, 5]];
        let mut m = Mesh::from_faces(p, &faces).unwrap();
        mirror_apply(&mut m, 0).unwrap();
        let rep = m.validate().unwrap();
        assert_eq!(rep.topology.boundary_edges, 0);
        assert_eq!(m.face_count(), 10);
        assert_eq!(m.live_vertex_count(), 12);
    }
}
