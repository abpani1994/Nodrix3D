//! Wavefront OBJ.
//!
//! Import reads `v`, `f` (all index forms, negative indices) and splits
//! objects on `o`/`g`. Texture coordinates and normals are ignored in this
//! release (UV editing is a later milestone).
//!
//! Non-manifold input is detected, not silently forced: faces that would
//! break the half-edge invariants are first retried with flipped winding,
//! then skipped, and the import report says exactly how many.

use crate::IoError;
use nodrix_core::math::{Mat4, Vec3};
use nodrix_core::INVALID;
use nodrix_geometry::Mesh;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

#[derive(Debug, Default, Clone)]
pub struct ImportReport {
    pub objects: usize,
    pub faces: usize,
    pub flipped_faces: usize,
    pub skipped_faces: usize,
    pub degenerate_faces: usize,
}

impl ImportReport {
    pub fn summary(&self) -> String {
        let mut s = format!("{} object(s), {} face(s)", self.objects, self.faces);
        if self.flipped_faces > 0 {
            let _ = write!(s, ", {} flipped to fix winding", self.flipped_faces);
        }
        if self.skipped_faces > 0 {
            let _ = write!(s, ", {} non-manifold face(s) skipped", self.skipped_faces);
        }
        if self.degenerate_faces > 0 {
            let _ = write!(s, ", {} degenerate face(s) skipped", self.degenerate_faces);
        }
        s
    }
}

pub struct ImportedObject {
    pub name: String,
    pub mesh: Mesh,
}

struct Group {
    name: String,
    faces: Vec<Vec<u32>>,
}

pub fn import_obj(text: &str) -> Result<(Vec<ImportedObject>, ImportReport), IoError> {
    let mut positions: Vec<Vec3> = Vec::new();
    // "v x y z r g b" vertex colours (common OBJ extension), 0..1 floats.
    let mut colors: Vec<[u8; 4]> = Vec::new();
    let mut has_color = false;
    let mut groups = vec![Group { name: "Object".into(), faces: Vec::new() }];
    let mut report = ImportReport::default();

    for (ln, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let mut it = line.split_whitespace();
        let Some(tag) = it.next() else { continue };
        let perr = |msg: &str| IoError::Parse { line: ln + 1, msg: msg.to_string() };
        match tag {
            "v" => {
                let mut c = [0.0f32; 3];
                for x in &mut c {
                    *x = it.next().ok_or_else(|| perr("vertex needs 3 coordinates"))?.parse().map_err(|_| perr("bad number"))?;
                }
                positions.push(Vec3::from(c));
                let rgb: Vec<f32> = it.take(3).filter_map(|x| x.parse().ok()).collect();
                if rgb.len() == 3 {
                    has_color = true;
                    let q = |x: f32| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    colors.push([q(rgb[0]), q(rgb[1]), q(rgb[2]), 255]);
                } else {
                    colors.push([204, 204, 204, 255]);
                }
            }
            "f" => {
                let mut face = Vec::new();
                for tok in it {
                    let idx: i64 = tok.split('/').next().unwrap_or("").parse().map_err(|_| perr("bad face index"))?;
                    let n = positions.len() as i64;
                    let abs = if idx < 0 { n + idx } else { idx - 1 };
                    if abs < 0 || abs >= n {
                        return Err(perr("face index out of range"));
                    }
                    face.push(abs as u32);
                }
                if face.len() >= 3 {
                    groups.last_mut().unwrap().faces.push(face);
                } else {
                    report.degenerate_faces += 1;
                }
            }
            "o" | "g" => {
                let name = it.collect::<Vec<_>>().join(" ");
                let last = groups.last_mut().unwrap();
                if last.faces.is_empty() {
                    if !name.is_empty() {
                        last.name = name;
                    }
                } else {
                    groups.push(Group { name: if name.is_empty() { "Object".into() } else { name }, faces: Vec::new() });
                }
            }
            _ => {}
        }
    }

    // A file with vertices but no faces still imports as a point cloud.
    let mut out = Vec::new();
    for g in groups.into_iter().filter(|g| !g.faces.is_empty() || positions.is_empty()) {
        let mut remap: HashMap<u32, u32> = HashMap::new();
        let mut local_pos = Vec::new();
        let mut local_col = Vec::new();
        let mut faces: Vec<Vec<u32>> = Vec::with_capacity(g.faces.len());
        for f in &g.faces {
            let lf: Vec<u32> = f
                .iter()
                .map(|&v| {
                    *remap.entry(v).or_insert_with(|| {
                        local_pos.push(positions[v as usize]);
                        local_col.push(colors[v as usize]);
                        local_pos.len() as u32 - 1
                    })
                })
                .collect();
            faces.push(lf);
        }
        let mut mesh = build_repairing(local_pos, faces, &mut report);
        if has_color {
            mesh.attributes.colors = Some(local_col);
        }
        report.faces += mesh.face_count();
        report.objects += 1;
        out.push(ImportedObject { name: g.name, mesh });
    }
    if out.is_empty() && !positions.is_empty() {
        let mesh = Mesh::from_polygons(positions, &[], &[])?;
        report.objects = 1;
        out.push(ImportedObject { name: "Points".into(), mesh });
    }
    Ok((out, report))
}

fn clean_loop(f: &[u32]) -> Option<Vec<u32>> {
    let mut lp = f.to_vec();
    lp.dedup();
    while lp.len() > 1 && lp.first() == lp.last() {
        lp.pop();
    }
    let unique: HashSet<u32> = lp.iter().copied().collect();
    (lp.len() >= 3 && unique.len() == lp.len()).then_some(lp)
}

/// Fast path: build directly. Slow path: add faces one at a time, keeping
/// each edge at <= 2 faces with consistent winding.
fn build_repairing(positions: Vec<Vec3>, faces: Vec<Vec<u32>>, report: &mut ImportReport) -> Mesh {
    if let Ok(m) = Mesh::from_faces(positions.clone(), &faces) {
        return m;
    }
    let mut directed: HashSet<(u32, u32)> = HashSet::new();
    let mut undirected: HashMap<(u32, u32), u8> = HashMap::new();
    let key = |a: u32, b: u32| if a < b { (a, b) } else { (b, a) };
    let fits = |lp: &[u32], d: &HashSet<(u32, u32)>, u: &HashMap<(u32, u32), u8>| {
        (0..lp.len()).all(|i| {
            let (a, b) = (lp[i], lp[(i + 1) % lp.len()]);
            !d.contains(&(a, b)) && u.get(&key(a, b)).copied().unwrap_or(0) < 2
        })
    };
    let mut kept = Vec::with_capacity(faces.len());
    for f in faces {
        let Some(lp) = clean_loop(&f) else {
            report.degenerate_faces += 1;
            continue;
        };
        let chosen = if fits(&lp, &directed, &undirected) {
            Some(lp)
        } else {
            let rev: Vec<u32> = lp.iter().rev().copied().collect();
            if fits(&rev, &directed, &undirected) {
                report.flipped_faces += 1;
                Some(rev)
            } else {
                None
            }
        };
        match chosen {
            Some(lp) => {
                for i in 0..lp.len() {
                    let (a, b) = (lp[i], lp[(i + 1) % lp.len()]);
                    directed.insert((a, b));
                    *undirected.entry(key(a, b)).or_insert(0) += 1;
                }
                kept.push(lp);
            }
            None => report.skipped_faces += 1,
        }
    }
    Mesh::from_faces(positions, &kept).expect("repaired face set is manifold")
}

/// Export meshes (deleted vertices dropped) with optional world matrices.
/// One object to write: its (already evaluated) mesh, world matrix,
/// material name and whether it should be shaded smooth.
pub struct ExportItem<'a> {
    pub name: &'a str,
    pub mesh: &'a Mesh,
    pub matrix: Mat4,
    pub material: Option<&'a str>,
    pub smooth: bool,
}

/// Plain geometry export (no materials, flat shading flags).
pub fn export_obj(objects: &[(&str, &Mesh, Mat4)]) -> String {
    let items: Vec<ExportItem> = objects
        .iter()
        .map(|&(name, mesh, matrix)| ExportItem { name, mesh, matrix, material: None, smooth: false })
        .collect();
    export_obj_items(&items, None)
}

/// Names in OBJ/MTL statements must not contain spaces.
pub fn obj_name(name: &str) -> String {
    let n: String = name.trim().chars().map(|c| if c.is_whitespace() { '_' } else { c }).collect();
    if n.is_empty() { "unnamed".into() } else { n }
}

/// OBJ text for `items`. With `mtllib`, faces reference materials by name
/// (`usemtl`) from that library file, written by [`export_mtl`].
pub fn export_obj_items(items: &[ExportItem], mtllib: Option<&str>) -> String {
    let mut s = String::from("# Exported by Nodrix\n");
    if let Some(lib) = mtllib {
        let _ = writeln!(s, "mtllib {lib}");
    }
    let mut base = 1u64;
    for it in items {
        let mesh = it.mesh;
        let m = it.matrix;
        let _ = writeln!(s, "o {}", it.name);
        let mut remap = vec![INVALID; mesh.vertex_count()];
        let mut n = 0u32;
        for v in 0..mesh.vertex_count() as u32 {
            if mesh.is_deleted(v) {
                continue;
            }
            let p = m.transform_point3(mesh.position(v));
            match &mesh.attributes.colors {
                Some(c) => {
                    let c = c[v as usize].map(|x| x as f32 / 255.0);
                    let _ = writeln!(s, "v {} {} {} {:.4} {:.4} {:.4}", p.x, p.y, p.z, c[0], c[1], c[2]);
                }
                None => {
                    let _ = writeln!(s, "v {} {} {}", p.x, p.y, p.z);
                }
            }
            remap[v as usize] = n;
            n += 1;
        }
        if mtllib.is_some() {
            if let Some(mat) = it.material {
                let _ = writeln!(s, "usemtl {}", obj_name(mat));
            }
        }
        let _ = writeln!(s, "s {}", if it.smooth { "1" } else { "off" });
        // A mirroring matrix would turn faces inside out: keep them facing out.
        let flip = m.determinant() < 0.0;
        for f in 0..mesh.face_count() as u32 {
            s.push('f');
            let mut vs: Vec<u32> = mesh.topology.face_vertices(f).collect();
            if flip {
                vs.reverse();
            }
            for v in vs {
                let _ = write!(s, " {}", base + remap[v as usize] as u64);
            }
            s.push('\n');
        }
        base += n as u64;
    }
    s
}

/// MTL library for the scene's materials (PBR values as `Pm`/`Pr`, which
/// modern OBJ importers read, plus classic `Kd`/`Ks`/`Ns`).
pub fn export_mtl(materials: &[nodrix_scene::Material]) -> String {
    let mut s = String::from("# Exported by Nodrix\n");
    for m in materials {
        let [r, g, b, a] = m.base_color;
        let spec = 0.04 + (1.0 - 0.04) * m.metallic;
        let shine = ((1.0 - m.roughness).clamp(0.0, 1.0)).powi(2) * 1000.0;
        let _ = writeln!(s, "\nnewmtl {}", obj_name(&m.name));
        let _ = writeln!(s, "Kd {r:.4} {g:.4} {b:.4}");
        let _ = writeln!(s, "Ks {:.4} {:.4} {:.4}", spec * (r * m.metallic + 1.0 - m.metallic), spec * (g * m.metallic + 1.0 - m.metallic), spec * (b * m.metallic + 1.0 - m.metallic));
        let _ = writeln!(s, "Ns {shine:.1}");
        let _ = writeln!(s, "Pm {:.4}", m.metallic);
        let _ = writeln!(s, "Pr {:.4}", m.roughness);
        let _ = writeln!(s, "d {a:.4}");
        let _ = writeln!(s, "illum 2");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::cube;

    #[test]
    fn materials_and_mirror_matrix() {
        let m = cube(2.0);
        let mirror = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        let items = [ExportItem { name: "Cube", mesh: &m, matrix: mirror, material: Some("Black chrome"), smooth: true }];
        let text = export_obj_items(&items, Some("scene.mtl"));
        assert!(text.contains("mtllib scene.mtl"));
        assert!(text.contains("usemtl Black_chrome"));
        assert!(text.contains("s 1"));
        // Mirrored faces are rewound, so the cube still imports closed.
        let (objs, rep) = import_obj(&text).unwrap();
        assert_eq!(objs.len(), 1);
        assert_eq!(rep.skipped_faces, 0);
        let mtl = export_mtl(&[nodrix_scene::Material { name: "Black chrome".into(), base_color: [0.2, 0.2, 0.2, 1.0], metallic: 1.0, roughness: 0.03 }]);
        assert!(mtl.contains("newmtl Black_chrome") && mtl.contains("Pm 1.0000") && mtl.contains("Pr 0.0300"));
    }

    #[test]
    fn roundtrip() {
        let m = cube(2.0);
        let text = export_obj(&[("Cube", &m, Mat4::IDENTITY)]);
        let (objs, rep) = import_obj(&text).unwrap();
        assert_eq!(objs.len(), 1);
        assert_eq!(objs[0].name, "Cube");
        assert_eq!(objs[0].mesh.face_count(), 6);
        assert_eq!(rep.skipped_faces + rep.flipped_faces, 0);
        objs[0].mesh.validate().unwrap();
    }

    #[test]
    fn index_forms_and_groups() {
        let text = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\no A\nf 1/1/1 2/2/2 3/3/3\ng B\nf -4//1 -2//1 -1//1\n";
        let (objs, _) = import_obj(text).unwrap();
        assert_eq!(objs.len(), 2);
        assert_eq!(objs[1].name, "B");
        assert_eq!(objs[1].mesh.vertex_count(), 3);
    }

    #[test]
    fn repairs_flipped_and_nonmanifold() {
        // Second triangle has flipped winding; third makes edge 0-1 have 3 faces.
        let text = "v 0 0 0\nv 1 0 0\nv 0 1 0\nv 0 -1 0\nv 0 0 1\nf 1 2 3\nf 1 2 4\nf 1 5 2\nf 1 1 2\n";
        let (objs, rep) = import_obj(text).unwrap();
        let m = &objs[0].mesh;
        m.validate().unwrap();
        assert_eq!(rep.flipped_faces, 1);
        assert_eq!(rep.skipped_faces, 1);
        assert_eq!(rep.degenerate_faces, 1);
        assert_eq!(m.face_count(), 2);
    }
}
