//! Undoable scene commands. Each stores a delta, never a scene snapshot.

use crate::{Material, MeshId, Mirror, ObjectId, ReferenceImage, Scene, Transform};
use nodrix_core::undo::Command;
use nodrix_geometry::{Mesh, MeshPatch};
use nodrix_operations::PositionDelta;

pub enum SceneCommand {
    Transforms { label: String, items: Vec<(ObjectId, Transform, Transform)> },
    MeshPositions { label: String, mesh: MeshId, delta: PositionDelta },
    MeshTopology { label: String, mesh: MeshId, patch: MeshPatch },
    /// Objects added (and the meshes created for them). While undone, the
    /// created meshes live here instead of in the scene.
    AddObjects { label: String, objects: Vec<ObjectId>, created: Vec<(MeshId, Option<Mesh>)> },
    /// Objects deleted. Meshes left without users move into the command.
    DeleteObjects { label: String, objects: Vec<ObjectId>, stashed: Vec<(MeshId, Mesh)> },
    /// Copy-on-write split: `object` moved from shared mesh `before` to its
    /// private copy `after`. While undone, the copy lives here.
    MakeUnique { object: ObjectId, before: MeshId, after: MeshId, stashed: Option<Mesh> },
    Material { index: u32, before: Material, after: Material },
    ObjectMaterial { object: ObjectId, before: u32, after: u32 },
    Rename { object: ObjectId, before: String, after: String },
    Visibility { object: ObjectId, visible: bool },
    Smooth { object: ObjectId, smooth: bool },
    Mirror { object: ObjectId, before: Mirror, after: Mirror },
    Subdivision { object: ObjectId, before: u8, after: u8 },
    /// Reference image list before / after (image bytes are shared).
    References { label: String, before: Vec<ReferenceImage>, after: Vec<ReferenceImage> },
    Parent { object: ObjectId, before: (Option<ObjectId>, Transform), after: (Option<ObjectId>, Transform) },
    /// Several commands that undo and redo as one step.
    Batch { label: String, cmds: Vec<SceneCommand> },
}

fn mesh_err(id: MeshId) -> String {
    format!("mesh {} no longer exists", id.0)
}

fn stash_unused(scene: &mut Scene, objects: &[ObjectId]) -> Vec<(MeshId, Mesh)> {
    let mut out = Vec::new();
    for &o in objects {
        if let Some(m) = scene.object(o).mesh {
            if scene.mesh_users(m) == 0 {
                if let Some(slot) = scene.meshes[m.0 as usize].take() {
                    out.push((m, slot.mesh));
                }
            }
        }
    }
    out
}

impl SceneCommand {
    /// Delete objects now and return the command that undoes it.
    pub fn delete_objects(scene: &mut Scene, objects: Vec<ObjectId>) -> Self {
        for &o in &objects {
            scene.set_alive(o, false);
        }
        let stashed = stash_unused(scene, &objects);
        SceneCommand::DeleteObjects { label: format!("Delete {} object(s)", objects.len()), objects, stashed }
    }
}

impl Command<Scene> for SceneCommand {
    fn undo(&mut self, s: &mut Scene) -> Result<(), String> {
        match self {
            Self::Batch { cmds, .. } => {
                for c in cmds.iter_mut().rev() {
                    c.undo(s)?;
                }
            }
            Self::Transforms { items, .. } => {
                for (o, before, _) in items {
                    s.object_mut(*o).transform = *before;
                }
            }
            Self::MeshPositions { mesh, delta, .. } => delta.apply_old(s.mesh_mut(*mesh).ok_or(mesh_err(*mesh))?),
            Self::MeshTopology { mesh, patch, .. } => {
                s.mesh_mut(*mesh).ok_or(mesh_err(*mesh))?.revert_patch(patch).map_err(|e| e.to_string())?
            }
            Self::AddObjects { objects, created, .. } => {
                for &o in objects.iter() {
                    s.set_alive(o, false);
                }
                for (id, store) in created.iter_mut() {
                    if let Some(slot) = s.meshes[id.0 as usize].take() {
                        *store = Some(slot.mesh);
                    }
                }
            }
            Self::DeleteObjects { objects, stashed, .. } => {
                for (id, mesh) in stashed.drain(..) {
                    s.meshes[id.0 as usize] = Some(crate::MeshSlot { mesh, users: 0 });
                }
                for &o in objects.iter() {
                    s.set_alive(o, true);
                }
            }
            Self::MakeUnique { object, before, after, stashed } => {
                s.reassign_mesh(*object, *before);
                s.object_mut(*object).copy_on_write = true;
                if s.mesh_users(*after) == 0 {
                    *stashed = s.meshes[after.0 as usize].take().map(|m| m.mesh);
                }
            }
            Self::Material { index, before, .. } => s.materials[*index as usize] = before.clone(),
            Self::ObjectMaterial { object, before, .. } => s.object_mut(*object).material = *before,
            Self::Rename { object, before, .. } => s.object_mut(*object).name = before.clone(),
            Self::Visibility { object, visible } => s.object_mut(*object).visible = !*visible,
            Self::Smooth { object, smooth } => s.object_mut(*object).smooth = !*smooth,
            Self::Mirror { object, before, .. } => s.object_mut(*object).mirror = *before,
            Self::Subdivision { object, before, .. } => s.object_mut(*object).subdivision = *before,
            Self::References { before, .. } => s.references = before.clone(),
            Self::Parent { object, before, .. } => {
                let o = s.object_mut(*object);
                (o.parent, o.transform) = *before;
            }
        }
        Ok(())
    }

    fn redo(&mut self, s: &mut Scene) -> Result<(), String> {
        match self {
            Self::Batch { cmds, .. } => {
                for c in cmds.iter_mut() {
                    c.redo(s)?;
                }
            }
            Self::Transforms { items, .. } => {
                for (o, _, after) in items {
                    s.object_mut(*o).transform = *after;
                }
            }
            Self::MeshPositions { mesh, delta, .. } => delta.apply_new(s.mesh_mut(*mesh).ok_or(mesh_err(*mesh))?),
            Self::MeshTopology { mesh, patch, .. } => {
                s.mesh_mut(*mesh).ok_or(mesh_err(*mesh))?.apply_patch(patch).map_err(|e| e.to_string())?
            }
            Self::AddObjects { objects, created, .. } => {
                for (id, store) in created.iter_mut() {
                    if let Some(mesh) = store.take() {
                        s.meshes[id.0 as usize] = Some(crate::MeshSlot { mesh, users: 0 });
                    }
                }
                for &o in objects.iter() {
                    s.set_alive(o, true);
                }
            }
            Self::DeleteObjects { objects, stashed, .. } => {
                for &o in objects.iter() {
                    s.set_alive(o, false);
                }
                *stashed = stash_unused(s, objects);
            }
            Self::MakeUnique { object, after, stashed, .. } => {
                if let Some(mesh) = stashed.take() {
                    s.meshes[after.0 as usize] = Some(crate::MeshSlot { mesh, users: 0 });
                }
                s.reassign_mesh(*object, *after);
                s.object_mut(*object).copy_on_write = false;
            }
            Self::Material { index, after, .. } => s.materials[*index as usize] = after.clone(),
            Self::ObjectMaterial { object, after, .. } => s.object_mut(*object).material = *after,
            Self::Rename { object, after, .. } => s.object_mut(*object).name = after.clone(),
            Self::Visibility { object, visible } => s.object_mut(*object).visible = *visible,
            Self::Smooth { object, smooth } => s.object_mut(*object).smooth = *smooth,
            Self::Mirror { object, after, .. } => s.object_mut(*object).mirror = *after,
            Self::Subdivision { object, after, .. } => s.object_mut(*object).subdivision = *after,
            Self::References { after, .. } => s.references = after.clone(),
            Self::Parent { object, after, .. } => {
                let o = s.object_mut(*object);
                (o.parent, o.transform) = *after;
            }
        }
        Ok(())
    }

    fn size_bytes(&self) -> usize {
        let base = std::mem::size_of::<Self>();
        base + match self {
            Self::Transforms { items, .. } => items.capacity() * std::mem::size_of::<(ObjectId, Transform, Transform)>(),
            Self::MeshPositions { delta, .. } => delta.size_bytes(),
            Self::MeshTopology { patch, .. } => patch.size_bytes(),
            Self::AddObjects { objects, created, .. } => {
                objects.capacity() * 4
                    + created.iter().map(|(_, m)| m.as_ref().map_or(0, |m| m.memory().total())).sum::<usize>()
            }
            Self::DeleteObjects { objects, stashed, .. } => {
                objects.capacity() * 4 + stashed.iter().map(|(_, m)| m.memory().total()).sum::<usize>()
            }
            Self::MakeUnique { stashed, .. } => stashed.as_ref().map_or(0, |m| m.memory().total()),
            Self::Material { before, after, .. } => before.name.capacity() + after.name.capacity(),
            Self::Rename { before, after, .. } => before.capacity() + after.capacity(),
            Self::Batch { cmds, .. } => cmds.iter().map(|c| c.size_bytes()).sum(),
            Self::References { before, after, .. } => {
                // Image bytes only count once nothing else holds them.
                let held = |r: &ReferenceImage| if std::sync::Arc::strong_count(&r.data) <= 2 { r.data.len() } else { 0 };
                (before.len() + after.len()) * std::mem::size_of::<ReferenceImage>()
                    + before.iter().filter(|b| !after.iter().any(|a| a.id == b.id)).map(held).sum::<usize>()
            }
            _ => 0,
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::Transforms { label, .. }
            | Self::MeshPositions { label, .. }
            | Self::MeshTopology { label, .. }
            | Self::AddObjects { label, .. }
            | Self::DeleteObjects { label, .. }
            | Self::References { label, .. }
            | Self::Batch { label, .. } => label,
            Self::Mirror { .. } => "Mirror modifier",
            Self::Subdivision { .. } => "Subdivision level",
            Self::MakeUnique { .. } => "Make mesh unique",
            Self::Material { .. } => "Edit material",
            Self::ObjectMaterial { .. } => "Assign material",
            Self::Rename { .. } => "Rename",
            Self::Visibility { .. } => "Toggle visibility",
            Self::Smooth { .. } => "Shading",
            Self::Parent { .. } => "Set parent",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodrix_core::undo::History;
    use nodrix_geometry::primitives::cube;

    #[test]
    fn add_delete_undo_cycle() {
        let mut s = Scene::new();
        let mut h: History<Scene, SceneCommand> = History::new(1 << 30, 100);
        let a = s.add_mesh_object("A", cube(1.0));
        let m = s.object(a).mesh.unwrap();
        h.push(SceneCommand::AddObjects { label: "Add".into(), objects: vec![a], created: vec![(m, None)] });
        let cmd = SceneCommand::delete_objects(&mut s, vec![a]);
        assert!(s.mesh(m).is_none(), "mesh memory moved into the undo command");
        assert!(cmd.size_bytes() > 100);
        h.push(cmd);
        h.undo(&mut s).unwrap().unwrap();
        assert!(s.is_live(a) && s.mesh(m).is_some());
        h.undo(&mut s).unwrap().unwrap();
        assert!(!s.is_live(a) && s.mesh(m).is_none());
        h.redo(&mut s).unwrap().unwrap();
        h.redo(&mut s).unwrap().unwrap();
        assert!(!s.is_live(a));
        h.undo(&mut s).unwrap().unwrap();
        assert_eq!(s.mesh_users(m), 1);
    }
}
