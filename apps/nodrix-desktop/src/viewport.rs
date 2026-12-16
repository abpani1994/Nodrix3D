//! Viewport: input, picking, modal tools and GPU rendering.

use crate::app::{NodrixApp, Modal, Mode, ParamKind, TransformData, TransformKind};
use eframe::egui::{self, Key, PointerButton, Pos2, Sense};
use nodrix_core::math::{Mat3, Mat4, Quat, Vec2, Vec3};
use nodrix_operations::pick::{self, Ray};
use nodrix_operations::SelectMode;
use nodrix_renderer::{DrawItem, EditOverlay, FrameDesc, RefDraw, ShadingMode};
use nodrix_scene::ObjectId;

const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];

/// Screen-space helpers for one frame.
pub struct View {
    pub rect: egui::Rect,
    pub view_proj: Mat4,
    pub aspect: f32,
}

impl View {
    pub fn project(&self, world: Vec3) -> Option<Vec2> {
        let c = self.view_proj * world.extend(1.0);
        if c.w <= 1e-6 {
            return None;
        }
        let n = c.truncate() / c.w;
        Some(Vec2::new(
            self.rect.min.x + (n.x * 0.5 + 0.5) * self.rect.width(),
            self.rect.min.y + (0.5 - n.y * 0.5) * self.rect.height(),
        ))
    }
    pub fn ndc(&self, p: Pos2) -> Vec2 {
        Vec2::new(
            (p.x - self.rect.min.x) / self.rect.width() * 2.0 - 1.0,
            1.0 - (p.y - self.rect.min.y) / self.rect.height() * 2.0,
        )
    }
}

fn v2(p: Pos2) -> Vec2 {
    Vec2::new(p.x, p.y)
}

/// Closest-point parameter on line (o, d) to ray (ro, rd).
fn line_param(o: Vec3, d: Vec3, ro: Vec3, rd: Vec3) -> f32 {
    let w = o - ro;
    let a = d.dot(d);
    let b = d.dot(rd);
    let c = rd.dot(rd);
    let dd = d.dot(w);
    let e = rd.dot(w);
    let den = a * c - b * b;
    if den.abs() < 1e-9 {
        0.0
    } else {
        (b * e - c * dd) / den
    }
}

impl NodrixApp {
    fn view(&self, rect: egui::Rect) -> View {
        let aspect = rect.width().max(1.0) / rect.height().max(1.0);
        View { rect, view_proj: self.camera.proj(aspect) * self.camera.view(), aspect }
    }

    fn world_ray(&self, v: &View, p: Pos2) -> (Vec3, Vec3) {
        self.camera.ray(v.ndc(p), v.aspect)
    }

    pub fn viewport_ui(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        self.viewport_rect = rect;
        let v = self.view(rect);
        let ctx = ui.ctx().clone();
        let hover = resp.hover_pos();
        if let Some(p) = ctx.input(|i| i.pointer.latest_pos()) {
            self.last_mouse = p;
        }

        self.handle_keys(&ctx, &v);
        self.handle_mouse(&ctx, &resp, &v, hover);
        self.update_modal(&ctx, &v);

        self.render(&ctx, rect);
        if let Some((tex, _)) = self.texture {
            // The 3D view is a rounded card like the panels around it.
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter().add(egui::epaint::RectShape::filled(rect, 14, egui::Color32::WHITE).with_texture(tex, uv));
        }
        self.paint_overlays(ui, &v);
    }

    // ---- keyboard ------------------------------------------------------------------

    fn handle_keys(&mut self, ctx: &egui::Context, v: &View) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let mouse = self.last_mouse;
        let (mods, pressed, text): (egui::Modifiers, Vec<Key>, String) = ctx.input_mut(|i| {
            let tab = std::mem::take(&mut self.pending_tab);
            let mut keys: Vec<Key> = i
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key { key, pressed: true, repeat: false, .. } => Some(*key),
                    _ => None,
                })
                .collect();
            if tab {
                keys.push(Key::Tab);
            }
            let text: String = i
                .events
                .iter()
                .filter_map(|e| if let egui::Event::Text(t) = e { Some(t.clone()) } else { None })
                .collect();
            (i.modifiers, keys, text)
        });

        // Modal tools consume input first.
        if self.modal.is_some() {
            for k in &pressed {
                match k {
                    Key::Escape => return self.cancel_modal(),
                    Key::Enter => return self.confirm_modal(),
                    Key::PageUp | Key::PageDown => {
                        let up = *k == Key::PageUp;
                        if matches!(self.modal, Some(Modal::Transform { .. })) {
                            if self.proportional.enabled {
                                self.scale_proportional_radius(if up { 1.15 } else { 1.0 / 1.15 });
                            }
                        } else {
                            return self.change_loop_cuts(if up { 1 } else { -1 });
                        }
                    }
                    Key::X | Key::Y | Key::Z => {
                        let a = match k {
                            Key::X => 0,
                            Key::Y => 1,
                            _ => 2,
                        };
                        if let Some(Modal::Transform { axis, .. }) = &mut self.modal {
                            *axis = if *axis == Some(a) { None } else { Some(a) };
                        }
                    }
                    Key::Backspace => match &mut self.modal {
                        Some(Modal::Transform { numeric, .. }) | Some(Modal::Param { numeric, .. }) => {
                            numeric.pop();
                        }
                        None => {}
                    },
                    _ => {}
                }
            }
            for ch in text.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-') {
                match &mut self.modal {
                    Some(Modal::Transform { numeric, .. }) | Some(Modal::Param { numeric, .. }) => numeric.push(ch),
                    None => {}
                }
            }
            return;
        }

        let cmd = mods.command || mods.ctrl;
        for k in pressed {
            match k {
                Key::Num0 if cmd => self.subdivision_shortcut(0),
                Key::Num1 if cmd => self.subdivision_shortcut(1),
                Key::Num2 if cmd => self.subdivision_shortcut(2),
                Key::Num3 if cmd => self.subdivision_shortcut(3),
                Key::O if !cmd && self.mode == Mode::Edit => self.toggle_proportional(),
                Key::Z if cmd && mods.shift => self.redo(),
                Key::Z if cmd => self.undo(),
                Key::Y if cmd => self.redo(),
                Key::Z if mods.alt => self.xray = !self.xray,
                Key::S if cmd && mods.shift => self.save(true),
                Key::S if cmd => self.save(false),
                Key::O if cmd => self.open_dialog(),
                Key::N if cmd => self.new_scene(),
                Key::F1 => self.show_help = !self.show_help,
                Key::Tab => self.toggle_edit(),
                Key::R if cmd && self.mode == Mode::Edit => {
                    let e = self.hovered_edge(v, mouse);
                    self.start_loop_cut(e, mouse)
                }
                Key::B if cmd && self.mode == Mode::Edit => self.start_bevel(mouse),
                Key::G => self.start_transform(TransformKind::Move, mouse),
                Key::R => self.start_transform(TransformKind::Rotate, mouse),
                Key::S => self.start_transform(TransformKind::Scale, mouse),
                Key::E if self.mode == Mode::Edit => self.start_param(ParamKind::Extrude, mouse),
                Key::I if self.mode == Mode::Edit => self.start_param(ParamKind::Inset, mouse),
                Key::M if self.mode == Mode::Edit => self.op_merge_center(),
                Key::A if mods.alt => {
                    self.selected.clear();
                    if let Some(e) = &mut self.edit {
                        e.sel.clear();
                        e.sel_dirty = true;
                    }
                }
                Key::A => self.select_all_toggle(),
                Key::X | Key::Delete => self.op_delete(),
                Key::D if mods.shift || mods.alt => {
                    if self.mode == Mode::Object && self.duplicate_selected(mods.alt) {
                        self.start_transform(TransformKind::Move, mouse);
                    }
                }
                Key::F | Key::Period => self.frame_selected(),
                Key::Home => self.frame_all(),
                Key::Num1 if self.mode == Mode::Edit && !mods.alt => self.set_select_mode(SelectMode::Vertex),
                Key::Num2 if self.mode == Mode::Edit && !mods.alt => self.set_select_mode(SelectMode::Edge),
                Key::Num3 if self.mode == Mode::Edit && !mods.alt => self.set_select_mode(SelectMode::Face),
                Key::Num1 => self.camera.set_view(-90.0, 0.0),
                Key::Num3 => self.camera.set_view(0.0, 0.0),
                Key::Num7 => self.camera.set_view(-90.0, 90.0),
                Key::Num5 => self.camera.ortho = !self.camera.ortho,
                _ => {}
            }
        }
    }

    /// Edge of the edit mesh under the cursor.
    fn hovered_edge(&self, v: &View, p: Pos2) -> Option<u32> {
        let e = self.edit.as_ref()?;
        let model = self.scene.world_matrix(e.object);
        let mesh = self.scene.mesh(e.mesh)?;
        let vis = self.visibility(model);
        let proj = |l: Vec3| v.project(model.transform_point3(l));
        pick::pick_edge(mesh, proj, v2(p), 24.0, |q| vis(mesh, q))
    }

    // ---- mouse ----------------------------------------------------------------------

    fn handle_mouse(&mut self, ctx: &egui::Context, resp: &egui::Response, v: &View, hover: Option<Pos2>) {
        let (delta, mods, mid, sec, prim, scroll) = ctx.input(|i| {
            (
                i.pointer.delta(),
                i.modifiers,
                i.pointer.middle_down(),
                i.pointer.secondary_down(),
                i.pointer.primary_down(),
                i.smooth_scroll_delta.y,
            )
        });

        let loop_cut = matches!(self.modal, Some(Modal::Param { kind: ParamKind::LoopCut, .. }));
        if loop_cut {
            // The wheel sets the number of cuts while a loop cut is active.
            let raw: f32 = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| if let egui::Event::MouseWheel { delta, .. } = e { Some(delta.y) } else { None })
                    .sum()
            });
            if raw != 0.0 {
                self.change_loop_cuts(if raw > 0.0 { 1 } else { -1 });
            }
        } else if self.proportional.enabled && matches!(self.modal, Some(Modal::Transform { data: TransformData::Verts { .. }, .. })) {
            // The wheel sets the proportional radius while moving vertices.
            let raw: f32 = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| if let egui::Event::MouseWheel { delta, .. } = e { Some(delta.y) } else { None })
                    .sum()
            });
            if raw != 0.0 {
                self.scale_proportional_radius(if raw > 0.0 { 1.1 } else { 1.0 / 1.1 });
            }
        } else if hover.is_some() && scroll != 0.0 {
            self.camera.zoom((-scroll * 0.0025).exp());
        }

        // Camera navigation (MMB, Alt+LMB, RMB-drag outside modals).
        let navigating = resp.dragged_by(PointerButton::Middle)
            || (resp.dragged_by(PointerButton::Primary) && mods.alt && self.modal.is_none())
            || (resp.dragged_by(PointerButton::Secondary) && self.modal.is_none());
        if navigating && (mid || prim || sec) {
            if mods.shift || resp.dragged_by(PointerButton::Secondary) {
                self.camera.pan(delta.x, delta.y, v.rect.height());
            } else if mods.ctrl {
                self.camera.zoom((delta.y * 0.01).exp());
            } else {
                self.camera.orbit(delta.x, delta.y);
            }
            return;
        }

        if self.modal.is_some() {
            if resp.clicked_by(PointerButton::Primary) || ctx.input(|i| i.pointer.button_pressed(PointerButton::Primary)) {
                self.confirm_modal();
                self.swallow_click = true;
            } else if resp.secondary_clicked() || ctx.input(|i| i.pointer.button_pressed(PointerButton::Secondary)) {
                self.cancel_modal();
            }
            return;
        }
        if self.swallow_click {
            if resp.clicked_by(PointerButton::Primary) || !prim {
                self.swallow_click = false;
            }
            return;
        }

        // Box select.
        if resp.drag_started_by(PointerButton::Primary) && !mods.alt {
            if let Some(p) = resp.interact_pointer_pos() {
                let start = p - resp.drag_delta();
                self.box_select = Some((start, p));
            }
        }
        if let Some((_, cur)) = &mut self.box_select {
            if let Some(p) = resp.interact_pointer_pos().or(hover) {
                *cur = p;
            }
            if resp.drag_stopped() || !prim {
                let (a, b) = self.box_select.take().unwrap();
                self.apply_box(v, a, b, mods);
            }
            return;
        }

        if resp.clicked_by(PointerButton::Primary) || resp.double_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                // Alt+click or double-click: select the whole loop.
                if self.mode == Mode::Edit && (mods.alt || resp.double_clicked()) {
                    match self.hovered_edge(v, p) {
                        Some(e) => self.select_loop(e, mods.shift),
                        None => self.info("Loop select: point at an edge"),
                    }
                } else {
                    self.click_select(v, p, mods.shift);
                }
            }
        }
    }

    fn model_ray(&self, v: &View, p: Pos2, model: Mat4) -> Ray {
        let (o, d) = self.world_ray(v, p);
        let inv = model.inverse();
        Ray { origin: inv.transform_point3(o), dir: inv.transform_vector3(d).normalize() }
    }

    /// Visibility test for local-space points of an object.
    fn visibility(&self, model: Mat4) -> impl Fn(&nodrix_geometry::Mesh, Vec3) -> bool {
        let inv = model.inverse();
        let ortho = self.camera.ortho;
        let eye_l = inv.transform_point3(self.camera.eye());
        let towards = inv.transform_vector3(self.camera.towards_viewer()).normalize();
        let xray = self.xray;
        move |mesh, p| {
            if xray {
                return true;
            }
            let eye = if ortho { p + towards * 1.0e4 } else { eye_l };
            pick::is_visible(mesh, eye, p)
        }
    }

    fn click_select(&mut self, v: &View, p: Pos2, extend: bool) {
        match self.mode {
            Mode::Object => {
                let mut best: Option<(f32, ObjectId)> = None;
                for o in self.scene.live_objects() {
                    let obj = self.scene.object(o);
                    if !obj.visible {
                        continue;
                    }
                    let Some(mesh) = self.scene.object_mesh(o) else { continue };
                    let base = self.scene.world_matrix(o);
                    let copies = std::iter::once(Mat4::IDENTITY).chain(obj.mirror.reflections());
                    for r in copies {
                        let model = base * r;
                        let ray = self.model_ray(v, p, model);
                        if let Some((_, t)) = pick::raycast(mesh, &ray) {
                            let hit = model.transform_point3(ray.origin + ray.dir * t);
                            let d = hit.distance(self.camera.eye());
                            if best.is_none_or(|b| d < b.0) {
                                best = Some((d, o));
                            }
                        }
                    }
                }
                match best {
                    Some((_, o)) => {
                        if extend {
                            if let Some(i) = self.selected.iter().position(|&x| x == o) {
                                if self.active == Some(o) {
                                    self.selected.remove(i);
                                    self.active = self.selected.last().copied();
                                } else {
                                    self.active = Some(o);
                                }
                            } else {
                                self.selected.push(o);
                                self.active = Some(o);
                            }
                        } else {
                            self.selected = vec![o];
                            self.active = Some(o);
                        }
                    }
                    None if !extend => self.selected.clear(),
                    None => {}
                }
            }
            Mode::Edit => {
                let Some(e) = &self.edit else { return };
                let (object, mid) = (e.object, e.mesh);
                let model = self.scene.world_matrix(object);
                let mesh = self.scene.mesh(mid).unwrap();
                let vis = self.visibility(model);
                let proj = |l: Vec3| v.project(model.transform_point3(l));
                let mouse = v2(p);
                let mode = self.select_mode;
                let hit = match mode {
                    SelectMode::Vertex => pick::pick_vertex(mesh, proj, mouse, 14.0, |q| vis(mesh, q)),
                    SelectMode::Edge => pick::pick_edge(mesh, proj, mouse, 9.0, |q| vis(mesh, q)),
                    SelectMode::Face => pick::raycast(mesh, &self.model_ray(v, p, model)).map(|h| h.0),
                };
                let mesh = self.scene.mesh(mid).unwrap();
                let e = self.edit.as_mut().unwrap();
                if !extend {
                    e.sel.clear();
                }
                if let Some(i) = hit {
                    let set = match mode {
                        SelectMode::Vertex => &mut e.sel.verts,
                        SelectMode::Edge => &mut e.sel.edges,
                        SelectMode::Face => &mut e.sel.faces,
                    };
                    if extend {
                        set.toggle(i as usize);
                    } else {
                        set.insert(i as usize);
                    }
                }
                e.sel.flush(mesh);
                e.sel_dirty = true;
            }
        }
    }

    fn apply_box(&mut self, v: &View, a: Pos2, b: Pos2, mods: egui::Modifiers) {
        let min = v2(a).min(v2(b));
        let max = v2(a).max(v2(b));
        if (max - min).length() < 3.0 {
            return;
        }
        let subtract = mods.ctrl;
        let extend = mods.shift || subtract;
        match self.mode {
            Mode::Object => {
                if !extend {
                    self.selected.clear();
                }
                for o in self.scene.live_objects().collect::<Vec<_>>() {
                    let Some((lo, hi)) = self.scene.object_mesh(o).and_then(|m| m.bounds()) else { continue };
                    let c = self.scene.world_matrix(o).transform_point3((lo + hi) * 0.5);
                    if v.project(c).is_some_and(|s| s.cmpge(min).all() && s.cmple(max).all()) {
                        if subtract {
                            self.selected.retain(|&x| x != o);
                        } else if !self.selected.contains(&o) {
                            self.selected.push(o);
                        }
                    }
                }
                self.active = self.selected.last().copied();
            }
            Mode::Edit => {
                let Some(e) = &self.edit else { return };
                let (object, mid) = (e.object, e.mesh);
                let model = self.scene.world_matrix(object);
                let mesh = self.scene.mesh(mid).unwrap();
                let proj = |l: Vec3| v.project(model.transform_point3(l));
                let vis_fn = self.visibility(model);
                // Occlusion costs a ray cast per element; skip it on huge meshes.
                let cheap = mesh.face_count() < 20_000;
                let vis = |q: Vec3| !cheap || vis_fn(mesh, q);
                let mode = self.select_mode;
                let hits: Vec<u32> = match mode {
                    SelectMode::Vertex => pick::verts_in_rect(mesh, proj, min, max, vis),
                    SelectMode::Face => pick::faces_in_rect(mesh, proj, min, max, vis),
                    SelectMode::Edge => {
                        let inside = pick::verts_in_rect(mesh, proj, min, max, vis);
                        let mut set = nodrix_core::BitSet::new(mesh.vertex_count());
                        inside.iter().for_each(|&i| set.insert(i as usize));
                        (0..mesh.edge_count() as u32)
                            .filter(|&ed| {
                                let (x, y) = mesh.topology.edge_vertices(ed);
                                set.get(x as usize) && set.get(y as usize)
                            })
                            .collect()
                    }
                };
                let n = hits.len();
                let e = self.edit.as_mut().unwrap();
                if !extend {
                    e.sel.clear();
                }
                let set = match mode {
                    SelectMode::Vertex => &mut e.sel.verts,
                    SelectMode::Edge => &mut e.sel.edges,
                    SelectMode::Face => &mut e.sel.faces,
                };
                for i in hits {
                    set.set(i as usize, !subtract);
                }
                e.sel.flush(mesh);
                e.sel_dirty = true;
                self.info(format!("Box: {n} element(s){}", if cheap || self.xray { "" } else { " (selects through: mesh too large for occlusion test)" }));
            }
        }
    }

    // ---- modal tools ------------------------------------------------------------------

    fn update_modal(&mut self, ctx: &egui::Context, v: &View) {
        let Some(modal) = &self.modal else { return };
        ctx.request_repaint();
        let mouse = self.last_mouse;
        let toward = self.camera.towards_viewer();
        match modal {
            Modal::Transform { kind, axis, numeric, start_mouse, pivot, .. } => {
                let (kind, axis, pivot, start) = (*kind, *axis, *pivot, *start_mouse);
                let num: Option<f32> = numeric.parse().ok();
                let m = match kind {
                    TransformKind::Move => {
                        let delta = if let Some(n) = num {
                            AXES[axis.unwrap_or(0)] * n
                        } else if let Some(a) = axis {
                            let (o0, d0) = self.world_ray(v, start);
                            let (o1, d1) = self.world_ray(v, mouse);
                            let ax = AXES[a];
                            ax * (line_param(pivot, ax, o1, d1) - line_param(pivot, ax, o0, d0))
                        } else {
                            let hit = |p: Pos2| {
                                let (o, d) = self.world_ray(v, p);
                                let den = d.dot(toward);
                                if den.abs() < 1e-6 {
                                    pivot
                                } else {
                                    o + d * ((pivot - o).dot(toward) / den)
                                }
                            };
                            hit(mouse) - hit(start)
                        };
                        Mat4::from_translation(delta)
                    }
                    TransformKind::Rotate => {
                        let ps = v.project(pivot).unwrap_or(v2(start));
                        let a0 = v2(start) - ps;
                        let a1 = v2(mouse) - ps;
                        let screen = a1.y.atan2(a1.x) - a0.y.atan2(a0.x);
                        let ax = axis.map(|a| AXES[a]).unwrap_or(toward);
                        let sign = if ax.dot(toward) >= 0.0 { -1.0 } else { 1.0 };
                        let angle = num.map(|d| d.to_radians()).unwrap_or(screen * sign);
                        Mat4::from_translation(pivot) * Mat4::from_quat(Quat::from_axis_angle(ax, angle)) * Mat4::from_translation(-pivot)
                    }
                    TransformKind::Scale => {
                        let ps = v.project(pivot).unwrap_or(v2(start));
                        let d0 = (v2(start) - ps).length().max(4.0);
                        let f = num.unwrap_or((v2(mouse) - ps).length() / d0);
                        let s = match axis {
                            Some(a) => {
                                let ax = AXES[a];
                                Mat3::IDENTITY + Mat3::from_cols(ax * ax.x, ax * ax.y, ax * ax.z) * (f - 1.0)
                            }
                            None => Mat3::from_diagonal(Vec3::splat(f)),
                        };
                        Mat4::from_translation(pivot) * Mat4::from_mat3(s) * Mat4::from_translation(-pivot)
                    }
                };
                let Some(Modal::Transform { data, .. }) = &self.modal else { return };
                match data {
                    TransformData::Objects(items) => {
                        let updates: Vec<_> = items
                            .iter()
                            .map(|(o, world, parent, _)| (*o, nodrix_scene::Transform::from_matrix(parent.inverse() * m * *world)))
                            .collect();
                        for (o, t) in updates {
                            self.scene.object_mut(o).transform = t;
                        }
                    }
                    TransformData::Verts { mesh, delta, model, prop } => {
                        let local = model.inverse() * m * *model;
                        let (mesh, delta) = (*mesh, delta.clone());
                        let weights = prop.as_ref().map(|(dist, reach)| {
                            let r = self.proportional.radius.min(*reach);
                            dist.iter().map(|&d| nodrix_operations::transform::falloff(d, r)).collect::<Vec<f32>>()
                        });
                        if let Some(mm) = self.scene.mesh_mut(mesh) {
                            match &weights {
                                Some(w) => delta.transform_weighted(mm, local, w),
                                None => delta.transform_from_old(mm, local),
                            }
                        }
                        self.mirror_clip(mesh, &delta);
                    }
                }
            }
            Modal::Param { kind, result, mesh, model, start_mouse, numeric, .. } => {
                let (kind, mid, model, start) = (*kind, *mesh, *model, *start_mouse);
                let num: Option<f32> = numeric.parse().ok();
                let value = match (num, kind) {
                    (Some(n), _) => n,
                    (None, ParamKind::Extrude) => {
                        let r0 = self.model_ray(v, start, model);
                        let r1 = self.model_ray(v, mouse, model);
                        let (p, a) = (result.pivot, result.axis);
                        line_param(p, a, r1.origin, r1.dir) - line_param(p, a, r0.origin, r0.dir)
                    }
                    (None, ParamKind::LoopCut) => {
                        let r0 = self.model_ray(v, start, model);
                        let r1 = self.model_ray(v, mouse, model);
                        let (p, a) = (result.pivot, result.axis);
                        0.5 + line_param(p, a, r1.origin, r1.dir) - line_param(p, a, r0.origin, r0.dir)
                    }
                    (None, ParamKind::Inset | ParamKind::Bevel) => {
                        let pw = model.transform_point3(result.pivot);
                        let d = (v2(mouse) - v2(start)).length();
                        let scale = model.transform_vector3(Vec3::X).length().max(1e-6);
                        let wpp = self.camera.world_per_pixel(v.rect.height()) * (pw.distance(self.camera.eye()) / self.camera.distance).max(0.05);
                        (d * wpp / scale).max(0.0)
                    }
                };
                let driver = result.driver.clone();
                let value = driver.as_ref().map_or(value, |d| d.clamp(value));
                if let (Some(d), Some(m)) = (driver, self.scene.mesh_mut(mid)) {
                    d.apply(m, value);
                }
                if let Some(Modal::Param { value: val, .. }) = &mut self.modal {
                    *val = value;
                }
            }
        }
    }

    // ---- rendering ----------------------------------------------------------------------

    fn render(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        let ppp = ctx.pixels_per_point();
        let w = (rect.width() * ppp).round().max(1.0) as u32;
        let h = (rect.height() * ppp).round().max(1.0) as u32;
        let keep_normals = self.profile.budget().cache_normals;
        self.sync_references();
        let Some(renderer) = self.renderer.as_mut() else { return };
        renderer.begin_frame();

        let mut items = Vec::new();
        let mut synced = std::collections::HashSet::new();
        let mut synced_eval = std::collections::HashSet::new();
        let live: Vec<ObjectId> = self.scene.live_objects().collect();
        let editing = self.edit.as_ref().map(|e| e.mesh);
        self.subsurf.begin();
        for o in live {
            let obj = self.scene.object(o).clone();
            let Some(mid) = obj.mesh else { continue };
            if !obj.visible {
                continue;
            }
            let model = self.scene.world_matrix(o);
            let smooth = obj.smooth;
            // Live subdivision: draw the evaluated surface; the cage stays
            // on the GPU only while it is being edited (for its overlay).
            let eval_key = if obj.subdivision > 0 {
                self.scene.mesh(mid).and_then(|cage| self.subsurf.evaluate(mid, cage, obj.subdivision))
            } else {
                None
            };
            if let Some(key) = eval_key {
                if synced_eval.insert((key, smooth)) {
                    if let Some(m) = self.subsurf.mesh_mut(mid) {
                        renderer.sync_mesh(key, m, smooth, keep_normals);
                    }
                }
            }
            if (eval_key.is_none() || editing == Some(mid)) && synced.insert((mid, smooth)) {
                if let Some(mesh) = self.scene.mesh_mut(mid) {
                    renderer.sync_mesh(mid.0 as u64, mesh, smooth, keep_normals);
                }
            }
            let mat = self.scene.materials.get(obj.material as usize).cloned().unwrap_or_default();
            let item = DrawItem {
                mesh: eval_key.unwrap_or(mid.0 as u64),
                model,
                color: mat.base_color,
                metallic: mat.metallic,
                roughness: mat.roughness,
                smooth,
                selected: self.mode == Mode::Object && self.selected.contains(&o),
                active: self.active == Some(o) && (self.mode == Mode::Edit || self.selected.contains(&o)),
            };
            // Live mirror modifier: reflected copies of the same GPU mesh.
            for r in obj.mirror.reflections() {
                items.push(DrawItem { model: model * r, active: false, ..item.clone() });
            }
            items.push(item);
        }
        let edit = self.edit.as_mut().map(|e| {
            if e.sel_dirty {
                renderer.update_selection(e.mesh.0 as u64, &e.sel.verts, &e.sel.edges, &e.sel.faces);
                e.sel_dirty = false;
            }
            EditOverlay {
                mesh: e.mesh.0 as u64,
                model: Mat4::IDENTITY,
                show_vertices: self.select_mode == SelectMode::Vertex,
                show_faces: true,
                on_top: false,
            }
        });
        // Topology rebuilds reset GPU selection bits; re-upload on next frame.
        if let (Some(e), Some(ov)) = (&mut self.edit, &edit) {
            if !renderer.has_mesh(ov.mesh) {
                e.sel_dirty = true;
            }
        }
        let edit = edit.map(|mut ov| {
            if let Some(e) = &self.edit {
                ov.model = self.scene.world_matrix(e.object);
                ov.on_top = self.scene.object(e.object).subdivision > 0;
                // The cage's own faces are hidden; don't tint them.
                ov.show_faces = !ov.on_top || self.select_mode == SelectMode::Face;
            }
            ov
        });
        let scene = &self.scene;
        self.subsurf.retain_used();
        let subsurf = &self.subsurf;
        renderer.retain_meshes(&|k| {
            if k & crate::modeling::EVAL_KEY != 0 {
                subsurf.contains_key(k)
            } else {
                scene.mesh(nodrix_scene::MeshId(k as u32)).is_some()
            }
        });
        let aspect = w as f32 / h as f32;
        let refs: Vec<RefDraw> = self
            .scene
            .references
            .iter()
            .filter(|r| r.visible)
            .map(|r| RefDraw { key: r.id as u64, model: r.matrix(), opacity: r.opacity, on_top: r.on_top })
            .collect();
        renderer.render(&FrameDesc {
            width: w,
            height: h,
            view: self.camera.view(),
            proj: self.camera.proj(aspect),
            eye: self.camera.eye(),
            orthographic: self.camera.ortho,
            view_distance: self.camera.distance,
            shading: self.shading,
            xray: self.xray,
            show_grid: self.show_grid,
            items: &items,
            edit,
            references: &refs,
            clear: crate::theme::palette_of(ctx).viewport,
        });

        // Expose the offscreen target to egui.
        let generation = renderer.target_generation();
        if let (Some(rs), Some(view)) = (&self.render_state, renderer.output_view()) {
            let mut egui_r = rs.renderer.write();
            match self.texture {
                Some((id, g)) if g == generation => {
                    let _ = id;
                }
                Some((id, _)) => {
                    egui_r.update_egui_texture_from_wgpu_texture(&rs.device, view, nodrix_renderer::wgpu::FilterMode::Linear, id);
                    self.texture = Some((id, generation));
                }
                None => {
                    let id = egui_r.register_native_texture(&rs.device, view, nodrix_renderer::wgpu::FilterMode::Linear);
                    self.texture = Some((id, generation));
                }
            }
        }
        let _ = ShadingMode::Solid;
    }

    fn paint_overlays(&self, ui: &egui::Ui, v: &View) {
        let painter = ui.painter_at(v.rect);
        let pal = crate::theme::palette(ui);
        if let Some((a, b)) = self.box_select {
            let r = egui::Rect::from_two_pos(a, b);
            painter.rect_filled(r, 4.0, pal.accent.gamma_multiply(0.12));
            painter.rect_stroke(r, 4.0, egui::Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
        }
        // Axis gizmo (bottom-left).
        let origin = v.rect.left_bottom() + egui::vec2(48.0, -48.0);
        let view = self.camera.view();
        let mut axes: Vec<(f32, Vec3, egui::Color32, &str)> = vec![
            (0.0, Vec3::X, egui::Color32::from_rgb(238, 82, 92), "X"),
            (0.0, Vec3::Y, egui::Color32::from_rgb(72, 186, 110), "Y"),
            (0.0, Vec3::Z, egui::Color32::from_rgb(70, 125, 245), "Z"),
        ];
        for a in &mut axes {
            a.0 = view.transform_vector3(a.1).z;
        }
        axes.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, ax, col, name) in axes {
            let d = view.transform_vector3(ax);
            let end = origin + egui::vec2(d.x, -d.y) * 30.0;
            painter.line_segment([origin, end], egui::Stroke::new(2.0, col));
            painter.circle_filled(end, 8.0, col);
            painter.text(end, egui::Align2::CENTER_CENTER, name, crate::theme::semibold(10.0), egui::Color32::WHITE);
        }
        // Proportional editing radius around the pivot.
        if let Some(Modal::Transform { pivot, data: TransformData::Verts { prop: Some((_, reach)), .. }, .. }) = &self.modal {
            let r = self.proportional.radius.min(*reach);
            let right = self.camera.view().inverse().transform_vector3(Vec3::X).normalize();
            if let (Some(c), Some(e)) = (v.project(*pivot), v.project(*pivot + right * r)) {
                let c = egui::pos2(c.x, c.y);
                let rad = (egui::pos2(e.x, e.y) - c).length();
                painter.circle_stroke(c, rad, egui::Stroke::new(1.5, pal.accent.gamma_multiply(0.8)));
            }
        }
        // Modal readout.
        if let Some(m) = &self.modal {
            let text = match m {
                Modal::Transform { kind, axis, numeric, data, .. } => format!(
                    "{kind:?}{}{}{}",
                    if matches!(data, TransformData::Verts { prop: Some(_), .. }) {
                        format!("  proportional r={:.3} (wheel)", self.proportional.radius)
                    } else {
                        String::new()
                    },
                    axis.map(|a| format!("  along {}", ["X", "Y", "Z"][a])).unwrap_or_default(),
                    if numeric.is_empty() { String::new() } else { format!("  = {numeric}") }
                ),
                Modal::Param { kind, numeric, value, .. } => {
                    let cuts = if *kind == ParamKind::LoopCut { format!("  cuts {} (wheel)", self.loop_cuts) } else { String::new() };
                    format!(
                        "{}  {}{cuts}",
                        kind.label(),
                        if numeric.is_empty() { format!("{value:.4}") } else { format!("= {numeric}") }
                    )
                }
            };
            crate::theme::hud_pill(&painter, v.rect.center_top() + egui::vec2(0.0, 14.0), egui::Align2::CENTER_TOP, &text, &pal, true);
        }
        let mode = match self.mode {
            Mode::Object => "Object".to_string(),
            Mode::Edit => format!("Editing · {}", self.select_mode.name()),
        };
        let view = format!(
            "{mode} · {}{}",
            if self.camera.ortho { "Orthographic" } else { "Perspective" },
            if self.xray { " · X-Ray" } else { "" }
        );
        crate::theme::hud_pill(&painter, v.rect.right_top() + egui::vec2(-14.0, 14.0), egui::Align2::RIGHT_TOP, &view, &pal, false);
    }
}
