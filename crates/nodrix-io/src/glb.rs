//! glTF 2.0 binary (`.glb`) export.
//!
//! One file with everything inside: a JSON chunk describing nodes, meshes
//! and PBR materials, and a binary chunk with the vertex data. This is the
//! format game engines, web viewers (three.js, `<model-viewer>`), AR viewers
//! and most 3D apps read directly.
//!
//! * Geometry is triangulated (concave polygons are handled by the same
//!   triangulator the viewport uses) and written in world space.
//! * Nodrix is Z-up, glTF is Y-up: positions and normals are converted
//!   with (x, y, z) -> (x, z, -y), so models stand upright on import.
//! * Smooth objects share vertices and get averaged normals; flat objects
//!   get one vertex per face corner with the face normal, so they stay
//!   faceted in every viewer.
//! * Materials become `pbrMetallicRoughness` with base colour, metallic and
//!   roughness. Colours are already linear, as glTF expects.
//! * A mirroring object matrix would turn triangles inside out, so their
//!   winding is reversed.

use nodrix_core::math::{Mat4, Vec3};
use nodrix_geometry::{triangulate, Mesh};
use nodrix_scene::Material;
use std::fmt::Write as _;

/// One object to export.
pub struct GlbItem<'a> {
    pub name: &'a str,
    pub mesh: &'a Mesh,
    /// Object-to-world matrix (Nodrix's Z-up world).
    pub matrix: Mat4,
    /// Index into the materials passed to [`export_glb`].
    pub material: Option<usize>,
    pub smooth: bool,
}

/// Counts of what was written, for the status line and tests.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GlbStats {
    pub meshes: usize,
    pub vertices: usize,
    pub triangles: usize,
}

/// One item's share of the file: its vertex and index data in the binary
/// chunk (JSON overhead is not split per item).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ItemSize {
    pub vertices: usize,
    pub triangles: usize,
    pub bytes: usize,
}

const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;
const FLOAT: u32 = 5126;
const UNSIGNED_INT: u32 = 5125;

/// Z-up (Nodrix) to Y-up (glTF).
fn to_y_up(v: Vec3) -> [f32; 3] {
    [v.x, v.z, -v.y]
}

struct Prim {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    indices: Vec<u32>,
}

/// World-space, Y-up triangles with normals for one object.
fn build(item: &GlbItem) -> Prim {
    let mesh = item.mesh;
    let tri = triangulate::triangulate(mesh);
    let m = item.matrix;
    let flip = m.determinant() < 0.0;
    let world: Vec<Vec3> = (0..mesh.vertex_count() as u32).map(|v| m.transform_point3(mesh.position(v))).collect();
    let tris: Vec<[u32; 3]> = tri
        .indices
        .chunks_exact(3)
        .map(|t| if flip { [t[0], t[2], t[1]] } else { [t[0], t[1], t[2]] })
        .collect();
    let face_normal = |t: &[u32; 3]| -> Vec3 {
        let (a, b, c) = (world[t[0] as usize], world[t[1] as usize], world[t[2] as usize]);
        (b - a).cross(c - a)
    };

    if item.smooth {
        // Shared vertices; area-weighted vertex normals. Vertices no
        // triangle uses (deleted or loose) are dropped.
        let mut acc = vec![Vec3::ZERO; world.len()];
        for t in &tris {
            let n = face_normal(t);
            for &v in t {
                acc[v as usize] += n;
            }
        }
        let mut remap = vec![u32::MAX; world.len()];
        let mut p = Prim { positions: Vec::new(), normals: Vec::new(), indices: Vec::with_capacity(tris.len() * 3) };
        for t in &tris {
            for &v in t {
                let r = &mut remap[v as usize];
                if *r == u32::MAX {
                    *r = p.positions.len() as u32;
                    p.positions.push(to_y_up(world[v as usize]));
                    p.normals.push(to_y_up(acc[v as usize].normalize_or(Vec3::Z)));
                }
                p.indices.push(*r);
            }
        }
        p
    } else {
        // Faceted: each polygon gets its own corners with one normal (the
        // polygon's area-weighted normal, so n-gons are not shaded per triangle).
        let mut face_n = std::collections::HashMap::<u32, Vec3>::new();
        for (t, &f) in tris.iter().zip(&tri.tri_face) {
            *face_n.entry(f).or_insert(Vec3::ZERO) += face_normal(t);
        }
        let mut p = Prim { positions: Vec::new(), normals: Vec::new(), indices: Vec::with_capacity(tris.len() * 3) };
        let mut corner = std::collections::HashMap::<(u32, u32), u32>::new();
        for (t, &f) in tris.iter().zip(&tri.tri_face) {
            let n = to_y_up(face_n[&f].normalize_or(Vec3::Z));
            for &v in t {
                let i = *corner.entry((f, v)).or_insert_with(|| {
                    p.positions.push(to_y_up(world[v as usize]));
                    p.normals.push(n);
                    p.positions.len() as u32 - 1
                });
                p.indices.push(i);
            }
        }
        p
    }
}

/// JSON string literal with escaping.
fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// JSON number: finite, and never in a form JSON rejects.
fn num(x: f32) -> String {
    if x.is_finite() {
        format!("{x}")
    } else {
        "0".into()
    }
}

/// Write a `.glb` file's bytes for `items` with `materials`.
pub fn export_glb(items: &[GlbItem], materials: &[Material]) -> (Vec<u8>, GlbStats) {
    let (bytes, stats, _) = export_glb_detailed(items, materials);
    (bytes, stats)
}

/// [`export_glb`] plus each item's share of the file, in item order (an item
/// with no triangles gets zeros).
pub fn export_glb_detailed(items: &[GlbItem], materials: &[Material]) -> (Vec<u8>, GlbStats, Vec<ItemSize>) {
    let mut bin: Vec<u8> = Vec::new();
    let mut views = Vec::<String>::new();
    let mut accessors = Vec::<String>::new();
    let mut meshes = Vec::<String>::new();
    let mut nodes = Vec::<String>::new();
    let mut stats = GlbStats::default();
    let mut sizes = Vec::with_capacity(items.len());

    let mut push_view = |bin: &mut Vec<u8>, bytes: &[u8], target: u32| -> usize {
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let offset = bin.len();
        bin.extend_from_slice(bytes);
        views.push(format!(r#"{{"buffer":0,"byteOffset":{offset},"byteLength":{},"target":{target}}}"#, bytes.len()));
        views.len() - 1
    };

    for item in items {
        let p = build(item);
        if p.indices.is_empty() {
            sizes.push(ItemSize::default());
            continue;
        }
        let bin_start = bin.len();
        let f32_bytes = |v: &[[f32; 3]]| -> Vec<u8> { v.iter().flat_map(|a| a.iter().flat_map(|x| x.to_le_bytes())).collect() };
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for q in &p.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(q[k]);
                hi[k] = hi[k].max(q[k]);
            }
        }
        let vp = push_view(&mut bin, &f32_bytes(&p.positions), ARRAY_BUFFER);
        let vn = push_view(&mut bin, &f32_bytes(&p.normals), ARRAY_BUFFER);
        let idx: Vec<u8> = p.indices.iter().flat_map(|i| i.to_le_bytes()).collect();
        let vi = push_view(&mut bin, &idx, ELEMENT_ARRAY_BUFFER);
        let n = p.positions.len();
        let a_pos = accessors.len();
        accessors.push(format!(
            r#"{{"bufferView":{vp},"componentType":{FLOAT},"count":{n},"type":"VEC3","min":[{},{},{}],"max":[{},{},{}]}}"#,
            num(lo[0]),
            num(lo[1]),
            num(lo[2]),
            num(hi[0]),
            num(hi[1]),
            num(hi[2])
        ));
        accessors.push(format!(r#"{{"bufferView":{vn},"componentType":{FLOAT},"count":{n},"type":"VEC3"}}"#));
        accessors.push(format!(r#"{{"bufferView":{vi},"componentType":{UNSIGNED_INT},"count":{},"type":"SCALAR"}}"#, p.indices.len()));
        let mat = item.material.filter(|&m| m < materials.len());
        let mat_json = mat.map(|m| format!(r#","material":{m}"#)).unwrap_or_default();
        meshes.push(format!(
            r#"{{"name":{},"primitives":[{{"attributes":{{"POSITION":{a_pos},"NORMAL":{}}},"indices":{}{mat_json},"mode":4}}]}}"#,
            json_str(item.name),
            a_pos + 1,
            a_pos + 2
        ));
        nodes.push(format!(r#"{{"name":{},"mesh":{}}}"#, json_str(item.name), meshes.len() - 1));
        stats.meshes += 1;
        stats.vertices += n;
        stats.triangles += p.indices.len() / 3;
        sizes.push(ItemSize { vertices: n, triangles: p.indices.len() / 3, bytes: bin.len() - bin_start });
    }

    // Materials keep their indices (unused ones are harmless and tiny).
    let mats: Vec<String> = materials
        .iter()
        .map(|m| {
            let [r, g, b, a] = m.base_color.map(|x| x.clamp(0.0, 1.0));
            let blend = if a < 0.999 { r#","alphaMode":"BLEND""# } else { "" };
            format!(
                r#"{{"name":{},"pbrMetallicRoughness":{{"baseColorFactor":[{},{},{},{}],"metallicFactor":{},"roughnessFactor":{}}}{blend}}}"#,
                json_str(&m.name),
                num(r),
                num(g),
                num(b),
                num(a),
                num(m.metallic.clamp(0.0, 1.0)),
                num(m.roughness.clamp(0.0, 1.0))
            )
        })
        .collect();

    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let node_ids: Vec<String> = (0..nodes.len()).map(|i| i.to_string()).collect();
    let mut json = String::new();
    let _ = write!(
        json,
        r#"{{"asset":{{"version":"2.0","generator":"Nodrix"}},"scene":0,"scenes":[{{"name":"Scene","nodes":[{}]}}],"nodes":[{}]"#,
        node_ids.join(","),
        nodes.join(",")
    );
    if !meshes.is_empty() {
        let _ = write!(json, r#","meshes":[{}]"#, meshes.join(","));
        let _ = write!(json, r#","accessors":[{}]"#, accessors.join(","));
        let _ = write!(json, r#","bufferViews":[{}]"#, views.join(","));
        let _ = write!(json, r#","buffers":[{{"byteLength":{}}}]"#, bin.len());
    }
    if !mats.is_empty() {
        let _ = write!(json, r#","materials":[{}]"#, mats.join(","));
    }
    json.push('}');
    let mut json = json.into_bytes();
    while json.len() % 4 != 0 {
        json.push(b' ');
    }

    let has_bin = !bin.is_empty();
    let total = 12 + 8 + json.len() + if has_bin { 8 + bin.len() } else { 0 };
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json);
    if has_bin {
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
    }
    (out, stats, sizes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives;

    fn chunk(glb: &[u8], at: usize) -> (u32, &[u8], &[u8]) {
        let len = u32::from_le_bytes(glb[at..at + 4].try_into().unwrap()) as usize;
        (len as u32, &glb[at + 4..at + 8], &glb[at + 8..at + 8 + len])
    }

    #[test]
    fn header_chunks_and_counts() {
        let cube = primitives::cube(2.0);
        let mats = vec![Material { name: "Red \"paint\"".into(), base_color: [1.0, 0.0, 0.0, 1.0], metallic: 0.2, roughness: 0.4 }];
        let items = [
            GlbItem { name: "Flat", mesh: &cube, matrix: Mat4::IDENTITY, material: Some(0), smooth: false },
            GlbItem { name: "Smooth", mesh: &cube, matrix: Mat4::from_translation(Vec3::new(0.0, 0.0, 5.0)), material: None, smooth: true },
        ];
        let (glb, stats) = export_glb(&items, &mats);
        assert_eq!(&glb[0..4], b"glTF");
        assert_eq!(u32::from_le_bytes(glb[4..8].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(glb[8..12].try_into().unwrap()) as usize, glb.len());
        let (jlen, jtype, json) = chunk(&glb, 12);
        assert_eq!(jtype, b"JSON");
        assert_eq!(jlen % 4, 0);
        let (blen, btype, _) = chunk(&glb, 20 + jlen as usize);
        assert_eq!(btype, b"BIN\0");
        assert_eq!(20 + jlen as usize + 8 + blen as usize, glb.len());
        let json = std::str::from_utf8(json).unwrap();
        assert!(json.contains(r#""name":"Red \"paint\"""#));
        assert!(json.contains(r#""material":0"#));
        // Cube: 6 quads = 12 triangles each. Flat: 24 corners; smooth: 8 shared.
        assert_eq!(stats, GlbStats { meshes: 2, vertices: 24 + 8, triangles: 24 });
        // Z-up 5 became Y-up 5: the smooth cube's max Y is 6.
        assert!(json.contains(r#""max":[1,6,1]"#), "{json}");
    }

    #[test]
    fn mirrored_matrix_keeps_faces_outward() {
        let cube = primitives::cube(2.0);
        let mirror = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        for m in [Mat4::IDENTITY, mirror] {
            let p = build(&GlbItem { name: "c", mesh: &cube, matrix: m, material: None, smooth: false });
            // Every triangle's winding normal must agree with its stored normal.
            for t in p.indices.chunks_exact(3) {
                let v = |i: u32| Vec3::from(p.positions[i as usize]);
                let n = (v(t[1]) - v(t[0])).cross(v(t[2]) - v(t[0]));
                assert!(n.dot(Vec3::from(p.normals[t[0] as usize])) > 0.0);
            }
        }
    }

    #[test]
    fn item_sizes_add_up() {
        let cube = primitives::cube(2.0);
        let empty = nodrix_geometry::Mesh::default();
        let items = [
            GlbItem { name: "a", mesh: &cube, matrix: Mat4::IDENTITY, material: None, smooth: false },
            GlbItem { name: "none", mesh: &empty, matrix: Mat4::IDENTITY, material: None, smooth: false },
            GlbItem { name: "b", mesh: &cube, matrix: Mat4::IDENTITY, material: None, smooth: true },
        ];
        let (glb, stats, sizes) = export_glb_detailed(&items, &[]);
        assert_eq!(sizes.len(), 3);
        assert_eq!(sizes[1], ItemSize::default());
        // Flat cube: 24 corners x 24 B (position + normal) + 36 indices x 4 B.
        assert_eq!(sizes[0], ItemSize { vertices: 24, triangles: 12, bytes: 24 * 24 + 36 * 4 });
        assert_eq!(sizes[2], ItemSize { vertices: 8, triangles: 12, bytes: 8 * 24 + 36 * 4 });
        assert_eq!(sizes.iter().map(|s| s.triangles).sum::<usize>(), stats.triangles);
        let (jlen, _, _) = chunk(&glb, 12);
        let (blen, _, _) = chunk(&glb, 20 + jlen as usize);
        assert_eq!(sizes.iter().map(|s| s.bytes).sum::<usize>(), blen as usize);
    }

    #[test]
    fn empty_scene_is_valid() {
        let (glb, stats) = export_glb(&[], &[]);
        assert_eq!(stats.meshes, 0);
        assert_eq!(u32::from_le_bytes(glb[8..12].try_into().unwrap()) as usize, glb.len());
    }
}
