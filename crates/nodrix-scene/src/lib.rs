//! Nodrix scene system.
//!
//! Objects reference meshes by [`MeshId`]. Several objects may share one
//! mesh:
//! * a *linked* duplicate shares it permanently (edits affect all users),
//! * a *copy-on-write* duplicate shares it until it is edited, at which
//!   point [`Scene::make_mesh_unique`] gives it its own copy.
//!
//! Object and mesh slots are append-only, so ids held by undo commands stay
//! valid. Deleted objects are tombstoned; a deleted object's mesh memory is
//! moved into the undo command that deleted it and freed when that command
//! is evicted from the bounded history.

mod commands;

pub use commands::SceneCommand;

use nodrix_core::math::{Mat4, Quat, Vec3};
use nodrix_geometry::Mesh;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MeshId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self { translation: Vec3::ZERO, rotation: Quat::IDENTITY, scale: Vec3::ONE }
    }
}

impl Transform {
    pub fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }
    pub fn from_matrix(m: Mat4) -> Self {
        let (scale, rotation, translation) = m.to_scale_rotation_translation();
        Self { translation, rotation, scale }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    pub name: String,
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
}

impl Default for Material {
    fn default() -> Self {
        Self { name: "Default".into(), base_color: [0.8, 0.8, 0.8, 1.0], metallic: 0.0, roughness: 0.5 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SceneObject {
    pub name: String,
    pub mesh: Option<MeshId>,
    pub parent: Option<ObjectId>,
    pub transform: Transform,
    pub visible: bool,
    pub alive: bool,
    /// Shares its mesh until first edit (see module docs).
    pub copy_on_write: bool,
    pub material: u32,
    pub smooth: bool,
    /// Live mirror modifier (local axes). Drawn as reflected copies until
    /// applied; the mesh itself holds only one half.
    pub mirror: Mirror,
    /// Live Subdivision Surface modifier: Catmull-Clark levels (0 = off,
    /// max [`MAX_SUBDIVISION`]) applied for display only; the mesh keeps
    /// the low-poly cage you edit.
    pub subdivision: u8,
}

pub const MAX_SUBDIVISION: u8 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mirror {
    pub axes: [bool; 3],
    /// Keep vertices on a mirror plane from crossing it while editing.
    pub clip: bool,
}

impl Mirror {
    pub fn any(&self) -> bool {
        self.axes.iter().any(|&a| a)
    }

    /// Reflection matrices for every mirrored copy (identity excluded).
    pub fn reflections(&self) -> Vec<Mat4> {
        let mut out = Vec::new();
        for bits in 1u32..8 {
            if (0..3).all(|a| bits & (1 << a) == 0 || self.axes[a]) {
                let s = Vec3::new(
                    if bits & 1 != 0 { -1.0 } else { 1.0 },
                    if bits & 2 != 0 { -1.0 } else { 1.0 },
                    if bits & 4 != 0 { -1.0 } else { 1.0 },
                );
                out.push(Mat4::from_scale(s));
            }
        }
        out
    }
}

/// Which view a reference image faces. Front: image right = +X, up = +Z
/// (seen from -Y). Side: right = +Y, up = +Z (seen from +X). Top: right =
/// +X, up = +Y (seen from +Z).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RefPlane {
    #[default]
    Front,
    Side,
    Top,
}

impl RefPlane {
    pub const ALL: [RefPlane; 3] = [Self::Front, Self::Side, Self::Top];
    pub fn name(self) -> &'static str {
        match self {
            Self::Front => "Front",
            Self::Side => "Side",
            Self::Top => "Top",
        }
    }
    /// (image right, image up, towards the viewer of that view).
    pub fn basis(self) -> (Vec3, Vec3, Vec3) {
        match self {
            Self::Front => (Vec3::X, Vec3::Z, -Vec3::Y),
            Self::Side => (Vec3::Y, Vec3::Z, Vec3::X),
            Self::Top => (Vec3::X, Vec3::Y, Vec3::Z),
        }
    }
    pub fn index(self) -> u32 {
        self as u32
    }
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Side,
            2 => Self::Top,
            _ => Self::Front,
        }
    }
}

/// A picture placed in the scene to model over. The original encoded file
/// (PNG / JPEG) is kept so `.nodrix` files are self-contained; decoded pixels
/// live only on the GPU.
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceImage {
    /// Stable key (for the renderer and undo), unique within the scene.
    pub id: u32,
    pub name: String,
    pub data: Arc<[u8]>,
    pub plane: RefPlane,
    /// Centre in world space.
    pub center: Vec3,
    /// Width in world units; height follows the image aspect.
    pub width: f32,
    /// Height / width of the image.
    pub aspect: f32,
    pub opacity: f32,
    pub visible: bool,
    pub on_top: bool,
    pub flip: bool,
}

impl ReferenceImage {
    pub fn new(id: u32, name: impl Into<String>, data: Arc<[u8]>, plane: RefPlane, aspect: f32) -> Self {
        let width = 4.0;
        let (_, _, toward) = plane.basis();
        Self {
            id,
            name: name.into(),
            data,
            plane,
            // Behind the model as seen from the reference's view.
            center: -toward * 2.0,
            width,
            aspect,
            opacity: 0.6,
            visible: true,
            on_top: false,
            flip: false,
        }
    }

    /// Maps the unit quad [-0.5, 0.5]^2 to world space.
    pub fn matrix(&self) -> Mat4 {
        let (r, u, n) = self.plane.basis();
        let r = if self.flip { -r } else { r };
        Mat4::from_cols(
            (r * self.width).extend(0.0),
            (u * self.width * self.aspect).extend(0.0),
            n.extend(0.0),
            self.center.extend(1.0),
        )
    }
}
impl SceneObject {
    pub fn new(name: impl Into<String>, mesh: Option<MeshId>) -> Self {
        Self {
            name: name.into(),
            mesh,
            parent: None,
            transform: Transform::default(),
            visible: true,
            alive: true,
            copy_on_write: false,
            material: 0,
            smooth: false,
            mirror: Mirror::default(),
            subdivision: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MeshSlot {
    pub mesh: Mesh,
    /// Number of live objects referencing this mesh.
    pub users: u32,
}

#[derive(Clone, Debug)]
pub struct Scene {
    pub objects: Vec<SceneObject>,
    pub meshes: Vec<Option<MeshSlot>>,
    pub materials: Vec<Material>,
    pub references: Vec<ReferenceImage>,
    /// Export target saved with the project (Budget card); `None` = no target.
    pub budget: Option<ExportBudget>,
}

/// A triangle and file-size target for exports, saved with the project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportBudget {
    pub preset: BudgetPreset,
    pub max_triangles: u64,
    /// Maximum `.glb` file size in bytes.
    pub max_bytes: u64,
}

/// Which preset the limits came from (stored as a number in `.nodrix`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetPreset {
    Mobile = 1,
    Web = 2,
    Pc = 3,
    Custom = 4,
}

impl BudgetPreset {
    /// Unknown codes (from newer files) read as Custom: the limits still apply.
    pub fn from_code(c: u8) -> Self {
        match c {
            1 => Self::Mobile,
            2 => Self::Web,
            3 => Self::Pc,
            _ => Self::Custom,
        }
    }
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SceneMemory {
    pub mesh_bytes: usize,
    pub shared_mesh_saved_bytes: usize,
    pub object_bytes: usize,
    pub meshes: usize,
    pub objects: usize,
    /// Encoded reference image files kept for saving.
    pub reference_bytes: usize,
}

impl Scene {
    pub fn next_reference_id(&self) -> u32 {
        self.references.iter().map(|r| r.id + 1).max().unwrap_or(1)
    }

    pub fn new() -> Self {
        Self { objects: Vec::new(), meshes: Vec::new(), materials: vec![Material::default()], references: Vec::new(), budget: None }
    }

    pub fn add_mesh(&mut self, mesh: Mesh) -> MeshId {
        self.meshes.push(Some(MeshSlot { mesh, users: 0 }));
        MeshId(self.meshes.len() as u32 - 1)
    }

    pub fn add_object(&mut self, object: SceneObject) -> ObjectId {
        if let Some(m) = object.mesh {
            if let Some(slot) = self.meshes[m.0 as usize].as_mut() {
                slot.users += 1;
            }
        }
        self.objects.push(object);
        ObjectId(self.objects.len() as u32 - 1)
    }

    pub fn add_mesh_object(&mut self, name: impl Into<String>, mesh: Mesh) -> ObjectId {
        let id = self.add_mesh(mesh);
        self.add_object(SceneObject::new(name, Some(id)))
    }

    pub fn object(&self, id: ObjectId) -> &SceneObject {
        &self.objects[id.0 as usize]
    }
    pub fn object_mut(&mut self, id: ObjectId) -> &mut SceneObject {
        &mut self.objects[id.0 as usize]
    }

    pub fn is_live(&self, id: ObjectId) -> bool {
        self.objects.get(id.0 as usize).is_some_and(|o| o.alive)
    }

    pub fn live_objects(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.objects.iter().enumerate().filter(|(_, o)| o.alive).map(|(i, _)| ObjectId(i as u32))
    }

    pub fn mesh(&self, id: MeshId) -> Option<&Mesh> {
        self.meshes.get(id.0 as usize)?.as_ref().map(|s| &s.mesh)
    }
    pub fn mesh_mut(&mut self, id: MeshId) -> Option<&mut Mesh> {
        self.meshes.get_mut(id.0 as usize)?.as_mut().map(|s| &mut s.mesh)
    }
    pub fn mesh_users(&self, id: MeshId) -> u32 {
        self.meshes.get(id.0 as usize).and_then(|s| s.as_ref()).map_or(0, |s| s.users)
    }

    pub fn object_mesh(&self, id: ObjectId) -> Option<&Mesh> {
        self.object(id).mesh.and_then(|m| self.mesh(m))
    }

    /// World matrix including parents (cycles are cut defensively).
    pub fn world_matrix(&self, id: ObjectId) -> Mat4 {
        let mut m = self.object(id).transform.matrix();
        let mut cur = self.object(id).parent;
        let mut guard = 0;
        while let Some(p) = cur {
            if guard > self.objects.len() || !self.is_live(p) {
                break;
            }
            m = self.object(p).transform.matrix() * m;
            cur = self.object(p).parent;
            guard += 1;
        }
        m
    }

    pub fn parent_world_matrix(&self, id: ObjectId) -> Mat4 {
        match self.object(id).parent {
            Some(p) if self.is_live(p) => self.world_matrix(p),
            _ => Mat4::IDENTITY,
        }
    }

    /// True if making `parent` the parent of `child` would form a cycle.
    pub fn would_cycle(&self, child: ObjectId, parent: ObjectId) -> bool {
        let mut cur = Some(parent);
        let mut guard = 0;
        while let Some(p) = cur {
            if p == child {
                return true;
            }
            cur = self.object(p).parent;
            guard += 1;
            if guard > self.objects.len() {
                return true;
            }
        }
        false
    }

    pub(crate) fn set_alive(&mut self, id: ObjectId, alive: bool) {
        let o = &mut self.objects[id.0 as usize];
        if o.alive == alive {
            return;
        }
        o.alive = alive;
        if let Some(m) = o.mesh {
            if let Some(slot) = self.meshes[m.0 as usize].as_mut() {
                if alive {
                    slot.users += 1
                } else {
                    slot.users -= 1
                }
            }
        }
    }

    /// Point a live object at another mesh, keeping user counts right.
    pub fn reassign_mesh(&mut self, id: ObjectId, mesh: MeshId) {
        let alive = self.object(id).alive;
        if let Some(old) = self.object(id).mesh {
            if alive {
                if let Some(s) = self.meshes[old.0 as usize].as_mut() {
                    s.users -= 1;
                }
            }
        }
        if alive {
            if let Some(s) = self.meshes[mesh.0 as usize].as_mut() {
                s.users += 1;
            }
        }
        self.object_mut(id).mesh = Some(mesh);
    }

    /// Copy-on-write: if `id` shares its mesh under copy-on-write, give it a
    /// private copy. Returns the new mesh id when a copy was made.
    pub fn make_mesh_unique(&mut self, id: ObjectId) -> Option<MeshId> {
        let o = self.object(id);
        let m = o.mesh?;
        if !o.copy_on_write || self.mesh_users(m) <= 1 {
            self.object_mut(id).copy_on_write = false;
            return None;
        }
        let copy = self.mesh(m)?.clone();
        let new_id = self.add_mesh(copy);
        self.meshes[m.0 as usize].as_mut().unwrap().users -= 1;
        self.meshes[new_id.0 as usize].as_mut().unwrap().users = 1;
        let o = self.object_mut(id);
        o.mesh = Some(new_id);
        o.copy_on_write = false;
        Some(new_id)
    }

    /// Duplicate an object. `linked` shares the mesh permanently; otherwise
    /// it is shared copy-on-write (no geometry is copied yet).
    pub fn duplicate(&mut self, id: ObjectId, linked: bool) -> ObjectId {
        let mut o = self.object(id).clone();
        o.name = format!("{}.copy", o.name);
        o.copy_on_write = !linked;
        if !linked {
            self.object_mut(id).copy_on_write = true;
        }
        self.add_object(o)
    }

    pub fn memory(&self) -> SceneMemory {
        let mut s = SceneMemory::default();
        for slot in self.meshes.iter().flatten() {
            let b = slot.mesh.memory().total();
            s.mesh_bytes += b;
            s.meshes += 1;
            if slot.users > 1 {
                s.shared_mesh_saved_bytes += b * (slot.users as usize - 1);
            }
        }
        s.objects = self.objects.iter().filter(|o| o.alive).count();
        s.object_bytes = self.objects.capacity() * std::mem::size_of::<SceneObject>()
            + self.objects.iter().map(|o| o.name.capacity()).sum::<usize>();
        s.reference_bytes = self.references.iter().map(|r| r.data.len()).sum();
        s
    }

    /// Release meshes no live object uses (e.g. after loading or clearing
    /// history). Undo commands must not reference them afterwards.
    pub fn collect_unused_meshes(&mut self) -> usize {
        let mut n = 0;
        for slot in &mut self.meshes {
            if slot.as_ref().is_some_and(|s| s.users == 0) {
                *slot = None;
                n += 1;
            }
        }
        n
    }

    pub fn unique_name(&self, base: &str) -> String {
        let taken = |n: &str| self.objects.iter().any(|o| o.alive && o.name == n);
        if !taken(base) {
            return base.to_string();
        }
        (1..).map(|i| format!("{base}.{i:03}")).find(|n| !taken(n)).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_geometry::primitives::cube;

    #[test]
    fn copy_on_write_duplicate() {
        let mut s = Scene::new();
        let a = s.add_mesh_object("Cube", cube(1.0));
        let b = s.duplicate(a, false);
        let m = s.object(a).mesh.unwrap();
        assert_eq!(s.object(b).mesh, Some(m));
        assert_eq!(s.mesh_users(m), 2);
        assert!(s.memory().shared_mesh_saved_bytes > 0);
        let nm = s.make_mesh_unique(b).unwrap();
        assert_ne!(nm, m);
        assert_eq!(s.mesh_users(m), 1);
        assert_eq!(s.mesh_users(nm), 1);
        // Linked duplicates stay shared.
        let c = s.duplicate(a, true);
        assert_eq!(s.make_mesh_unique(c), None);
        assert_eq!(s.object(c).mesh, Some(m));
    }

    #[test]
    fn hierarchy() {
        let mut s = Scene::new();
        let a = s.add_mesh_object("A", cube(1.0));
        let b = s.add_mesh_object("B", cube(1.0));
        s.object_mut(a).transform.translation = Vec3::X;
        s.object_mut(b).parent = Some(a);
        s.object_mut(b).transform.translation = Vec3::Y;
        let w = s.world_matrix(b).transform_point3(Vec3::ZERO);
        assert_eq!(w, Vec3::new(1.0, 1.0, 0.0));
        assert!(s.would_cycle(a, b));
    }
}
