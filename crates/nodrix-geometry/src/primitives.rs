//! Primitive generators. Z is up; every face is counter-clockwise seen from
//! outside, so face normals point outward.

use crate::Mesh;
use nodrix_core::math::Vec3;
use std::f32::consts::{PI, TAU};

pub fn cube(size: f32) -> Mesh {
    let h = size * 0.5;
    // Vertex index bits: x = bit 0, y = bit 1, z = bit 2.
    let p: Vec<Vec3> = (0..8)
        .map(|i| {
            Vec3::new(
                if i & 1 != 0 { h } else { -h },
                if i & 2 != 0 { h } else { -h },
                if i & 4 != 0 { h } else { -h },
            )
        })
        .collect();
    let faces: [[u32; 4]; 6] = [
        [0, 2, 3, 1], // -Z
        [4, 5, 7, 6], // +Z
        [0, 1, 5, 4], // -Y
        [3, 2, 6, 7], // +Y
        [2, 0, 4, 6], // -X
        [1, 3, 7, 5], // +X
    ];
    Mesh::from_faces(p, &faces).expect("cube")
}

pub fn plane(size: f32) -> Mesh {
    grid(1, 1, size)
}

/// `nx * ny` quads on the XY plane, centred at the origin.
pub fn grid(nx: u32, ny: u32, size: f32) -> Mesh {
    let nx = nx.max(1);
    let ny = ny.max(1);
    let h = size * 0.5;
    let mut p = Vec::with_capacity(((nx + 1) * (ny + 1)) as usize);
    for j in 0..=ny {
        for i in 0..=nx {
            p.push(Vec3::new(-h + size * i as f32 / nx as f32, -h + size * j as f32 / ny as f32, 0.0));
        }
    }
    let v = |i: u32, j: u32| j * (nx + 1) + i;
    let mut sizes = Vec::with_capacity((nx * ny) as usize);
    let mut corners = Vec::with_capacity((nx * ny * 4) as usize);
    for j in 0..ny {
        for i in 0..nx {
            sizes.push(4);
            corners.extend_from_slice(&[v(i, j), v(i + 1, j), v(i + 1, j + 1), v(i, j + 1)]);
        }
    }
    Mesh::from_polygons(p, &sizes, &corners).expect("grid")
}

/// UV sphere: quads between rings, triangle fans at the poles.
pub fn uv_sphere(segments: u32, rings: u32, radius: f32) -> Mesh {
    let s = segments.max(3);
    let r = rings.max(2);
    let mut p = vec![Vec3::new(0.0, 0.0, radius)];
    for k in 1..r {
        let t = PI * k as f32 / r as f32;
        for i in 0..s {
            let ph = TAU * i as f32 / s as f32;
            p.push(Vec3::new(t.sin() * ph.cos(), t.sin() * ph.sin(), t.cos()) * radius);
        }
    }
    let bottom = p.len() as u32;
    p.push(Vec3::new(0.0, 0.0, -radius));
    let ring = |k: u32, i: u32| 1 + (k - 1) * s + (i % s);
    let mut faces: Vec<Vec<u32>> = Vec::new();
    for i in 0..s {
        faces.push(vec![0, ring(1, i), ring(1, i + 1)]);
    }
    for k in 1..r - 1 {
        for i in 0..s {
            faces.push(vec![ring(k, i), ring(k + 1, i), ring(k + 1, i + 1), ring(k, i + 1)]);
        }
    }
    for i in 0..s {
        faces.push(vec![bottom, ring(r - 1, i + 1), ring(r - 1, i)]);
    }
    Mesh::from_faces(p, &faces).expect("uv sphere")
}

/// Cylinder along Z with n-gon caps.
pub fn cylinder(segments: u32, radius: f32, depth: f32) -> Mesh {
    let s = segments.max(3);
    let h = depth * 0.5;
    let mut p = Vec::with_capacity(2 * s as usize);
    for z in [-h, h] {
        for i in 0..s {
            let a = TAU * i as f32 / s as f32;
            p.push(Vec3::new(a.cos() * radius, a.sin() * radius, z));
        }
    }
    let b = |i: u32| i % s;
    let t = |i: u32| s + (i % s);
    let mut faces: Vec<Vec<u32>> = (0..s).map(|i| vec![b(i), b(i + 1), t(i + 1), t(i)]).collect();
    faces.push((0..s).map(t).collect());
    faces.push((0..s).rev().map(b).collect());
    Mesh::from_faces(p, &faces).expect("cylinder")
}

/// Torus around Z. Useful as a closed genus-1 test mesh (Euler 0).
pub fn torus(major_segments: u32, minor_segments: u32, major_radius: f32, minor_radius: f32) -> Mesh {
    let m = major_segments.max(3);
    let n = minor_segments.max(3);
    let mut p = Vec::with_capacity((m * n) as usize);
    for i in 0..m {
        let u = TAU * i as f32 / m as f32;
        for j in 0..n {
            let v = TAU * j as f32 / n as f32;
            let r = major_radius + minor_radius * v.cos();
            p.push(Vec3::new(r * u.cos(), r * u.sin(), minor_radius * v.sin()));
        }
    }
    let idx = |i: u32, j: u32| (i % m) * n + (j % n);
    let mut faces = Vec::with_capacity((m * n) as usize);
    for i in 0..m {
        for j in 0..n {
            faces.push([idx(i, j), idx(i + 1, j), idx(i + 1, j + 1), idx(i, j + 1)]);
        }
    }
    Mesh::from_faces(p, &faces).expect("torus")
}

#[cfg(test)]
mod tests {
    #[test]
    fn torus_is_genus_one() {
        let t = super::torus(12, 8, 1.0, 0.3);
        let r = t.validate().unwrap();
        assert_eq!(r.topology.euler_characteristic, 0);
        assert_eq!(r.topology.boundary_edges, 0);
        // Outward: normal points away from the tube centre circle.
        for f in 0..t.face_count() as u32 {
            let c = t.face_centroid(f);
            let ring = nodrix_core::math::Vec3::new(c.x, c.y, 0.0).normalize() * 1.0;
            assert!(t.face_normal(f).dot(c - ring) > 0.0, "face {f}");
        }
    }
}
