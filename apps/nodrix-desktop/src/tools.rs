//! Loop cut, bevel, mirror and reference image actions.

use crate::app::{NodrixApp, Modal, Mode, ParamKind};
use crate::theme;
use eframe::egui;
use nodrix_core::undo::Command;
use nodrix_operations::{bevel, loopcut, mirror};
use nodrix_renderer::MAX_REFERENCE_SIZE;
use nodrix_scene::{Mirror, ObjectId, RefPlane, ReferenceImage, SceneCommand};
use std::sync::Arc;

impl NodrixApp {
    // ---- loop cut & bevel --------------------------------------------------------

    /// Loop cut through `seed_edge` (an edge index; the hovered edge for
    /// Ctrl+R) or, without one, the first selected edge.
    pub fn start_loop_cut(&mut self, seed_edge: Option<u32>, mouse: egui::Pos2) {
        if self.modal.is_some() {
            return;
        }
        let Some((_, _)) = self.edit_target() else { return self.error("Enter edit mode first (Tab)") };
        let edge = seed_edge.or_else(|| self.edit.as_ref().unwrap().sel.selected_edges().first().copied());
        let Some(edge) = edge else {
            return self.error("Loop cut: hover an edge and press Ctrl+R, or select an edge");
        };
        self.loop_cut_from(2 * edge, mouse);
    }

    fn loop_cut_from(&mut self, seed: u32, mouse: egui::Pos2) {
        let Some((mid, model)) = self.edit_target() else { return };
        let cuts = self.loop_cuts;
        let scene = &mut self.scene;
        let r = self.telemetry.measure("Loop cut", || loopcut::loop_cut(scene.mesh_mut(mid).unwrap(), seed, cuts));
        self.begin_param(ParamKind::LoopCut, mid, model, mouse, r, seed, 0.5);
    }

    /// Re-run the active loop cut with more or fewer loops.
    pub fn change_loop_cuts(&mut self, delta: i32) {
        let Some(Modal::Param { kind: ParamKind::LoopCut, seed, start_mouse, .. }) = &self.modal else { return };
        let (seed, start) = (*seed, *start_mouse);
        let n = (self.loop_cuts as i32 + delta).clamp(1, 32) as u32;
        if n == self.loop_cuts {
            return;
        }
        self.loop_cuts = n;
        self.cancel_modal();
        self.loop_cut_from(seed, start);
    }

    pub fn start_bevel(&mut self, mouse: egui::Pos2) {
        if self.modal.is_some() {
            return;
        }
        let Some((mid, model)) = self.edit_target() else { return self.error("Enter edit mode first (Tab)") };
        let edges = self.edit.as_ref().unwrap().sel.selected_edges();
        if edges.is_empty() {
            return self.error("Bevel: select one or more edges");
        }
        let scene = &mut self.scene;
        let r = self.telemetry.measure("Bevel", || bevel::bevel_edges(scene.mesh_mut(mid).unwrap(), &edges));
        self.begin_param(ParamKind::Bevel, mid, model, mouse, r, 0, 0.0);
    }

    // ---- mirror ------------------------------------------------------------------

    pub fn op_symmetrize(&mut self) {
        let (axis, keep) = (self.sym_axis, self.sym_keep_positive);
        self.run_op("Symmetrize", |m, _| mirror::symmetrize(m, axis, keep));
    }

    pub fn set_mirror(&mut self, o: ObjectId, after: Mirror) {
        let before = self.scene.object(o).mirror;
        if before != after {
            self.scene.object_mut(o).mirror = after;
            self.push(SceneCommand::Mirror { object: o, before, after });
        }
    }

    /// Bake the active object's mirror modifier into its mesh (one undo step).
    pub fn apply_mirror(&mut self) {
        let Some(o) = self.active.filter(|&o| self.scene.is_live(o)) else { return self.error("Select an object") };
        let before = self.scene.object(o).mirror;
        if !before.any() {
            return self.error("Mirror: enable an axis first");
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
        let mut failed = None;
        for axis in (0..3).filter(|&a| before.axes[a]) {
            let mesh = self.scene.mesh_mut(mid).unwrap();
            match self.telemetry.measure("Apply mirror", || mirror::mirror_apply(mesh, axis)) {
                Ok(r) => cmds.push(SceneCommand::MeshTopology { label: "Apply mirror".into(), mesh: mid, patch: r.patch }),
                Err(e) => {
                    failed = Some(format!("Apply mirror ({}): {e}", ["X", "Y", "Z"][axis]));
                    break;
                }
            }
        }
        if let Some(msg) = failed {
            for c in cmds.iter_mut().rev() {
                let _ = c.undo(&mut self.scene);
            }
            self.refresh_edit();
            if !was_editing {
                self.exit_edit();
            }
            return self.error(msg);
        }
        let after = Mirror { axes: [false; 3], clip: before.clip };
        self.scene.object_mut(o).mirror = after;
        cmds.push(SceneCommand::Mirror { object: o, before, after });
        self.push(SceneCommand::Batch { label: "Apply mirror".into(), cmds });
        self.refresh_edit();
        let faces = self.scene.mesh(mid).map_or(0, |m| m.face_count());
        if !was_editing {
            self.exit_edit();
        }
        self.info(format!("Applied mirror: mesh now has {faces} faces"));
    }

    /// Keep vertices of a clipped mirror on (or on their side of) the plane.
    pub(crate) fn mirror_clip(&mut self, mesh: nodrix_scene::MeshId, delta: &nodrix_operations::PositionDelta) {
        let Some(e) = &self.edit else { return };
        let m = self.scene.object(e.object).mirror;
        if !m.clip || !m.any() {
            return;
        }
        let Some(mm) = self.scene.mesh_mut(mesh) else { return };
        let eps = mirror::plane_epsilon(mm);
        let (mut lo, mut hi) = (u32::MAX, 0);
        for (i, &v) in delta.indices.iter().enumerate() {
            let old = delta.old[i];
            let mut p = mm.position(v);
            let mut changed = false;
            for a in (0..3).filter(|&a| m.axes[a]) {
                if old[a].abs() <= eps || old[a].signum() != p[a].signum() {
                    p[a] = 0.0;
                    changed = true;
                }
            }
            if changed {
                mm.geometry.positions[v as usize] = p;
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        if lo <= hi {
            mm.mark_positions_dirty(lo, hi);
        }
    }

    // ---- reference images ----------------------------------------------------------

    /// The view the camera is closest to, for placing a new reference.
    fn current_ref_plane(&self) -> RefPlane {
        let d = self.camera.towards_viewer();
        let a = d.abs();
        if a.z >= a.x && a.z >= a.y {
            RefPlane::Top
        } else if a.x >= a.y {
            RefPlane::Side
        } else {
            RefPlane::Front
        }
    }

    pub fn add_reference_dialog(&mut self) {
        let Some(p) = rfd::FileDialog::new().add_filter("Image", &["png", "jpg", "jpeg"]).pick_file() else { return };
        let bytes = match std::fs::read(&p) {
            Ok(b) => b,
            Err(e) => return self.error(format!("Reference image: {e}")),
        };
        let name = p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_else(|| "image".into());
        self.add_reference(name, bytes);
    }

    pub fn add_reference(&mut self, name: String, bytes: Vec<u8>) {
        let img = match image::load_from_memory(&bytes) {
            Ok(i) => i,
            Err(e) => return self.error(format!("Reference image {name}: {e}")),
        };
        let aspect = img.height() as f32 / img.width().max(1) as f32;
        let id = self.scene.next_reference_id();
        let plane = self.current_ref_plane();
        let mut r = ReferenceImage::new(id, name.clone(), Arc::from(bytes), plane, aspect);
        // Size it to the scene so it is visible straight away.
        r.width = (self.camera.distance * 0.6).clamp(1.0, 1000.0);
        let (_, _, toward) = plane.basis();
        r.center = self.camera.target - toward * (r.width * 0.5);
        self.upload_reference(id, img);
        let before = self.scene.references.clone();
        self.scene.references.push(r);
        let after = self.scene.references.clone();
        self.push(SceneCommand::References { label: "Add reference image".into(), before, after });
        self.info(format!("Reference {name} added to the {} view (Numpad: 1 front, 3 side, 7 top)", plane.name()));
    }

    fn upload_reference(&mut self, id: u32, img: image::DynamicImage) {
        let img = if img.width().max(img.height()) > MAX_REFERENCE_SIZE {
            img.resize(MAX_REFERENCE_SIZE, MAX_REFERENCE_SIZE, image::imageops::FilterType::Triangle)
        } else {
            img
        };
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        if let Some(r) = &mut self.renderer {
            r.set_reference_image(id as u64, &rgba, w, h);
        }
    }

    /// Upload references that are not on the GPU yet (after load, undo) and
    /// drop textures of removed ones.
    pub(crate) fn sync_references(&mut self) {
        let missing: Vec<(u32, Arc<[u8]>, String)> = self
            .scene
            .references
            .iter()
            .filter(|r| r.visible && !self.ref_failed.contains(&r.id))
            .filter(|r| !self.renderer.as_ref().is_some_and(|g| g.has_reference(r.id as u64)))
            .map(|r| (r.id, r.data.clone(), r.name.clone()))
            .collect();
        for (id, data, name) in missing {
            match image::load_from_memory(&data) {
                Ok(img) => self.upload_reference(id, img),
                Err(e) => {
                    self.ref_failed.insert(id);
                    self.error(format!("Reference image {name} could not be decoded: {e}"));
                }
            }
        }
        let refs = &self.scene.references;
        if let Some(r) = &mut self.renderer {
            r.retain_references(|k| refs.iter().any(|x| x.id as u64 == k));
        }
    }

    pub(crate) fn references_panel(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui);
        let mut add = false;
        let before = self.scene.references.clone();
        let mut remove = None;
        let mut busy = false;
        let mut changed = false;
        theme::section(ui, "Reference images", |ui| {
            if self.scene.references.is_empty() {
                ui.label(egui::RichText::new("Load a front, side or top picture to model over").color(p.secondary));
            }
            let n = self.scene.references.len();
            for (i, r) in self.scene.references.iter_mut().enumerate() {
                ui.push_id(r.id, |ui| {
                    theme::row(ui, &r.name, |ui| {
                        ui.label(egui::RichText::new(r.plane.name()).color(p.secondary));
                    });
                    changed |= theme::switch_row(ui, "Show", &mut r.visible);
                    changed |= theme::switch_row(ui, "Draw on top", &mut r.on_top);
                    changed |= theme::switch_row(ui, "Flip", &mut r.flip);
                    let mut plane = r.plane;
                    let items: Vec<(RefPlane, &str)> = RefPlane::ALL.iter().map(|&p| (p, p.name())).collect();
                    if theme::segmented(ui, &mut plane, &items, Some(ui.available_width())) {
                        r.plane = plane;
                        r.center = -plane.basis().2 * (r.width * 0.5);
                        changed = true;
                    }
                    theme::row(ui, "Opacity", |ui| {
                        let s = ui.add(egui::Slider::new(&mut r.opacity, 0.0..=1.0));
                        busy |= s.dragged();
                        changed |= s.changed();
                    });
                    theme::row(ui, "Width", |ui| {
                        let s = ui.add(egui::DragValue::new(&mut r.width).speed(0.02).range(0.01..=10000.0).max_decimals(3));
                        busy |= s.dragged() || s.has_focus();
                        changed |= s.changed();
                    });
                    theme::row(ui, "Center", |ui| {
                        for k in (0..3).rev() {
                            let s = ui.add_sized([58.0, 26.0], egui::DragValue::new(&mut r.center[k]).speed(0.02).max_decimals(3));
                            busy |= s.dragged() || s.has_focus();
                            changed |= s.changed();
                        }
                    });
                    if theme::destructive_row(ui, "Remove image", "").clicked() {
                        remove = Some(i);
                    }
                    if i + 1 < n {
                        theme::hairline(ui);
                    }
                });
            }
            ui.add_space(2.0);
            add = ui.add(theme::tinted(ui, "Add image…")).clicked();
        });
        if add {
            self.add_reference_dialog();
        }
        if let Some(i) = remove {
            self.scene.references.remove(i);
            let after = self.scene.references.clone();
            let start = self.ref_start.take().unwrap_or(before);
            self.push(SceneCommand::References { label: "Remove reference image".into(), before: start, after });
            return;
        }
        if changed && self.ref_start.is_none() {
            self.ref_start = Some(before);
        }
        if !busy && ui.ctx().dragged_id().is_none() {
            if let Some(start) = self.ref_start.take() {
                if start != self.scene.references {
                    let after = self.scene.references.clone();
                    self.push(SceneCommand::References { label: "Edit reference image".into(), before: start, after });
                }
            }
        }
    }

    pub(crate) fn mirror_inspector(&mut self, ui: &mut egui::Ui, o: ObjectId) {
        let p = theme::palette(ui);
        let mut m = self.scene.object(o).mirror;
        theme::row(ui, "Mirror", |ui| {
            // Right-to-left row: add Z, Y, X so they read X Y Z.
            for (a, n) in ["X", "Y", "Z"].iter().enumerate().rev() {
                theme::chip(ui, &mut m.axes[a], n);
            }
        });
        if m.any() {
            theme::switch_row(ui, "Clip at center", &mut m.clip);
        }
        self.set_mirror(o, m);
        if m.any() {
            ui.horizontal(|ui| {
                if ui.add(theme::tinted(ui, "Apply mirror")).on_hover_text("Bake the mirrored half into the mesh").clicked() {
                    self.apply_mirror();
                }
                if self.mode == Mode::Edit {
                    ui.label(egui::RichText::new("Model one half; the other follows").size(12.0).color(p.secondary));
                }
            });
        }
    }
}
