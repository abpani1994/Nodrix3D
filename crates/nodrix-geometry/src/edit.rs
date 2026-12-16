//! Transactional editing.
//!
//! An operation stages changes on a [`MeshEdit`]: faces to remove, faces to
//! add, vertices to add/delete/move. `commit` turns them into a
//! [`MeshPatch`] and applies it. The new topology is built and validated
//! *before* anything in the mesh is mutated, so an error leaves the mesh
//! exactly as it was.
//!
//! A patch is local: it stores only the faces it removed or added and the
//! vertices it touched, never a snapshot of the whole mesh. The same patch
//! is replayed for redo and inverted for undo.
//!
//! Current implementation note: applying a patch re-links the half-edge
//! structure for the whole mesh (O(F), roughly 100-300 ms per million faces).
//! Undo data and validation are already local; patching the half-edge arrays
//! in place is the planned Phase 4 optimisation and does not change this API.

use crate::{GeometryError, Mesh, VERTEX_DELETED};
use nodrix_core::math::Vec3;
use nodrix_core::BitSet;
use nodrix_topology::MeshTopology;

/// Invertible, local description of one topology edit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshPatch {
    pub old_vertex_count: u32,
    pub old_face_count: u32,
    /// Removed face indices in the old face list, ascending.
    pub removed_faces: Vec<u32>,
    pub removed_sizes: Vec<u32>,
    pub removed_corners: Vec<u32>,
    pub removed_materials: Vec<u16>,
    /// Added faces, appended after the surviving faces in order.
    pub added_sizes: Vec<u32>,
    pub added_corners: Vec<u32>,
    pub added_materials: Vec<u16>,
    /// New vertices, appended at `old_vertex_count..`.
    pub added_positions: Vec<Vec3>,
    /// Existing vertices tombstoned by this patch.
    pub removed_vertices: Vec<u32>,
    /// Existing vertices moved by this patch: (index, old, new).
    pub moved: Vec<(u32, Vec3, Vec3)>,
}

impl MeshPatch {
    pub fn size_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + (self.removed_faces.capacity()
                + self.removed_sizes.capacity()
                + self.removed_corners.capacity()
                + self.added_sizes.capacity()
                + self.added_corners.capacity()
                + self.removed_vertices.capacity())
                * 4
            + (self.removed_materials.capacity() + self.added_materials.capacity()) * 2
            + self.added_positions.capacity() * 12
            + self.moved.capacity() * 28
    }

    pub fn new_face_count(&self) -> u32 {
        self.old_face_count - self.removed_faces.len() as u32 + self.added_sizes.len() as u32
    }

    /// Indices of the added faces after the patch is applied.
    pub fn added_face_range(&self) -> std::ops::Range<u32> {
        let end = self.new_face_count();
        end - self.added_sizes.len() as u32..end
    }

    pub fn added_vertex_range(&self) -> std::ops::Range<u32> {
        self.old_vertex_count..self.old_vertex_count + self.added_positions.len() as u32
    }

    /// Fold a later position change of vertices this patch added or moved
    /// into the patch, so "extrude + drag" is one undo step.
    pub fn set_final_position(&mut self, v: u32, old_base: Vec3, p: Vec3) {
        if v >= self.old_vertex_count {
            self.added_positions[(v - self.old_vertex_count) as usize] = p;
        } else if let Some(m) = self.moved.iter_mut().find(|m| m.0 == v) {
            m.2 = p;
        } else {
            self.moved.push((v, old_base, p));
        }
    }
}

pub struct MeshEdit<'a> {
    mesh: &'a mut Mesh,
    remove_face: BitSet,
    added_sizes: Vec<u32>,
    added_corners: Vec<u32>,
    added_materials: Vec<u16>,
    added_positions: Vec<Vec3>,
    removed_vertices: Vec<u32>,
    moved: Vec<(u32, Vec3)>,
}

impl<'a> MeshEdit<'a> {
    pub(crate) fn new(mesh: &'a mut Mesh) -> Self {
        let f = mesh.face_count();
        Self {
            mesh,
            remove_face: BitSet::new(f),
            added_sizes: Vec::new(),
            added_corners: Vec::new(),
            added_materials: Vec::new(),
            added_positions: Vec::new(),
            removed_vertices: Vec::new(),
            moved: Vec::new(),
        }
    }

    /// Read access to the unmodified mesh.
    pub fn mesh(&self) -> &Mesh {
        self.mesh
    }

    /// Vertex count including staged additions.
    pub fn vertex_count(&self) -> u32 {
        (self.mesh.vertex_count() + self.added_positions.len()) as u32
    }

    pub fn add_vertex(&mut self, p: Vec3) -> u32 {
        let i = self.vertex_count();
        self.added_positions.push(p);
        i
    }

    pub fn remove_face(&mut self, f: u32) {
        self.remove_face.insert(f as usize);
    }

    pub fn is_face_removed(&self, f: u32) -> bool {
        self.remove_face.get(f as usize)
    }

    pub fn add_face(&mut self, verts: &[u32], material: u16) {
        self.added_sizes.push(verts.len() as u32);
        self.added_corners.extend_from_slice(verts);
        self.added_materials.push(material);
    }

    pub fn added_face_count(&self) -> usize {
        self.added_sizes.len()
    }

    /// Tombstone a vertex. Staged new vertices cannot be removed.
    pub fn remove_vertex(&mut self, v: u32) {
        if (v as usize) < self.mesh.vertex_count() && !self.mesh.is_deleted(v) {
            self.removed_vertices.push(v);
        }
    }

    pub fn move_vertex(&mut self, v: u32, p: Vec3) {
        if (v as usize) < self.mesh.vertex_count() {
            self.moved.push((v, p));
        } else {
            self.added_positions[v as usize - self.mesh.vertex_count()] = p;
        }
    }

    /// Validate and apply. On error the mesh is unchanged.
    pub fn commit(self) -> Result<MeshPatch, GeometryError> {
        let MeshEdit {
            mesh,
            remove_face,
            added_sizes,
            added_corners,
            added_materials,
            added_positions,
            mut removed_vertices,
            moved,
        } = self;

        let mut p = MeshPatch {
            old_vertex_count: mesh.vertex_count() as u32,
            old_face_count: mesh.face_count() as u32,
            added_sizes,
            added_corners,
            added_materials,
            added_positions,
            ..Default::default()
        };
        for f in remove_face.iter_ones() {
            let f = f as u32;
            p.removed_faces.push(f);
            let before = p.removed_corners.len();
            p.removed_corners.extend(mesh.topology.face_vertices(f));
            p.removed_sizes.push((p.removed_corners.len() - before) as u32);
            p.removed_materials.push(mesh.face_material(f));
        }
        removed_vertices.sort_unstable();
        removed_vertices.dedup();
        p.removed_vertices = removed_vertices;

        // Last write wins for repeated moves of one vertex.
        let mut mv = moved;
        mv.reverse();
        let mut seen = BitSet::new(mesh.vertex_count());
        for (v, np) in mv {
            if !seen.get(v as usize) {
                seen.insert(v as usize);
                p.moved.push((v, mesh.position(v), np));
            }
        }

        apply_forward(mesh, &p)?;
        Ok(p)
    }
}

fn push_loop(mesh: &Mesh, f: u32, sizes: &mut Vec<u32>, corners: &mut Vec<u32>, mats: &mut Vec<u16>) {
    let before = corners.len();
    corners.extend(mesh.topology.face_vertices(f));
    sizes.push((corners.len() - before) as u32);
    mats.push(mesh.face_material(f));
}

fn finish(mesh: &mut Mesh, topology: MeshTopology, mats: Vec<u16>) {
    mesh.topology = topology;
    mesh.attributes.face_material = if mats.iter().any(|&m| m != 0) {
        let mut m = mats;
        m.shrink_to_fit();
        Some(m)
    } else {
        None
    };
    mesh.touch_topology();
    mesh.mark_all_positions_dirty();
}

pub(crate) fn apply_forward(mesh: &mut Mesh, p: &MeshPatch) -> Result<(), GeometryError> {
    if mesh.vertex_count() as u32 != p.old_vertex_count || mesh.face_count() as u32 != p.old_face_count {
        return Err(GeometryError::PatchMismatch(format!(
            "expected {} vertices / {} faces, mesh has {} / {}",
            p.old_vertex_count,
            p.old_face_count,
            mesh.vertex_count(),
            mesh.face_count()
        )));
    }
    let new_vc = p.old_vertex_count as usize + p.added_positions.len();
    let new_fc = p.new_face_count() as usize;
    let mut sizes = Vec::with_capacity(new_fc);
    let mut corners = Vec::with_capacity(mesh.topology.halfedge_count() + p.added_corners.len());
    let mut mats = Vec::with_capacity(new_fc);
    let mut r = 0usize;
    for f in 0..p.old_face_count {
        if r < p.removed_faces.len() && p.removed_faces[r] == f {
            r += 1;
            continue;
        }
        push_loop(mesh, f, &mut sizes, &mut corners, &mut mats);
    }
    sizes.extend_from_slice(&p.added_sizes);
    corners.extend_from_slice(&p.added_corners);
    mats.extend_from_slice(&p.added_materials);

    // No surviving or new face may use a deleted vertex.
    let mut dead = BitSet::new(new_vc);
    for v in 0..p.old_vertex_count {
        if mesh.is_deleted(v) {
            dead.insert(v as usize);
        }
    }
    for &v in &p.removed_vertices {
        dead.insert(v as usize);
    }
    let mut off = 0usize;
    for (f, &s) in sizes.iter().enumerate() {
        for &c in &corners[off..off + s as usize] {
            if (c as usize) < new_vc && dead.get(c as usize) {
                return Err(GeometryError::DeletedVertex { face: f as u32, vertex: c });
            }
        }
        off += s as usize;
    }
    for a in &p.added_positions {
        if !a.is_finite() {
            return Err(GeometryError::NonFinite(u32::MAX));
        }
    }

    let topology = MeshTopology::build(new_vc, &sizes, &corners)?;
    drop((sizes, corners));

    // ---- point of no return: mutate --------------------------------------
    mesh.geometry.positions.extend_from_slice(&p.added_positions);
    mesh.geometry.flags.resize(new_vc, 0);
    for &v in &p.removed_vertices {
        mesh.geometry.flags[v as usize] |= VERTEX_DELETED;
    }
    for &(v, _, np) in &p.moved {
        mesh.geometry.positions[v as usize] = np;
    }
    finish(mesh, topology, mats);
    fill_new_colors(mesh, p.old_vertex_count as usize);
    Ok(())
}

/// New vertices take the average colour of their already-coloured
/// neighbours, spreading inward ring by ring (extrude caps, subdivision
/// face points). Deterministic, so redo reproduces the same colours.
fn fill_new_colors(mesh: &mut Mesh, first_new: usize) {
    let Some(mut colors) = mesh.attributes.colors.take() else { return };
    let n = mesh.vertex_count();
    colors.resize(n, [204, 204, 204, 255]);
    let mut known: Vec<bool> = (0..n).map(|v| v < first_new).collect();
    let t = &mesh.topology;
    for _ in 0..8 {
        let mut progress = false;
        let mut updates = Vec::new();
        for v in first_new..n {
            if known[v] || t.vertex_halfedge[v] == nodrix_core::INVALID {
                continue;
            }
            let (mut sum, mut k) = ([0u32; 4], 0u32);
            for h in t.vertex_outgoing(v as u32) {
                let u = t.dest(h) as usize;
                if known[u] {
                    for i in 0..4 {
                        sum[i] += colors[u][i] as u32;
                    }
                    k += 1;
                }
            }
            if k > 0 {
                updates.push((v, sum.map(|x| (x / k) as u8)));
            }
        }
        for (v, c) in updates {
            colors[v] = c;
            known[v] = true;
            progress = true;
        }
        if !progress {
            break;
        }
    }
    mesh.attributes.colors = Some(colors);
}

pub(crate) fn apply_inverse(mesh: &mut Mesh, p: &MeshPatch) -> Result<(), GeometryError> {
    let cur_vc = p.old_vertex_count as usize + p.added_positions.len();
    if mesh.vertex_count() != cur_vc || mesh.face_count() as u32 != p.new_face_count() {
        return Err(GeometryError::PatchMismatch(format!(
            "expected {} vertices / {} faces to undo, mesh has {} / {}",
            cur_vc,
            p.new_face_count(),
            mesh.vertex_count(),
            mesh.face_count()
        )));
    }
    let kept = p.new_face_count() as usize - p.added_sizes.len();
    let old_fc = p.old_face_count as usize;
    let mut sizes = Vec::with_capacity(old_fc);
    let mut corners = Vec::with_capacity(mesh.topology.halfedge_count());
    let mut mats = Vec::with_capacity(old_fc);
    let mut k = 0u32;
    let mut r = 0usize;
    let mut roff = 0usize;
    for t in 0..old_fc as u32 {
        if r < p.removed_faces.len() && p.removed_faces[r] == t {
            let s = p.removed_sizes[r] as usize;
            sizes.push(s as u32);
            corners.extend_from_slice(&p.removed_corners[roff..roff + s]);
            mats.push(p.removed_materials[r]);
            roff += s;
            r += 1;
        } else {
            if k as usize >= kept {
                return Err(GeometryError::PatchMismatch("face bookkeeping mismatch".into()));
            }
            push_loop(mesh, k, &mut sizes, &mut corners, &mut mats);
            k += 1;
        }
    }
    let topology = MeshTopology::build(p.old_vertex_count as usize, &sizes, &corners)?;
    drop((sizes, corners));

    mesh.geometry.positions.truncate(p.old_vertex_count as usize);
    mesh.geometry.flags.truncate(p.old_vertex_count as usize);
    if let Some(c) = &mut mesh.attributes.colors {
        c.truncate(p.old_vertex_count as usize);
    }
    for &v in &p.removed_vertices {
        mesh.geometry.flags[v as usize] &= !VERTEX_DELETED;
    }
    for &(v, op, _) in &p.moved {
        mesh.geometry.positions[v as usize] = op;
    }
    finish(mesh, topology, mats);
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::primitives::cube;
    use nodrix_core::math::Vec3;

    #[test]
    fn failed_commit_leaves_mesh_untouched() {
        let mut m = cube(1.0);
        let before = m.topology.clone();
        let rev = m.revision;
        let mut e = m.begin_edit();
        // Re-adding an existing face with the same winding is non-manifold.
        let loop0: Vec<u32> = e.mesh().topology.face_vertices(0).collect();
        e.add_face(&loop0, 0);
        e.add_vertex(Vec3::ONE);
        assert!(e.commit().is_err());
        assert_eq!(m.topology, before);
        assert_eq!(m.vertex_count(), 8);
        assert_eq!(m.revision, rev);
    }

    #[test]
    fn patch_roundtrip() {
        let mut m = cube(1.0);
        let original = m.clone();
        let mut e = m.begin_edit();
        e.remove_face(2);
        e.remove_face(4);
        let v = e.add_vertex(Vec3::new(0.0, 0.0, 3.0));
        let lp: Vec<u32> = e.mesh().topology.face_vertices(2).collect();
        // Replace face 2 with a fan to a new apex: still manifold.
        for i in 0..lp.len() {
            e.add_face(&[lp[i], lp[(i + 1) % lp.len()], v], 1);
        }
        e.move_vertex(0, Vec3::splat(-2.0));
        let lp4: Vec<u32> = e.mesh().topology.face_vertices(4).collect();
        e.add_face(&lp4, 0);
        let patch = e.commit().unwrap();
        m.validate().unwrap();
        assert_eq!(m.face_count(), 6 - 2 + 5);
        assert_eq!(m.face_material(m.face_count() as u32 - 2), 1);

        m.revert_patch(&patch).unwrap();
        m.validate().unwrap();
        assert_eq!(m.topology, original.topology);
        assert_eq!(m.geometry, original.geometry);

        m.apply_patch(&patch).unwrap();
        assert_eq!(m.face_count(), 9);
        assert_eq!(m.position(0), Vec3::splat(-2.0));
    }
}
