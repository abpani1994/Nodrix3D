//! Modelling aids: the live Subdivision Surface modifier, edge/face loop
//! selection and proportional editing.

use crate::app::{NodrixApp, Mode};
use eframe::egui;
use nodrix_geometry::Mesh;
use nodrix_operations::{loops, subdivide, SelectMode};
use nodrix_scene::{MeshId, ObjectId, SceneCommand, MAX_SUBDIVISION};
use nodrix_core::undo::Command;
use std::collections::HashMap;

/// GPU keys of evaluated (subdivided) meshes live above every scene mesh id.
pub const EVAL_KEY: u64 = 1 << 40;

/// Display copy of a mesh after its subdivision modifier.
pub struct SubsurfEval {
    level: u8,
    topology_revision: u64,
    signature: u64,
    pub mesh: Mesh,
    used: bool,
}

#[derive(Default)]
pub struct SubsurfCache {
    entries: HashMap<MeshId, SubsurfEval>,
}

/// Cheap fingerprint of a mesh's positions: catches any vertex move.
pub(crate) fn signature(m: &Mesh) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in &m.geometry.positions {
        for x in [p.x, p.y, p.z] {
            h = (h ^ x.to_bits() as u64).wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

impl SubsurfCache {
    /// Bring the evaluated copy of `cage` at `level` up to date and return
    /// its GPU key. Pure position edits keep the evaluated topology and only
    /// refresh positions, so dragging stays a buffer update, not a rebuild.
    pub fn evaluate(&mut self, mid: MeshId, cage: &Mesh, level: u8) -> Option<u64> {
        let sig = signature(cage);
        let hit = self.entries.get(&mid).is_some_and(|e| {
            e.level == level && e.topology_revision == cage.topology_revision && e.signature == sig
        });
        if !hit {
            let mut m = cage.clone();
            m.attributes.normals = None;
            for _ in 0..level {
                subdivide::catmull_clark(&mut m).ok()?;
            }
            match self.entries.get_mut(&mid) {
                Some(e) if e.level == level && e.topology_revision == cage.topology_revision
                    && e.mesh.vertex_count() == m.vertex_count() =>
                {
                    e.mesh.geometry.positions = m.geometry.positions;
                    e.mesh.mark_all_positions_dirty();
                    e.signature = sig;
                }
                _ => {
                    self.entries.insert(
                        mid,
                        SubsurfEval { level, topology_revision: cage.topology_revision, signature: sig, mesh: m, used: true },
                    );
                }
            }
        }
        let e = self.entries.get_mut(&mid)?;
        e.used = true;
        Some(EVAL_KEY | mid.0 as u64)
    }

    pub fn mesh_mut(&mut self, mid: MeshId) -> Option<&mut Mesh> {
        self.entries.get_mut(&mid).map(|e| &mut e.mesh)
    }

    /// Start of a frame: nothing used yet.
    pub fn begin(&mut self) {
        for e in self.entries.values_mut() {
            e.used = false;
        }
    }

    /// End of a frame: drop copies no object displayed.
    pub fn retain_used(&mut self) {
        self.entries.retain(|_, e| e.used);
    }

    pub fn contains_key(&self, key: u64) -> bool {
        key & EVAL_KEY != 0 && self.entries.contains_key(&MeshId((key & !EVAL_KEY) as u32))
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn heap_bytes(&self) -> usize {
        self.entries.values().map(|e| e.mesh.memory().total()).sum()
    }
}

/// Proportional editing (soft falloff) settings, toggled with O.
pub struct Proportional {
    pub enabled: bool,
    /// Falloff radius in world units.
    pub radius: f32,
}

impl Default for Proportional {
    fn default() -> Self {
        Self { enabled: false, radius: 1.0 }
    }
}

impl NodrixApp {
    // ---- subdivision surface ------------------------------------------------------

    pub fn set_subdivision(&mut self, o: ObjectId, level: u8) {
        let level = level.min(MAX_SUBDIVISION);
        let before = self.scene.object(o).subdivision;
        if before != level {
            self.scene.object_mut(o).subdivision = level;
            self.push(SceneCommand::Subdivision { object: o, before, after: level });
            self.info(if level == 0 {
                "Subdivision off".to_string()
            } else {
                format!("Subdivision level {level}: you edit the cage, the smooth surface follows")
            });
        }
    }

    /// Ctrl+0..3: set the level on the active object (or all selected ones).
    pub fn subdivision_shortcut(&mut self, level: u8) {
        let targets: Vec<ObjectId> = match self.mode {
            Mode::Edit => self.edit.as_ref().map(|e| vec![e.object]).unwrap_or_default(),
            Mode::Object => self.selected.iter().copied().filter(|&o| self.scene.is_live(o)).collect(),
        };
        if targets.is_empty() {
            return self.error("Select an object");
        }
        for o in targets {
            self.set_subdivision(o, level);
        }
    }

    /// Bake the modifier into the mesh (one undo step).
    pub fn apply_subdivision(&mut self) {
        let Some(o) = self.active.filter(|&o| self.scene.is_live(o)) else { return self.error("Select an object") };
        let level = self.scene.object(o).subdivision;
        if level == 0 {
            return self.error("Subdivision: set a level first");
        }
        let was_editing = self.edit.as_ref().is_some_and(|e| e.object == o);
        if !was_editing {
            self.enter_edit();
            if self.edit.as_ref().map(|e| e.object) != Some(o) {
                return;
            }
        }
        self.cancel_modal();
        let mid = self.edit.as_ref().unwrap().mesh;
        let mut cmds = Vec::new();
        for _ in 0..level {
            let mesh = self.scene.mesh_mut(mid).unwrap();
            match self.telemetry.measure("Apply subdivision", || subdivide::catmull_clark(mesh)) {
                Ok(r) => cmds.push(SceneCommand::MeshTopology { label: "Apply subdivision".into(), mesh: mid, patch: r.patch }),
                Err(e) => {
                    for c in cmds.iter_mut().rev() {
                        let _ = c.undo(&mut self.scene);
                    }
                    self.refresh_edit();
                    if !was_editing {
                        self.exit_edit();
                    }
                    return self.error(format!("Apply subdivision: {e}"));
                }
            }
        }
        self.scene.object_mut(o).subdivision = 0;
        cmds.push(SceneCommand::Subdivision { object: o, before: level, after: 0 });
        self.push(SceneCommand::Batch { label: "Apply subdivision".into(), cmds });
        self.refresh_edit();
        let faces = self.scene.mesh(mid).map_or(0, |m| m.face_count());
        if !was_editing {
            self.exit_edit();
        }
        self.info(format!("Applied subdivision: mesh now has {faces} faces"));
    }

    pub(crate) fn subdivision_inspector(&mut self, ui: &mut egui::Ui, o: ObjectId) {
        let mut level = self.scene.object(o).subdivision;
        let mut apply = false;
        crate::theme::row(ui, "Subdivision", |ui| {
            if level > 0 {
                apply = crate::theme::plain_button(ui, "Apply").on_hover_text("Bake the smooth surface into the mesh").clicked();
            }
        });
        let names: Vec<String> = (0..=MAX_SUBDIVISION).map(|l| if l == 0 { "Off".to_string() } else { l.to_string() }).collect();
        let items: Vec<(u8, &str)> = (0..=MAX_SUBDIVISION).zip(names.iter().map(String::as_str)).collect();
        crate::theme::segmented(ui, &mut level, &items, Some(ui.available_width()));
        ui.label(egui::RichText::new("Live smoothing (Ctrl+0..3): edit the simple cage, the smooth surface follows").size(12.0).color(crate::theme::palette(ui).secondary));
        self.set_subdivision(o, level);
        if apply {
            self.apply_subdivision();
        }
    }

    // ---- loop selection -----------------------------------------------------------

    /// Select the loop through edge `e` of the edit mesh: an edge loop in
    /// vertex/edge mode, a face loop in face mode.
    pub fn select_loop(&mut self, e: u32, extend: bool) {
        let Some(edit) = &self.edit else { return };
        let mid = edit.mesh;
        let Some(mesh) = self.scene.mesh(mid) else { return };
        let mode = self.select_mode;
        let edit = self.edit.as_mut().unwrap();
        let count = match mode {
            SelectMode::Face => {
                let faces = loops::face_loop(mesh, e);
                if !extend {
                    edit.sel.clear();
                }
                for &f in &faces {
                    edit.sel.faces.insert(f as usize);
                }
                faces.len()
            }
            SelectMode::Edge => {
                let edges = loops::edge_loop(mesh, e);
                if !extend {
                    edit.sel.clear();
                }
                for &x in &edges {
                    edit.sel.edges.insert(x as usize);
                }
                edges.len()
            }
            SelectMode::Vertex => {
                let verts = loops::edge_loop_vertices(mesh, e);
                if !extend {
                    edit.sel.clear();
                }
                for &v in &verts {
                    edit.sel.verts.insert(v as usize);
                }
                verts.len()
            }
        };
        edit.sel.flush(mesh);
        edit.sel_dirty = true;
        let what = match mode {
            SelectMode::Face => "face loop",
            SelectMode::Edge => "edge loop",
            SelectMode::Vertex => "loop vertices",
        };
        self.info(format!("Selected {what}: {count}"));
    }

    // ---- proportional editing -----------------------------------------------------

    pub fn toggle_proportional(&mut self) {
        self.proportional.enabled = !self.proportional.enabled;
        self.info(if self.proportional.enabled {
            format!("Proportional editing on (radius {:.3}): mouse wheel or PgUp/PgDn while moving changes it", self.proportional.radius)
        } else {
            "Proportional editing off".to_string()
        });
    }

    pub fn scale_proportional_radius(&mut self, factor: f32) {
        let r = (self.proportional.radius * factor).clamp(1e-4, 1e5);
        self.proportional.radius = r;
        self.info(format!("Proportional radius {r:.3}"));
    }
}
