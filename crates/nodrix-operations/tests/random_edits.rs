//! Randomized edit sequences with invariant checking.
//!
//! Each run applies random operations (extrude, inset, delete, merge,
//! subdivide), validates the full topology after every step, then undoes
//! every patch in reverse and requires the mesh to match the original.

use nodrix_geometry::{primitives, Mesh, MeshPatch};
use nodrix_operations::{bevel, delete, extrude, inset, loopcut, merge, mirror, subdivide};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn unit(&mut self) -> f32 {
        (self.next() % 10_000) as f32 / 10_000.0
    }
}

fn pick_faces(m: &Mesh, r: &mut Rng) -> Vec<u32> {
    let n = m.face_count();
    if n == 0 {
        return vec![];
    }
    let k = 1 + r.below(4.min(n));
    let mut f: Vec<u32> = (0..k).map(|_| r.below(n) as u32).collect();
    f.sort_unstable();
    f.dedup();
    f
}

fn live_verts(m: &Mesh) -> Vec<u32> {
    (0..m.vertex_count() as u32).filter(|&v| !m.is_deleted(v)).collect()
}

fn run(seed: u64, base: Mesh, steps: usize) {
    let mut r = Rng(seed);
    let mut m = base.clone();
    let mut patches: Vec<MeshPatch> = Vec::new();
    for step in 0..steps {
        let res = match r.below(14) {
            0..=2 => {
                let f = pick_faces(&m, &mut r);
                extrude::extrude_faces(&mut m, &f).map(|mut e| {
                    let t = r.unit() - 0.3;
                    let d = e.driver.take().unwrap();
                    d.apply(&mut m, t);
                    d.fold_into(&mut e.patch, t);
                    e
                })
            }
            3..=4 => {
                let f = pick_faces(&m, &mut r);
                inset::inset_faces(&mut m, &f).map(|mut e| {
                    let t = r.unit() * 0.1;
                    let d = e.driver.take().unwrap();
                    d.apply(&mut m, t);
                    d.fold_into(&mut e.patch, t);
                    e
                })
            }
            5 => {
                let f = pick_faces(&m, &mut r);
                delete::delete_faces(&mut m, &f)
            }
            6 => {
                let v = live_verts(&m);
                if v.is_empty() {
                    continue;
                }
                let one = v[r.below(v.len())];
                delete::delete_vertices(&mut m, &[one])
            }
            7..=8 => {
                let v = live_verts(&m);
                if v.len() < 2 {
                    continue;
                }
                let a = v[r.below(v.len())];
                let b = v[r.below(v.len())];
                if a == b {
                    continue;
                }
                merge::merge_at_center(&mut m, &[a, b])
            }
            9 if m.face_count() < 400 => subdivide::catmull_clark(&mut m),
            10 | 11 => {
                let ec = m.edge_count();
                if ec == 0 {
                    continue;
                }
                let edges: Vec<u32> = (0..1 + r.below(3)).map(|_| r.below(ec) as u32).collect();
                bevel::bevel_edges(&mut m, &edges).map(|mut e| {
                    let d = e.driver.take().unwrap();
                    let t = d.clamp(r.unit() * 0.2);
                    d.apply(&mut m, t);
                    d.fold_into(&mut e.patch, t);
                    e
                })
            }
            12 => {
                let hc = m.topology.halfedge_count();
                if hc == 0 {
                    continue;
                }
                let cuts = 1 + r.below(3) as u32;
                loopcut::loop_cut(&mut m, r.below(hc) as u32, cuts).map(|mut e| {
                    let d = e.driver.take().unwrap();
                    let t = d.clamp(r.unit());
                    d.apply(&mut m, t);
                    d.fold_into(&mut e.patch, t);
                    e
                })
            }
            13 if m.face_count() < 400 => mirror::symmetrize(&mut m, r.below(3), r.below(2) == 0),
            _ => continue,
        };
        match res {
            Ok(e) => patches.push(e.patch),
            // Rejected edits (e.g. a merge that would be non-manifold) are
            // fine; they must simply leave the mesh valid.
            Err(_) => {}
        }
        if let Err(e) = m.validate() {
            panic!("seed {seed} step {step}: invalid mesh: {e}");
        }
    }
    for (i, p) in patches.iter().enumerate().rev() {
        m.revert_patch(p).unwrap_or_else(|e| panic!("seed {seed}: undo {i} failed: {e}"));
    }
    m.validate().unwrap();
    assert_eq!(m.topology, base.topology, "seed {seed}: topology not restored");
    assert_eq!(m.geometry, base.geometry, "seed {seed}: geometry not restored");
}

#[test]
fn random_sequences_on_closed_and_open_meshes() {
    for seed in 1..=40u64 {
        run(seed * 0x9E37_79B9, primitives::cube(2.0), 30);
        run(seed * 0x85EB_CA6B + 7, primitives::grid(4, 3, 2.0), 30);
        run(seed * 0xC2B2_AE35 + 3, primitives::uv_sphere(8, 5, 1.0), 20);
    }
}
