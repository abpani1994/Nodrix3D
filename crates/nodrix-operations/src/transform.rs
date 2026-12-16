//! Vertex transforms recorded as position deltas (only changed vertices are
//! stored: moving 10k vertices of a 1M mesh stores 10k entries).

use nodrix_core::math::{Mat4, Vec3};
use nodrix_geometry::Mesh;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PositionDelta {
    pub indices: Vec<u32>,
    pub old: Vec<Vec3>,
    pub new: Vec<Vec3>,
}

impl PositionDelta {
    /// Capture current positions of `indices` as both old and new.
    pub fn capture(mesh: &Mesh, indices: Vec<u32>) -> Self {
        let old: Vec<Vec3> = indices.iter().map(|&v| mesh.position(v)).collect();
        Self { new: old.clone(), old, indices }
    }

    /// Store the mesh's current positions as the "new" side.
    pub fn record_new(&mut self, mesh: &Mesh) {
        for (i, &v) in self.indices.iter().enumerate() {
            self.new[i] = mesh.position(v);
        }
    }

    pub fn apply_new(&self, mesh: &mut Mesh) {
        write(mesh, &self.indices, &self.new);
    }

    pub fn apply_old(&self, mesh: &mut Mesh) {
        write(mesh, &self.indices, &self.old);
    }

    pub fn is_noop(&self) -> bool {
        self.old == self.new
    }

    pub fn size_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.indices.capacity() * 4 + (self.old.capacity() + self.new.capacity()) * 12
    }

    /// Set positions to `f(original)` for every captured vertex.
    pub fn map_from_old(&self, mesh: &mut Mesh, f: impl Fn(Vec3) -> Vec3) {
        let mapped: Vec<Vec3> = self.old.iter().map(|&p| f(p)).collect();
        write(mesh, &self.indices, &mapped);
    }

    pub fn transform_from_old(&self, mesh: &mut Mesh, m: Mat4) {
        self.map_from_old(mesh, |p| m.transform_point3(p));
    }

    /// Proportional editing: each vertex moves `weight` of the way toward
    /// its fully transformed position (weight 1 = selected, 0 = untouched).
    pub fn transform_weighted(&self, mesh: &mut Mesh, m: Mat4, weights: &[f32]) {
        let mapped: Vec<Vec3> =
            self.old.iter().zip(weights).map(|(&p, &w)| if w > 0.0 { p.lerp(m.transform_point3(p), w) } else { p }).collect();
        write(mesh, &self.indices, &mapped);
    }

    /// Drop entries whose position did not change (proportional edits
    /// capture every vertex in reach but usually move only some).
    pub fn prune(&mut self) {
        let keep: Vec<usize> = (0..self.indices.len()).filter(|&i| self.old[i] != self.new[i]).collect();
        self.indices = keep.iter().map(|&i| self.indices[i]).collect();
        self.old = keep.iter().map(|&i| self.old[i]).collect();
        self.new = keep.iter().map(|&i| self.new[i]).collect();
    }
}

/// Smooth falloff used by proportional editing: 1 at distance 0, 0 at
/// `radius`, with zero slope at both ends.
pub fn falloff(distance: f32, radius: f32) -> f32 {
    if distance <= 0.0 {
        1.0
    } else if distance >= radius {
        0.0
    } else {
        let t = 1.0 - distance / radius;
        t * t * (3.0 - 2.0 * t)
    }
}

/// For every live vertex of `mesh`, the distance (after `to_world`) to the
/// nearest of `selected`. Selected vertices get 0. Uses a uniform grid so
/// large meshes stay fast.
pub fn distances_to_selection(mesh: &Mesh, selected: &[u32], to_world: Mat4, max_distance: f32) -> Vec<(u32, f32)> {
    use std::collections::HashMap;
    let sel_pos: Vec<Vec3> = selected.iter().map(|&v| to_world.transform_point3(mesh.position(v))).collect();
    let cell = max_distance.max(1e-6);
    let key = |p: Vec3| ((p.x / cell).floor() as i32, (p.y / cell).floor() as i32, (p.z / cell).floor() as i32);
    let mut grid: HashMap<(i32, i32, i32), Vec<Vec3>> = HashMap::new();
    for &p in &sel_pos {
        grid.entry(key(p)).or_default().push(p);
    }
    let mut is_sel = vec![false; mesh.vertex_count()];
    for &v in selected {
        is_sel[v as usize] = true;
    }
    let mut out = Vec::new();
    for v in 0..mesh.vertex_count() as u32 {
        if mesh.is_deleted(v) {
            continue;
        }
        if is_sel[v as usize] {
            out.push((v, 0.0));
            continue;
        }
        let p = to_world.transform_point3(mesh.position(v));
        let (cx, cy, cz) = key(p);
        let mut best = f32::INFINITY;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(list) = grid.get(&(cx + dx, cy + dy, cz + dz)) {
                        for q in list {
                            best = best.min(p.distance(*q));
                        }
                    }
                }
            }
        }
        if best < max_distance {
            out.push((v, best));
        }
    }
    out
}

#[cfg(test)]
mod proportional_tests {
    use super::*;
    use nodrix_geometry::primitives;

    #[test]
    fn falloff_shape() {
        assert_eq!(falloff(0.0, 1.0), 1.0);
        assert_eq!(falloff(1.0, 1.0), 0.0);
        assert!((falloff(0.5, 1.0) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn weighted_move_and_prune() {
        let mut m = primitives::grid(10, 1, 10.0);
        let sel = vec![0u32];
        let d = distances_to_selection(&m, &sel, Mat4::IDENTITY, 3.0);
        // Vertex 0 at x=-5; reach 3 covers x in [-5, -2) on both rows.
        assert!(d.iter().all(|&(_, dist)| dist < 3.0));
        let (idx, dist): (Vec<u32>, Vec<f32>) = d.into_iter().unzip();
        let w: Vec<f32> = dist.iter().map(|&x| falloff(x, 3.0)).collect();
        let mut delta = PositionDelta::capture(&m, idx);
        delta.transform_weighted(&mut m, Mat4::from_translation(Vec3::Z), &w);
        assert_eq!(m.position(0).z, 1.0);
        assert!(m.position(1).z > 0.0 && m.position(1).z < 1.0);
        assert_eq!(m.position(5).z, 0.0);
        delta.record_new(&m);
        let before = delta.indices.len();
        delta.prune();
        assert!(delta.indices.len() <= before && delta.indices.contains(&0));
    }
}

fn write(mesh: &mut Mesh, indices: &[u32], pos: &[Vec3]) {
    if indices.is_empty() {
        return;
    }
    let (mut lo, mut hi) = (u32::MAX, 0);
    for (&v, &p) in indices.iter().zip(pos) {
        mesh.geometry.positions[v as usize] = p;
        lo = lo.min(v);
        hi = hi.max(v);
    }
    mesh.mark_positions_dirty(lo, hi);
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::cube;

    #[test]
    fn delta_roundtrip() {
        let mut m = cube(2.0);
        let mut d = PositionDelta::capture(&m, vec![1, 5]);
        d.transform_from_old(&mut m, Mat4::from_translation(Vec3::X));
        d.record_new(&m);
        assert_eq!(m.position(1).x, 2.0);
        d.apply_old(&mut m);
        assert_eq!(m.position(1).x, 1.0);
        d.apply_new(&mut m);
        assert_eq!(m.position(5).x, 2.0);
        assert!(m.peek_dirty().positions == Some((1, 5)));
    }
}
