//! The native `.nodrix` project format: a chunked, versioned, checksummed,
//! little-endian binary container.
//!
//! ```text
//! HEADER   magic "NODRIX\0\0" | format version u32 | flags u32 | chunk count u32
//! TABLE    per chunk: tag [4] | index u32 | offset u64 | stored len u64 |
//!                     raw len u64 | compression u8 | pad [3] | crc32 u32
//! CHUNKS   META (app info), MATL (materials), SCEN (objects), MESH xN,
//!          REFS (reference images, optional; original PNG/JPEG bytes),
//!          BUDG (export budget, optional)
//! ```
//!
//! Fields are written explicitly; Rust struct layouts are never dumped.
//! Meshes store positions, vertex flags and polygon loops. Half-edges are
//! *not* stored: loops are ~2.5x smaller, and topology is rebuilt and
//! validated on load, which loading has to do anyway for untrusted files.
//! Large chunks are LZ4-compressed when that actually saves space.
//!
//! Saving writes to a temporary file, flushes it, then renames it over the
//! target, so an interrupted save never destroys the previous project.

use crate::IoError;
use nodrix_core::math::{Quat, Vec3};
use nodrix_geometry::Mesh;
use nodrix_scene::{BudgetPreset, ExportBudget, Material, MeshId, MeshSlot, ObjectId, RefPlane, ReferenceImage, Scene, SceneObject, Transform};
use std::io::Write;
use std::path::Path;

pub const MAGIC: &[u8; 8] = b"NODRIX\0\0";
pub const FORMAT_VERSION: u32 = 1;
const COMPRESS_THRESHOLD: usize = 4096;
const ENTRY_SIZE: usize = 4 + 4 + 8 + 8 + 8 + 1 + 3 + 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    None = 0,
    Lz4 = 1,
}

#[derive(Clone, Debug)]
pub struct ChunkInfo {
    pub tag: [u8; 4],
    pub index: u32,
    pub offset: u64,
    pub stored_len: u64,
    pub raw_len: u64,
    pub compression: Compression,
    pub crc: u32,
}

// ---- little-endian writer / reader ---------------------------------------

#[derive(Default)]
struct W(Vec<u8>);
impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v)
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.0.extend_from_slice(s.as_bytes());
    }
    fn vec3(&mut self, v: Vec3) {
        self.f32(v.x);
        self.f32(v.y);
        self.f32(v.z);
    }
}

struct R<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> R<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], IoError> {
        if self.p + n > self.b.len() {
            return Err(IoError::Format("unexpected end of chunk".into()));
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, IoError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, IoError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, IoError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, IoError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, IoError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> Result<f32, IoError> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn str(&mut self) -> Result<String, IoError> {
        let n = self.u32()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| IoError::Format("invalid utf-8".into()))
    }
    fn vec3(&mut self) -> Result<Vec3, IoError> {
        Ok(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }
    /// Bounded count to reject absurd sizes before allocating.
    fn count(&mut self, elem: usize) -> Result<usize, IoError> {
        let n = self.u32()? as usize;
        if n.saturating_mul(elem) > self.b.len() - self.p {
            return Err(IoError::Format("element count exceeds chunk size".into()));
        }
        Ok(n)
    }
}

// ---- encoding ------------------------------------------------------------

fn encode_mesh(m: &Mesh) -> Vec<u8> {
    let mut w = W::default();
    w.u32(m.vertex_count() as u32);
    for p in &m.geometry.positions {
        w.vec3(*p);
    }
    w.0.extend_from_slice(&m.geometry.flags);
    let (sizes, corners) = m.topology.face_loops();
    w.u32(sizes.len() as u32);
    for s in &sizes {
        w.u32(*s);
    }
    w.u32(corners.len() as u32);
    for c in &corners {
        w.u32(*c);
    }
    match &m.attributes.face_material {
        Some(mats) => {
            w.u8(1);
            for x in mats {
                w.u16(*x);
            }
        }
        None => w.u8(0),
    }
    // Optional trailing section (older readers stop before it): vertex colours.
    if let Some(c) = &m.attributes.colors {
        w.u8(1);
        for x in c {
            w.0.extend_from_slice(x);
        }
    }
    w.0
}

fn decode_mesh(b: &[u8]) -> Result<Mesh, IoError> {
    let mut r = R::new(b);
    let nv = r.count(13)?;
    let mut pos = Vec::with_capacity(nv);
    for _ in 0..nv {
        pos.push(r.vec3()?);
    }
    let flags = r.take(nv)?.to_vec();
    let nf = r.count(4)?;
    let sizes: Vec<u32> = (0..nf).map(|_| r.u32()).collect::<Result<_, _>>()?;
    let nc = r.count(4)?;
    let corners: Vec<u32> = (0..nc).map(|_| r.u32()).collect::<Result<_, _>>()?;
    let mut mesh = Mesh::from_polygons(pos, &sizes, &corners)?;
    mesh.geometry.flags = flags;
    if r.u8()? == 1 {
        let mats: Vec<u16> = (0..nf).map(|_| r.u16()).collect::<Result<_, _>>()?;
        mesh.attributes.face_material = Some(mats);
    }
    if r.p < r.b.len() && r.u8()? == 1 {
        let c = r.take(nv * 4)?;
        mesh.attributes.colors = Some(c.chunks_exact(4).map(|x| [x[0], x[1], x[2], x[3]]).collect());
    }
    mesh.validate()?;
    Ok(mesh)
}

fn encode_scene(s: &Scene, mesh_index: &dyn Fn(MeshId) -> i32, object_index: &dyn Fn(ObjectId) -> i32) -> Vec<u8> {
    let mut w = W::default();
    let live: Vec<&SceneObject> = s.objects.iter().filter(|o| o.alive).collect();
    w.u32(live.len() as u32);
    for o in live {
        w.str(&o.name);
        w.i32(o.mesh.map_or(-1, mesh_index));
        w.i32(o.parent.map_or(-1, object_index));
        w.vec3(o.transform.translation);
        let q = o.transform.rotation;
        for x in [q.x, q.y, q.z, q.w] {
            w.f32(x);
        }
        w.vec3(o.transform.scale);
        // Bits 3-5: mirror X/Y/Z, bit 6: mirror clipping. Older readers
        // ignore them.
        let m = o.mirror;
        let flags = (o.visible as u32)
            | ((o.smooth as u32) << 1)
            | ((o.copy_on_write as u32) << 2)
            | ((m.axes[0] as u32) << 3)
            | ((m.axes[1] as u32) << 4)
            | ((m.axes[2] as u32) << 5)
            | ((m.clip as u32) << 6)
            // Bits 7-8: live subdivision level.
            | ((o.subdivision.min(3) as u32) << 7);
        w.u32(flags);
        w.u32(o.material);
    }
    w.0
}

fn encode_references(s: &Scene) -> Vec<u8> {
    let mut w = W::default();
    w.u32(s.references.len() as u32);
    for r in &s.references {
        w.u32(r.id);
        w.str(&r.name);
        w.u32(r.plane.index());
        w.vec3(r.center);
        w.f32(r.width);
        w.f32(r.aspect);
        w.f32(r.opacity);
        w.u32((r.visible as u32) | ((r.on_top as u32) << 1) | ((r.flip as u32) << 2));
        w.u64(r.data.len() as u64);
        w.0.extend_from_slice(&r.data);
    }
    w.0
}

fn decode_references(raw: &[u8], scene: &mut Scene) -> Result<(), IoError> {
    let mut r = R::new(raw);
    let n = r.count(4)?;
    for _ in 0..n {
        let id = r.u32()?;
        let name = r.str()?;
        let plane = RefPlane::from_index(r.u32()?);
        let center = r.vec3()?;
        let width = r.f32()?;
        let aspect = r.f32()?;
        let opacity = r.f32()?;
        let flags = r.u32()?;
        let len = r.u64()?;
        let data: std::sync::Arc<[u8]> = r.take(usize::try_from(len).map_err(|_| IoError::Format("image too large".into()))?)?.into();
        if scene.references.iter().any(|x| x.id == id) {
            return Err(IoError::Format(format!("duplicate reference id {id}")));
        }
        let mut img = ReferenceImage::new(id, name, data, plane, if aspect.is_finite() && aspect > 0.0 { aspect } else { 1.0 });
        img.center = center;
        img.width = if width.is_finite() && width > 0.0 { width } else { 1.0 };
        img.opacity = opacity.clamp(0.0, 1.0);
        img.visible = flags & 1 != 0;
        img.on_top = flags & 2 != 0;
        img.flip = flags & 4 != 0;
        scene.references.push(img);
    }
    Ok(())
}

fn encode_materials(s: &Scene) -> Vec<u8> {
    let mut w = W::default();
    w.u32(s.materials.len() as u32);
    for m in &s.materials {
        w.str(&m.name);
        for c in m.base_color {
            w.f32(c);
        }
        w.f32(m.metallic);
        w.f32(m.roughness);
    }
    w.0
}

/// Serialize a scene to bytes (live objects and the meshes they use).
pub fn write_scene(scene: &Scene) -> Vec<u8> {
    // Dense renumbering of live meshes and objects.
    let mut mesh_map = vec![-1i32; scene.meshes.len()];
    let mut meshes = Vec::new();
    for o in scene.objects.iter().filter(|o| o.alive) {
        if let Some(m) = o.mesh {
            if mesh_map[m.0 as usize] < 0 {
                if let Some(mesh) = scene.mesh(m) {
                    mesh_map[m.0 as usize] = meshes.len() as i32;
                    meshes.push(mesh);
                }
            }
        }
    }
    let mut obj_map = vec![-1i32; scene.objects.len()];
    for (n, (i, _)) in scene.objects.iter().enumerate().filter(|(_, o)| o.alive).enumerate() {
        obj_map[i] = n as i32;
    }
    let mi = |m: MeshId| mesh_map[m.0 as usize];
    let oi = |o: ObjectId| obj_map[o.0 as usize];

    let mut chunks: Vec<([u8; 4], u32, Vec<u8>)> = vec![
        (*b"META", 0, {
            let mut w = W::default();
            w.str(concat!("Nodrix ", env!("CARGO_PKG_VERSION")));
            w.0
        }),
        (*b"MATL", 0, encode_materials(scene)),
        (*b"SCEN", 0, encode_scene(scene, &mi, &oi)),
    ];
    for (i, m) in meshes.iter().enumerate() {
        chunks.push((*b"MESH", i as u32, encode_mesh(m)));
    }
    if !scene.references.is_empty() {
        chunks.push((*b"REFS", 0, encode_references(scene)));
    }
    if let Some(b) = scene.budget {
        let mut w = W::default();
        w.u8(b.preset as u8);
        w.u64(b.max_triangles);
        w.u64(b.max_bytes);
        chunks.push((*b"BUDG", 0, w.0));
    }

    let mut table = Vec::with_capacity(chunks.len());
    let mut body: Vec<u8> = Vec::new();
    let header_len = 8 + 4 + 4 + 4 + chunks.len() * ENTRY_SIZE;
    for (tag, index, raw) in &chunks {
        let (stored, comp) = if raw.len() >= COMPRESS_THRESHOLD {
            let c = lz4_flex::compress_prepend_size(raw);
            if c.len() < raw.len() {
                (c, Compression::Lz4)
            } else {
                (raw.clone(), Compression::None)
            }
        } else {
            (raw.clone(), Compression::None)
        };
        table.push(ChunkInfo {
            tag: *tag,
            index: *index,
            offset: (header_len + body.len()) as u64,
            stored_len: stored.len() as u64,
            raw_len: raw.len() as u64,
            compression: comp,
            crc: crc32fast::hash(&stored),
        });
        body.extend_from_slice(&stored);
    }

    let mut w = W::default();
    w.0.extend_from_slice(MAGIC);
    w.u32(FORMAT_VERSION);
    w.u32(0);
    w.u32(table.len() as u32);
    for c in &table {
        w.0.extend_from_slice(&c.tag);
        w.u32(c.index);
        w.u64(c.offset);
        w.u64(c.stored_len);
        w.u64(c.raw_len);
        w.u8(c.compression as u8);
        w.0.extend_from_slice(&[0; 3]);
        w.u32(c.crc);
    }
    w.0.extend_from_slice(&body);
    w.0
}

/// Parse and validate the header and chunk table.
pub fn read_table(bytes: &[u8]) -> Result<Vec<ChunkInfo>, IoError> {
    let mut r = R::new(bytes);
    let magic = r.take(8)?;
    if magic != MAGIC {
        return Err(IoError::Format("not a .nodrix file (bad magic)".into()));
    }
    let version = r.u32()?;
    if version > FORMAT_VERSION {
        return Err(IoError::Format(format!("file format v{version} is newer than supported v{FORMAT_VERSION}")));
    }
    let _flags = r.u32()?;
    let n = r.count(ENTRY_SIZE)?;
    let mut table = Vec::with_capacity(n);
    for _ in 0..n {
        let tag: [u8; 4] = r.take(4)?.try_into().unwrap();
        let index = r.u32()?;
        let offset = r.u64()?;
        let stored_len = r.u64()?;
        let raw_len = r.u64()?;
        let compression = match r.u8()? {
            0 => Compression::None,
            1 => Compression::Lz4,
            c => return Err(IoError::Format(format!("unknown compression {c}"))),
        };
        r.take(3)?;
        let crc = r.u32()?;
        if offset.checked_add(stored_len).is_none_or(|end| end > bytes.len() as u64) {
            return Err(IoError::Format("chunk extends past end of file".into()));
        }
        table.push(ChunkInfo { tag, index, offset, stored_len, raw_len, compression, crc });
    }
    Ok(table)
}

/// Read one chunk, verifying its checksum (enables lazy, partial loading).
pub fn read_chunk(bytes: &[u8], c: &ChunkInfo) -> Result<Vec<u8>, IoError> {
    let stored = &bytes[c.offset as usize..(c.offset + c.stored_len) as usize];
    if crc32fast::hash(stored) != c.crc {
        return Err(IoError::Format(format!(
            "checksum mismatch in chunk {} #{}",
            String::from_utf8_lossy(&c.tag),
            c.index
        )));
    }
    let raw = match c.compression {
        Compression::None => stored.to_vec(),
        Compression::Lz4 => lz4_flex::decompress_size_prepended(stored)
            .map_err(|e| IoError::Format(format!("lz4: {e}")))?,
    };
    if raw.len() as u64 != c.raw_len {
        return Err(IoError::Format("decompressed size mismatch".into()));
    }
    Ok(raw)
}

pub fn read_scene(bytes: &[u8]) -> Result<Scene, IoError> {
    let table = read_table(bytes)?;
    let find = |tag: &[u8; 4]| table.iter().find(|c| &c.tag == tag);
    let mut scene = Scene::new();

    if let Some(c) = find(b"MATL") {
        let raw = read_chunk(bytes, c)?;
        let mut r = R::new(&raw);
        let n = r.count(4)?;
        scene.materials.clear();
        for _ in 0..n {
            let name = r.str()?;
            let mut base_color = [0.0; 4];
            for x in &mut base_color {
                *x = r.f32()?;
            }
            scene.materials.push(Material { name, base_color, metallic: r.f32()?, roughness: r.f32()? });
        }
        if scene.materials.is_empty() {
            scene.materials.push(Material::default());
        }
    }

    let mut mesh_chunks: Vec<&ChunkInfo> = table.iter().filter(|c| &c.tag == b"MESH").collect();
    mesh_chunks.sort_by_key(|c| c.index);
    for c in mesh_chunks {
        let raw = read_chunk(bytes, c)?;
        let mesh = decode_mesh(&raw)?;
        scene.meshes.push(Some(MeshSlot { mesh, users: 0 }));
    }

    let c = find(b"SCEN").ok_or_else(|| IoError::Format("missing SCEN chunk".into()))?;
    let raw = read_chunk(bytes, c)?;
    let mut r = R::new(&raw);
    let n = r.count(4)?;
    let mut parents = Vec::with_capacity(n);
    for _ in 0..n {
        let name = r.str()?;
        let mesh = r.i32()?;
        let parent = r.i32()?;
        let translation = r.vec3()?;
        let rotation = Quat::from_xyzw(r.f32()?, r.f32()?, r.f32()?, r.f32()?).normalize();
        let scale = r.vec3()?;
        let flags = r.u32()?;
        let material = r.u32()?;
        let mesh = if mesh >= 0 && (mesh as usize) < scene.meshes.len() { Some(MeshId(mesh as u32)) } else { None };
        let mut o = SceneObject::new(name, mesh);
        o.transform = Transform { translation, rotation, scale };
        o.visible = flags & 1 != 0;
        o.smooth = flags & 2 != 0;
        o.copy_on_write = flags & 4 != 0;
        for a in 0..3 {
            o.mirror.axes[a] = flags & (8 << a) != 0;
        }
        o.mirror.clip = flags & 64 != 0;
        o.subdivision = ((flags >> 7) & 3) as u8;
        o.material = material.min(scene.materials.len() as u32 - 1);
        scene.add_object(o);
        parents.push(parent);
    }
    for (i, p) in parents.into_iter().enumerate() {
        if p >= 0 && (p as usize) < n && p as usize != i {
            let (child, parent) = (ObjectId(i as u32), ObjectId(p as u32));
            if !scene.would_cycle(child, parent) {
                scene.object_mut(child).parent = Some(parent);
            }
        }
    }
    if let Some(c) = find(b"REFS") {
        decode_references(&read_chunk(bytes, c)?, &mut scene)?;
    }
    if let Some(c) = find(b"BUDG") {
        let raw = read_chunk(bytes, c)?;
        let mut r = R::new(&raw);
        let preset = BudgetPreset::from_code(r.u8()?);
        let (max_triangles, max_bytes) = (r.u64()?, r.u64()?);
        if max_triangles > 0 && max_bytes > 0 {
            scene.budget = Some(ExportBudget { preset, max_triangles, max_bytes });
        }
    }
    Ok(scene)
}

/// Atomic save: temp file, flush + sync, rename over the target.
pub fn save_scene(scene: &Scene, path: &Path) -> Result<usize, IoError> {
    let bytes = write_scene(scene);
    write_atomic(path, &bytes)?;
    Ok(bytes.len())
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), IoError> {
    let tmp = path.with_extension("nodrix.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn load_scene(path: &Path) -> Result<Scene, IoError> {
    let bytes = std::fs::read(path)?;
    read_scene(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::{grid, uv_sphere};

    fn sample() -> Scene {
        let mut s = Scene::new();
        let a = s.add_mesh_object("Sphere", uv_sphere(32, 16, 1.0));
        let b = s.add_mesh_object("Grid", grid(60, 60, 4.0));
        let c = s.duplicate(a, true);
        s.object_mut(b).parent = Some(a);
        s.object_mut(c).transform.translation = Vec3::new(3.0, 0.0, 0.0);
        s.object_mut(c).smooth = true;
        s.materials.push(Material { name: "Red".into(), base_color: [1.0, 0.0, 0.0, 1.0], metallic: 1.0, roughness: 0.2 });
        s.object_mut(b).material = 1;
        // A deleted object must not be saved.
        let d = s.add_mesh_object("Gone", grid(1, 1, 1.0));
        s.object_mut(d).alive = false;
        s.object_mut(a).mirror.axes = [true, false, true];
        s.object_mut(a).mirror.clip = true;
        s.object_mut(c).subdivision = 2;
        // Vertex colours on the first mesh.
        let ma = s.object(a).mesh.unwrap();
        let nv = s.mesh(ma).unwrap().vertex_count();
        s.mesh_mut(ma).unwrap().attributes.colors = Some((0..nv).map(|i| [i as u8, 2, 3, 255]).collect());
        let mut r = ReferenceImage::new(7, "front.png", vec![1u8, 2, 3, 4, 5].into(), RefPlane::Side, 1.5);
        r.on_top = true;
        r.opacity = 0.25;
        s.references.push(r);
        s.budget = Some(ExportBudget { preset: BudgetPreset::Custom, max_triangles: 12_345, max_bytes: 3 << 20 });
        s
    }

    #[test]
    fn roundtrip() {
        let s = sample();
        let bytes = write_scene(&s);
        let table = read_table(&bytes).unwrap();
        assert!(table.iter().any(|c| c.compression == Compression::Lz4), "big meshes compress");
        let l = read_scene(&bytes).unwrap();
        assert_eq!(l.live_objects().count(), 3);
        assert_eq!(l.meshes.len(), 2, "linked duplicate shares one mesh");
        assert_eq!(l.objects[1].parent, Some(ObjectId(0)));
        assert!(l.objects[2].smooth);
        assert_eq!(l.objects[0].mirror, s.objects[0].mirror);
        assert_eq!(l.objects[2].subdivision, 2);
        assert_eq!(l.object_mesh(ObjectId(0)).unwrap().attributes.colors, s.object_mesh(ObjectId(0)).unwrap().attributes.colors);
        assert_eq!(l.references, s.references);
        assert_eq!(l.budget, s.budget);
        assert_eq!(l.materials[1].name, "Red");
        assert_eq!(l.object_mesh(ObjectId(1)).unwrap().face_count(), 3600);
        assert_eq!(l.object_mesh(ObjectId(0)).unwrap().geometry, s.object_mesh(ObjectId(0)).unwrap().geometry);
    }

    #[test]
    fn budget_is_optional() {
        let mut s = sample();
        s.budget = None;
        let bytes = write_scene(&s);
        assert!(!read_table(&bytes).unwrap().iter().any(|c| &c.tag == b"BUDG"));
        assert_eq!(read_scene(&bytes).unwrap().budget, None);
    }

    #[test]
    fn detects_corruption() {
        let mut bytes = write_scene(&sample());
        let last = bytes.len() - 10;
        bytes[last] ^= 0xFF;
        assert!(matches!(read_scene(&bytes), Err(IoError::Format(m)) if m.contains("checksum")));
        assert!(read_scene(b"nope").is_err());
    }

    #[test]
    fn rejects_other_files() {
        let mut bytes = write_scene(&sample());
        assert_eq!(&bytes[..8], MAGIC);
        bytes[..8].copy_from_slice(b"OTHER3D\0");
        assert!(matches!(read_scene(&bytes), Err(IoError::Format(m)) if m.contains("magic")));
    }

    #[test]
    fn atomic_save_and_load() {
        let dir = std::env::temp_dir().join(format!("nodrix-io-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("scene.nodrix");
        save_scene(&sample(), &p).unwrap();
        save_scene(&sample(), &p).unwrap();
        let l = load_scene(&p).unwrap();
        assert_eq!(l.live_objects().count(), 3);
        assert!(!p.with_extension("nodrix.tmp").exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
