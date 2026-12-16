//! Application state and the command layer: every user action that changes
//! the scene goes through here and is recorded in the bounded undo history.

use crate::camera::OrbitCamera;
use eframe::egui;
use nodrix_core::math::{Mat4, Vec3};
use nodrix_core::undo::History;
use nodrix_geometry::primitives;
use nodrix_geometry::Mesh;
use nodrix_memory::{MemoryProfile, Telemetry};
use nodrix_operations::{EditResult, OpError, SelectMode, Selection};
use nodrix_renderer::{Renderer, ShadingMode};
use nodrix_scene::{MeshId, ObjectId, Scene, SceneCommand, Transform};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const AUTOSAVE_EVERY: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Object,
    Edit,
}

pub struct EditSession {
    pub object: ObjectId,
    pub mesh: MeshId,
    pub sel: Selection,
    pub sel_dirty: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TransformKind {
    Move,
    Rotate,
    Scale,
}

pub enum TransformData {
    Objects(Vec<(ObjectId, Mat4 /* start world */, Mat4 /* parent world */, Transform)>),
    Verts {
        mesh: MeshId,
        delta: nodrix_operations::PositionDelta,
        model: Mat4,
        /// Proportional editing: world distance of each captured vertex to
        /// the selection (0 = selected) and the reach captured, which caps
        /// the radius during this drag.
        prop: Option<(Vec<f32>, f32)>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamKind {
    Extrude,
    Inset,
    LoopCut,
    Bevel,
}

impl ParamKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Extrude => "Extrude",
            Self::Inset => "Inset",
            Self::LoopCut => "Loop cut",
            Self::Bevel => "Bevel",
        }
    }
}

pub enum Modal {
    Transform {
        kind: TransformKind,
        axis: Option<usize>,
        numeric: String,
        start_mouse: egui::Pos2,
        pivot: Vec3,
        data: TransformData,
    },
    Param {
        kind: ParamKind,
        result: EditResult,
        mesh: MeshId,
        model: Mat4,
        start_mouse: egui::Pos2,
        numeric: String,
        value: f32,
        /// Loop cut: the seed half-edge (to re-run with another cut count).
        seed: u32,
    },
}

pub struct NodrixApp {
    pub scene: Scene,
    pub history: History<Scene, SceneCommand>,
    pub render_state: Option<eframe::egui_wgpu::RenderState>,
    pub renderer: Option<Renderer>,
    pub texture: Option<(egui::TextureId, u64)>,
    pub camera: OrbitCamera,
    pub shading: ShadingMode,
    pub xray: bool,
    pub show_grid: bool,
    pub mode: Mode,
    pub select_mode: SelectMode,
    pub selected: Vec<ObjectId>,
    pub active: Option<ObjectId>,
    pub edit: Option<EditSession>,
    pub modal: Option<Modal>,
    pub box_select: Option<(egui::Pos2, egui::Pos2)>,
    pub status: String,
    pub status_error: bool,
    pub telemetry: Telemetry,
    pub profile: MemoryProfile,
    pub project_path: Option<PathBuf>,
    pub dirty: bool,
    pub last_autosave: Instant,
    pub recovery: Option<PathBuf>,
    pub frame_ms: std::collections::VecDeque<f32>,
    pub viewport_rect: egui::Rect,
    pub show_help: bool,
    pub show_memory: bool,
    /// The header's "MCP ON/OFF" switch, and its change in progress.
    pub agents_on: bool,
    pub agents_job: Option<std::sync::mpsc::Receiver<crate::agents::Outcome>>,
    pub merge_distance: f32,
    pub inspector_start: Option<(ObjectId, Transform)>,
    pub material_start: Option<(u32, nodrix_scene::Material)>,
    pub last_mouse: egui::Pos2,
    pub pending_tab: bool,
    /// The press that confirmed or cancelled a modal tool must not also
    /// select on release.
    pub swallow_click: bool,
    /// Number of parallel loops a loop cut inserts.
    pub loop_cuts: u32,
    /// Symmetrize settings: axis and which side is kept.
    pub sym_axis: usize,
    pub sym_keep_positive: bool,
    /// Reference images whose file could not be decoded.
    pub ref_failed: std::collections::HashSet<u32>,
    /// Reference list before the current panel edit (for one undo step).
    pub ref_start: Option<Vec<nodrix_scene::ReferenceImage>>,
    pub proportional: crate::modeling::Proportional,
    pub subsurf: crate::modeling::SubsurfCache,
    /// Light or dark look of the whole app.
    pub appearance: crate::theme::Appearance,
    /// App logo shown in the top bar.
    pub logo: Option<egui::TextureHandle>,
    /// Frames drawn so far (the title bar is synced after start-up settles).
    pub frames: u64,
    /// Appearance the window title bar was last synced to.
    pub title_bar_synced: Option<crate::theme::Appearance>,
    /// Window focus on the previous frame.
    pub was_focused: bool,
    /// App start, and how many start-up title bar re-syncs have run.
    pub started: Instant,
    pub title_bar_checkpoint: u8,
    /// Triangle and file-size target (Budget card).
    pub budget: crate::budget::Budget,
    /// Live measurement of what a GLB export would write.
    pub meter: crate::budget::ExportMeter,
    /// Reload the project when another program (a script, an AI agent, the
    /// command line) saves it.
    pub watch_reload: bool,
    /// Modified time and size of the project file as last loaded or saved.
    pub disk_stamp: Option<FileStamp>,
    /// The file changed on disk while there were unsaved edits: ask first.
    pub disk_conflict: Option<FileStamp>,
    pub last_watch: Instant,
    /// First failed reload of the current change (the writer may not have
    /// finished yet); retried for a few seconds before giving up.
    pub reload_failing_since: Option<Instant>,
}

/// Modified time and length of a file, to notice changes cheaply.
pub type FileStamp = (std::time::SystemTime, u64);

pub fn file_stamp(p: &std::path::Path) -> Option<FileStamp> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Apply an object's modifiers to a copy of its cage: mirror first (welded
/// along the plane), then live subdivision. Shared by export and the live
/// export meter, which runs it on a worker thread.
pub fn bake(mesh: Mesh, mirror: [bool; 3], subdivision: u8, name: &str) -> Mesh {
    let mut warnings = Vec::new();
    let mesh = nodrix_operations::modifiers::evaluate(mesh, mirror, subdivision, &mut warnings);
    for w in warnings {
        eprintln!("{name}: {w}");
    }
    mesh
}

pub fn autosave_path() -> PathBuf {
    crate::agents::data_dir().join("autosave.nodrix")
}

impl NodrixApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let render_state = cc.wgpu_render_state.clone();
        let appearance = crate::theme::Appearance::Light;
        crate::theme::install(&cc.egui_ctx, appearance);
        let logo = eframe::icon_data::from_png_bytes(include_bytes!("../assets/nodrix-256.png")).ok().map(|icon| {
            let img = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
            cc.egui_ctx.load_texture("nodrix-logo", img, egui::TextureOptions::LINEAR)
        });
        let renderer = render_state.as_ref().map(|rs| Renderer::new(&rs.device, &rs.queue));
        if renderer.is_none() {
            return Err("Nodrix needs the wgpu renderer, but no wgpu render state is available".into());
        }
        let profile = MemoryProfile::default();
        let b = profile.budget();
        let mut scene = Scene::new();
        let cube = scene.add_mesh_object("Cube", primitives::cube(2.0));
        let recovery = Some(autosave_path()).filter(|p| p.exists());
        let mut app = Self {
            scene,
            history: History::new(b.undo_bytes, b.undo_steps),
            render_state,
            renderer,
            texture: None,
            camera: OrbitCamera::default(),
            shading: ShadingMode::Solid,
            xray: false,
            show_grid: true,
            mode: Mode::Object,
            select_mode: SelectMode::Vertex,
            selected: vec![cube],
            active: Some(cube),
            edit: None,
            modal: None,
            box_select: None,
            status: "Welcome to Nodrix. Tab: edit mode, G/R/S: transform, E: extrude, I: inset, F1: help".into(),
            status_error: false,
            telemetry: Telemetry::default(),
            profile,
            project_path: None,
            dirty: false,
            last_autosave: Instant::now(),
            recovery,
            frame_ms: Default::default(),
            viewport_rect: egui::Rect::NOTHING,
            show_help: false,
            show_memory: false,
            agents_on: crate::agents::enabled(),
            agents_job: None,
            merge_distance: 0.001,
            inspector_start: None,
            material_start: None,
            last_mouse: egui::Pos2::ZERO,
            pending_tab: false,
            swallow_click: false,
            loop_cuts: 1,
            sym_axis: 0,
            sym_keep_positive: true,
            ref_failed: Default::default(),
            ref_start: None,
            proportional: Default::default(),
            subsurf: Default::default(),
            appearance,
            logo,
            frames: 0,
            title_bar_synced: None,
            was_focused: false,
            started: Instant::now(),
            title_bar_checkpoint: 0,
            budget: Default::default(),
            meter: Default::default(),
            watch_reload: true,
            disk_stamp: None,
            disk_conflict: None,
            last_watch: Instant::now(),
            reload_failing_since: None,
        };
        if app.recovery.is_some() {
            app.info("An autosave from a previous session exists: File > Recover Autosave");
        }
        for arg in std::env::args_os().skip(1) {
            app.open_any(PathBuf::from(arg));
        }
        Ok(app)
    }

    /// Open a dropped or command-line file by its extension: projects open,
    /// pictures become reference images.
    pub fn open_any(&mut self, p: PathBuf) {
        let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "nodrix" => self.open_path(p),
            "png" | "jpg" | "jpeg" => match std::fs::read(&p) {
                Ok(bytes) => {
                    let name = p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
                    self.add_reference(name, bytes)
                }
                Err(e) => self.error(format!("{}: {e}", p.display())),
            },
            _ => self.error(format!("Don't know how to open {}", p.display())),
        }
    }

    // ---- status ------------------------------------------------------------

    pub fn info(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_error = false;
    }
    pub fn error(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_error = true;
    }

    pub fn push(&mut self, cmd: SceneCommand) {
        self.history.push(cmd);
        self.dirty = true;
    }

    pub fn set_profile(&mut self, p: MemoryProfile) {
        self.profile = p;
        let b = p.budget();
        self.history.set_limits(b.undo_bytes, b.undo_steps);
        self.info(format!("Memory profile: {} (undo budget {})", p.name(), nodrix_memory::fmt_bytes(b.undo_bytes)));
    }

    // ---- objects -------------------------------------------------------------

    pub fn add_primitive(&mut self, name: &str, mesh: Mesh) {
        self.exit_edit();
        let n = self.scene.unique_name(name);
        let mut mesh = Some(mesh);
        let id = self.telemetry.measure(&format!("Add {name}"), || self.scene.add_mesh_object(n, mesh.take().unwrap()));
        let m = self.scene.object(id).mesh.unwrap();
        self.push(SceneCommand::AddObjects { label: format!("Add {name}"), objects: vec![id], created: vec![(m, None)] });
        self.selected = vec![id];
        self.active = Some(id);
        self.info(format!("Added {name}"));
    }

    pub fn delete_selected_objects(&mut self) {
        let objs: Vec<ObjectId> = self.selected.iter().copied().filter(|&o| self.scene.is_live(o)).collect();
        if objs.is_empty() {
            return self.error("Nothing selected");
        }
        let n = objs.len();
        let cmd = SceneCommand::delete_objects(&mut self.scene, objs);
        self.push(cmd);
        self.selected.clear();
        self.active = None;
        self.info(format!("Deleted {n} object(s)"));
    }

    pub fn duplicate_selected(&mut self, linked: bool) -> bool {
        self.exit_edit();
        let src: Vec<ObjectId> = self.selected.iter().copied().filter(|&o| self.scene.is_live(o)).collect();
        if src.is_empty() {
            self.error("Nothing selected");
            return false;
        }
        let new: Vec<ObjectId> = src.iter().map(|&o| self.scene.duplicate(o, linked)).collect();
        let label = if linked { "Duplicate linked" } else { "Duplicate" };
        self.push(SceneCommand::AddObjects { label: label.into(), objects: new.clone(), created: vec![] });
        self.active = new.last().copied();
        self.selected = new;
        self.info(if linked {
            "Linked duplicate: geometry is shared, edits affect all copies"
        } else {
            "Duplicate shares geometry copy-on-write until it is edited"
        });
        true
    }

    // ---- modes ---------------------------------------------------------------

    pub fn toggle_edit(&mut self) {
        if self.mode == Mode::Edit {
            self.exit_edit();
        } else {
            self.enter_edit();
        }
    }

    pub fn enter_edit(&mut self) {
        let Some(obj) = self.active.filter(|&o| self.scene.is_live(o)) else {
            return self.error("Select an object to edit");
        };
        let Some(before) = self.scene.object(obj).mesh else { return self.error("Object has no mesh") };
        // Copy-on-write: a shared duplicate gets its own geometry now.
        if let Some(after) = self.scene.make_mesh_unique(obj) {
            self.push(SceneCommand::MakeUnique { object: obj, before, after, stashed: None });
            self.info("Copy-on-write: this object now has its own mesh");
        }
        let mesh = self.scene.object(obj).mesh.unwrap();
        let sel = Selection::for_mesh(self.scene.mesh(mesh).unwrap(), self.select_mode);
        self.edit = Some(EditSession { object: obj, mesh, sel, sel_dirty: true });
        self.mode = Mode::Edit;
        self.selected = vec![obj];
    }

    pub fn exit_edit(&mut self) {
        self.cancel_modal();
        self.edit = None;
        self.mode = Mode::Object;
    }

    pub fn set_select_mode(&mut self, m: SelectMode) {
        self.select_mode = m;
        if let Some(e) = &mut self.edit {
            if let Some(mesh) = self.scene.mesh(e.mesh) {
                e.sel.set_mode(m, mesh);
                e.sel_dirty = true;
            }
        }
    }

    /// Keep the edit session consistent after undo/redo or external changes.
    pub fn refresh_edit(&mut self) {
        let Some(e) = &mut self.edit else { return };
        if !self.scene.is_live(e.object) {
            self.edit = None;
            self.mode = Mode::Object;
            return;
        }
        let m = self.scene.object(e.object).mesh;
        match m.and_then(|m| self.scene.mesh(m).map(|mesh| (m, mesh))) {
            Some((id, mesh)) => {
                if id != e.mesh
                    || e.sel.verts.len() != mesh.vertex_count()
                    || e.sel.edges.len() != mesh.edge_count()
                    || e.sel.faces.len() != mesh.face_count()
                {
                    e.mesh = id;
                    e.sel.reset(mesh);
                }
                e.sel_dirty = true;
            }
            None => {
                self.edit = None;
                self.mode = Mode::Object;
            }
        }
    }

    pub fn select_all_toggle(&mut self) {
        match self.mode {
            Mode::Object => {
                if self.selected.is_empty() {
                    self.selected = self.scene.live_objects().filter(|&o| self.scene.object(o).visible).collect();
                } else {
                    self.selected.clear();
                }
            }
            Mode::Edit => {
                if let Some(e) = &mut self.edit {
                    let mesh = self.scene.mesh(e.mesh).unwrap();
                    if e.sel.is_empty() {
                        e.sel.select_all(mesh)
                    } else {
                        e.sel.clear()
                    }
                    e.sel_dirty = true;
                }
            }
        }
    }

    // ---- undo ------------------------------------------------------------------

    pub fn undo(&mut self) {
        if self.modal.is_some() {
            return self.cancel_modal();
        }
        match self.history.undo(&mut self.scene) {
            Some(Ok(l)) => self.info(format!("Undo: {l}")),
            Some(Err(e)) => self.error(e),
            None => self.info("Nothing to undo"),
        }
        self.dirty = true;
        self.refresh_edit();
    }

    pub fn redo(&mut self) {
        match self.history.redo(&mut self.scene) {
            Some(Ok(l)) => self.info(format!("Redo: {l}")),
            Some(Err(e)) => self.error(e),
            None => self.info("Nothing to redo"),
        }
        self.dirty = true;
        self.refresh_edit();
    }

    // ---- edit operations ---------------------------------------------------------

    pub(crate) fn edit_target(&mut self) -> Option<(MeshId, Mat4)> {
        let e = self.edit.as_mut()?;
        let mesh = self.scene.mesh(e.mesh)?;
        e.sel.flush(mesh);
        Some((e.mesh, self.scene.world_matrix(e.object)))
    }

    pub(crate) fn apply_result(&mut self, mesh: MeshId, label: &str, r: Result<EditResult, OpError>) {
        match r {
            Ok(res) => {
                let msg = res.message.clone();
                let m = self.scene.mesh(mesh).unwrap();
                if let Some(e) = &mut self.edit {
                    if !res.select_faces.is_empty() {
                        e.sel.set_faces(m, &res.select_faces);
                    } else if !res.select_verts.is_empty() {
                        e.sel.set_verts(m, &res.select_verts);
                    } else {
                        e.sel.reset(m);
                    }
                    e.sel_dirty = true;
                }
                if !res.patch.added_sizes.is_empty() || !res.patch.removed_faces.is_empty() || !res.patch.moved.is_empty() {
                    self.push(SceneCommand::MeshTopology { label: label.into(), mesh, patch: res.patch });
                }
                self.info(msg);
            }
            Err(e) => self.error(format!("{label}: {e}")),
        }
    }

    pub(crate) fn run_op(&mut self, label: &str, f: impl FnOnce(&mut Mesh, &Selection) -> Result<EditResult, OpError>) {
        let Some((mid, _)) = self.edit_target() else { return self.error("Enter edit mode first (Tab)") };
        let sel = self.edit.as_ref().unwrap().sel.clone();
        let mut f = Some(f);
        let scene = &mut self.scene;
        let r = self.telemetry.measure(label, || (f.take().unwrap())(scene.mesh_mut(mid).unwrap(), &sel));
        self.apply_result(mid, label, r);
    }

    pub fn op_delete(&mut self) {
        if self.mode == Mode::Object {
            return self.delete_selected_objects();
        }
        let mode = self.select_mode;
        self.run_op("Delete", |m, s| match mode {
            SelectMode::Vertex => nodrix_operations::delete::delete_vertices(m, &s.selected_verts()),
            SelectMode::Edge => nodrix_operations::delete::delete_edges(m, &s.selected_edges()),
            SelectMode::Face => nodrix_operations::delete::delete_faces(m, &s.selected_faces()),
        });
    }

    pub fn op_merge_center(&mut self) {
        self.run_op("Merge at center", |m, s| nodrix_operations::merge::merge_at_center(m, &s.selected_verts()));
    }

    pub fn op_merge_distance(&mut self) {
        let d = self.merge_distance;
        self.run_op("Merge by distance", |m, s| nodrix_operations::merge::merge_by_distance(m, &s.selected_verts(), d));
    }

    pub fn op_subdivide(&mut self) {
        if self.mode == Mode::Object {
            let Some(o) = self.active.filter(|&o| self.scene.is_live(o)) else { return self.error("Select an object") };
            self.enter_edit();
            if self.edit.as_ref().map(|e| e.object) != Some(o) {
                return;
            }
            self.run_op("Subdivide", |m, _| nodrix_operations::subdivide::catmull_clark(m));
            self.exit_edit();
        } else {
            self.run_op("Subdivide", |m, _| nodrix_operations::subdivide::catmull_clark(m));
        }
    }

    pub fn op_validate(&mut self) {
        let target = match &self.edit {
            Some(e) => Some(e.mesh),
            None => self.active.and_then(|o| self.scene.object(o).mesh),
        };
        let Some(m) = target.and_then(|m| self.scene.mesh(m)) else { return self.error("No mesh selected") };
        match m.validate() {
            Ok(r) => {
                let t = r.topology;
                let msg = format!(
                    "Valid: {} verts, {} edges, {} faces, {} boundary loop(s), {} non-manifold vertex(es), Euler {}",
                    t.used_vertices, t.edges, t.faces, t.boundary_loops, t.nonmanifold_vertices, t.euler_characteristic
                );
                self.info(msg)
            }
            Err(e) => self.error(format!("Invalid mesh: {e}")),
        }
    }

    /// Begin interactive extrude/inset on the selected faces.
    pub fn start_param(&mut self, kind: ParamKind, mouse: egui::Pos2) {
        if self.modal.is_some() {
            return;
        }
        match kind {
            ParamKind::LoopCut => return self.start_loop_cut(None, mouse),
            ParamKind::Bevel => return self.start_bevel(mouse),
            _ => {}
        }
        let Some((mid, model)) = self.edit_target() else { return self.error("Enter edit mode first (Tab)") };
        let faces = self.edit.as_ref().unwrap().sel.selected_faces();
        if faces.is_empty() {
            return self.error("Select one or more faces");
        }
        let label = kind.label();
        let scene = &mut self.scene;
        let r = self.telemetry.measure(label, || {
            let m = scene.mesh_mut(mid).unwrap();
            match kind {
                ParamKind::Inset => nodrix_operations::inset::inset_faces(m, &faces),
                _ => nodrix_operations::extrude::extrude_faces(m, &faces),
            }
        });
        self.begin_param(kind, mid, model, mouse, r, 0, 0.0);
    }

    /// Enter the interactive phase of a parametric operation that already
    /// ran (with its driver at `initial`).
    pub(crate) fn begin_param(
        &mut self,
        kind: ParamKind,
        mid: MeshId,
        model: Mat4,
        mouse: egui::Pos2,
        r: Result<EditResult, OpError>,
        seed: u32,
        initial: f32,
    ) {
        let label = kind.label();
        match r {
            Ok(result) => {
                let m = self.scene.mesh_mut(mid).unwrap();
                if let Some(d) = &result.driver {
                    d.apply(m, initial);
                }
                let m = self.scene.mesh(mid).unwrap();
                if let Some(e) = &mut self.edit {
                    if !result.select_faces.is_empty() {
                        e.sel.set_faces(m, &result.select_faces);
                    } else {
                        e.sel.set_verts(m, &result.select_verts);
                    }
                    e.sel_dirty = true;
                }
                let extra = if kind == ParamKind::LoopCut { ", wheel: number of cuts" } else { "" };
                self.info(format!("{label}: move the mouse, type a value{extra}, click/Enter to confirm, right-click/Esc to cancel"));
                self.modal = Some(Modal::Param {
                    kind,
                    result,
                    mesh: mid,
                    model,
                    start_mouse: mouse,
                    numeric: String::new(),
                    value: initial,
                    seed,
                });
            }
            Err(e) => self.error(format!("{label}: {e}")),
        }
    }

    pub fn start_transform(&mut self, kind: TransformKind, mouse: egui::Pos2) {
        if self.modal.is_some() {
            return;
        }
        let (pivot, data) = match self.mode {
            Mode::Object => {
                let objs: Vec<ObjectId> = self.selected.iter().copied().filter(|&o| self.scene.is_live(o)).collect();
                if objs.is_empty() {
                    return self.error("Nothing selected");
                }
                let items: Vec<_> = objs
                    .iter()
                    .map(|&o| (o, self.scene.world_matrix(o), self.scene.parent_world_matrix(o), self.scene.object(o).transform))
                    .collect();
                let pivot = items.iter().map(|i| i.1.w_axis.truncate()).sum::<Vec3>() / items.len() as f32;
                (pivot, TransformData::Objects(items))
            }
            Mode::Edit => {
                let Some((mid, model)) = self.edit_target() else { return };
                let verts = self.edit.as_ref().unwrap().sel.selected_verts();
                if verts.is_empty() {
                    return self.error("Nothing selected");
                }
                let mesh = self.scene.mesh(mid).unwrap();
                let c = verts.iter().map(|&v| mesh.position(v)).sum::<Vec3>() / verts.len() as f32;
                if self.proportional.enabled {
                    // Capture everything within 4x the radius so the wheel
                    // can grow it during the drag.
                    let reach = self.proportional.radius * 4.0;
                    let near = nodrix_operations::transform::distances_to_selection(mesh, &verts, model, reach);
                    let (idx, dist): (Vec<u32>, Vec<f32>) = near.into_iter().unzip();
                    let delta = nodrix_operations::PositionDelta::capture(mesh, idx);
                    (model.transform_point3(c), TransformData::Verts { mesh: mid, delta, model, prop: Some((dist, reach)) })
                } else {
                    let delta = nodrix_operations::PositionDelta::capture(mesh, verts);
                    (model.transform_point3(c), TransformData::Verts { mesh: mid, delta, model, prop: None })
                }
            }
        };
        self.modal = Some(Modal::Transform { kind, axis: None, numeric: String::new(), start_mouse: mouse, pivot, data });
        self.info(format!("{kind:?}: X/Y/Z to constrain, type a value, click/Enter to confirm, right-click/Esc to cancel"));
    }

    pub fn confirm_modal(&mut self) {
        let Some(modal) = self.modal.take() else { return };
        match modal {
            Modal::Transform { kind, data, .. } => match data {
                TransformData::Objects(items) => {
                    let items: Vec<_> =
                        items.into_iter().map(|(o, _, _, before)| (o, before, self.scene.object(o).transform)).collect();
                    self.push(SceneCommand::Transforms { label: format!("{kind:?} object(s)"), items });
                    self.info(format!("{kind:?} done"));
                }
                TransformData::Verts { mesh, mut delta, .. } => {
                    delta.record_new(self.scene.mesh(mesh).unwrap());
                    delta.prune();
                    if !delta.is_noop() {
                        let n = delta.indices.len();
                        self.push(SceneCommand::MeshPositions { label: format!("{kind:?} vertices"), mesh, delta });
                        self.info(format!("{kind:?} {n} vertex(es)"));
                    }
                }
            },
            Modal::Param { kind, mut result, mesh, value, .. } => {
                if let Some(d) = result.driver.take() {
                    d.fold_into(&mut result.patch, value);
                }
                let label = kind.label().to_string();
                self.info(format!("{} ({value:.4})", result.message));
                self.push(SceneCommand::MeshTopology { label, mesh, patch: result.patch });
            }
        }
    }

    pub fn cancel_modal(&mut self) {
        let Some(modal) = self.modal.take() else { return };
        match modal {
            Modal::Transform { data, .. } => match data {
                TransformData::Objects(items) => {
                    for (o, _, _, before) in items {
                        self.scene.object_mut(o).transform = before;
                    }
                }
                TransformData::Verts { mesh, delta, .. } => {
                    if let Some(m) = self.scene.mesh_mut(mesh) {
                        delta.apply_old(m)
                    }
                }
            },
            Modal::Param { result, mesh, .. } => {
                if let Some(m) = self.scene.mesh_mut(mesh) {
                    if let Some(d) = &result.driver {
                        d.apply(m, 0.0);
                    }
                    if let Err(e) = m.revert_patch(&result.patch) {
                        self.error(format!("Cancel failed: {e}"));
                    }
                }
                self.refresh_edit();
            }
        }
        if !self.status_error {
            self.info("Cancelled");
        }
    }

    // ---- files -------------------------------------------------------------------

    fn replace_scene(&mut self, scene: Scene) {
        self.replace_scene_with(scene, true);
    }

    fn replace_scene_with(&mut self, scene: Scene, frame: bool) {
        self.exit_edit();
        self.scene = scene;
        self.budget = crate::budget::Budget::from_saved(self.scene.budget);
        self.history.clear();
        if let Some(r) = &mut self.renderer {
            r.clear_meshes();
            // Reference ids restart per scene; never show a stale texture.
            r.retain_references(|_| false);
        }
        self.ref_failed.clear();
        self.ref_start = None;
        self.subsurf.clear();
        self.selected.clear();
        self.active = self.scene.live_objects().next();
        if frame {
            self.frame_all();
        }
    }

    /// Called every frame: notice when another program saved the project.
    /// Unchanged project: reload at once, keeping the view and selection.
    /// Unsaved edits: ask first (see `disk_conflict`).
    pub fn watch_project_file(&mut self) {
        if !self.watch_reload || self.last_watch.elapsed() < Duration::from_millis(400) {
            return;
        }
        self.last_watch = Instant::now();
        let Some(path) = self.project_path.clone() else { return };
        // Moved or deleted: nothing to reload.
        let Some(stamp) = file_stamp(&path) else { return };
        if Some(stamp) == self.disk_stamp || Some(stamp) == self.disk_conflict {
            return;
        }
        if self.modal.is_some() {
            return; // mid-drag: look again after it ends
        }
        if self.dirty {
            self.disk_conflict = Some(stamp);
            return;
        }
        self.reload_from_disk();
    }

    /// Load the project file again without moving the camera; objects that
    /// were selected stay selected (matched by name).
    pub fn reload_from_disk(&mut self) {
        let Some(path) = self.project_path.clone() else { return };
        let stamp = file_stamp(&path);
        match nodrix_io::nodrix_format::load_scene(&path) {
            Ok(scene) => {
                let selected: Vec<String> = self.selected.iter().map(|&o| self.scene.object(o).name.clone()).collect();
                let active = self.active.map(|o| self.scene.object(o).name.clone());
                let camera = self.camera;
                self.replace_scene_with(scene, false);
                self.camera = camera;
                let find = |name: &str, s: &Scene| s.live_objects().find(|&o| s.object(o).name == name);
                self.selected = selected.iter().filter_map(|n| find(n, &self.scene)).collect();
                self.active = active.and_then(|n| find(&n, &self.scene)).or(self.active);
                self.disk_stamp = stamp;
                self.disk_conflict = None;
                self.reload_failing_since = None;
                self.dirty = false;
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.info(format!("Reloaded {name}: it was changed by another program"));
            }
            Err(e) => {
                // Probably caught mid-write: retry on the next checks.
                let since = *self.reload_failing_since.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_secs(3) {
                    self.disk_stamp = stamp;
                    self.disk_conflict = None;
                    self.reload_failing_since = None;
                    self.error(format!("The file changed on disk but could not be reloaded: {e}"));
                }
            }
        }
    }

    /// Keep the version in the app; the next save overwrites the file.
    pub fn ignore_disk_change(&mut self) {
        self.disk_stamp = self.disk_conflict.take().or(self.disk_stamp);
        self.info("Kept your version. Saving will overwrite the file on disk.");
    }

    pub fn new_scene(&mut self) {
        let mut s = Scene::new();
        s.add_mesh_object("Cube", primitives::cube(2.0));
        self.replace_scene(s);
        self.project_path = None;
        self.dirty = false;
        self.info("New scene");
    }

    pub fn open_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new().add_filter("Nodrix project", &["nodrix"]).pick_file() {
            self.open_path(p);
        }
    }

    pub fn open_path(&mut self, p: PathBuf) {
        let t = Instant::now();
        match nodrix_io::nodrix_format::load_scene(&p) {
            Ok(s) => {
                self.replace_scene(s);
                self.info(format!("Opened {} in {:.0} ms", p.display(), t.elapsed().as_secs_f64() * 1000.0));
                self.disk_stamp = file_stamp(&p);
                self.disk_conflict = None;
                self.project_path = Some(p);
                self.dirty = false;
            }
            Err(e) => self.error(format!("Open failed: {e}")),
        }
    }

    pub fn save(&mut self, save_as: bool) {
        self.exit_edit();
        let path = match (&self.project_path, save_as) {
            (Some(p), false) => Some(p.clone()),
            _ => rfd::FileDialog::new().add_filter("Nodrix project", &["nodrix"]).set_file_name("untitled.nodrix").save_file(),
        };
        let Some(mut path) = path else { return };
        if path.extension().is_none() {
            path.set_extension("nodrix");
        }
        let t = Instant::now();
        match nodrix_io::nodrix_format::save_scene(&self.scene, &path) {
            Ok(bytes) => {
                self.info(format!(
                    "Saved {} ({}) in {:.0} ms",
                    path.display(),
                    nodrix_memory::fmt_bytes(bytes),
                    t.elapsed().as_secs_f64() * 1000.0
                ));
                self.disk_stamp = file_stamp(&path);
                self.disk_conflict = None;
                self.project_path = Some(path);
                self.dirty = false;
                let _ = std::fs::remove_file(autosave_path());
                self.recovery = None;
            }
            Err(e) => self.error(format!("Save failed: {e}")),
        }
    }

    pub fn import_obj(&mut self) {
        let Some(p) = rfd::FileDialog::new().add_filter("Wavefront OBJ", &["obj"]).pick_file() else { return };
        let text = match std::fs::read_to_string(&p) {
            Ok(t) => t,
            Err(e) => return self.error(format!("Import failed: {e}")),
        };
        let r = self.telemetry.measure("Import OBJ", || nodrix_io::obj::import_obj(&text));
        drop(text);
        match r {
            Ok((objs, report)) => {
                self.exit_edit();
                let mut ids = Vec::new();
                let mut created = Vec::new();
                for o in objs {
                    let name = self.scene.unique_name(&o.name);
                    let id = self.scene.add_mesh_object(name, o.mesh);
                    created.push((self.scene.object(id).mesh.unwrap(), None));
                    ids.push(id);
                }
                self.push(SceneCommand::AddObjects { label: "Import OBJ".into(), objects: ids.clone(), created });
                self.active = ids.last().copied();
                self.selected = ids;
                self.frame_selected();
                self.info(format!("Imported {}: {}", p.display(), report.summary()));
            }
            Err(e) => self.error(format!("Import failed: {e}")),
        }
    }

    /// The object's mesh with its modifiers applied: mirror first (welded
    /// along the plane), then live subdivision, as drawn in the viewport.
    pub fn evaluated_mesh(&self, o: ObjectId) -> Option<Mesh> {
        let obj = self.scene.object(o);
        Some(bake(self.scene.object_mesh(o)?.clone(), obj.mirror.axes, obj.subdivision, &obj.name))
    }

    pub fn export_obj(&mut self, selected_only: bool) {
        let Some(mut p) = rfd::FileDialog::new().add_filter("Wavefront OBJ", &["obj"]).set_file_name("export.obj").save_file()
        else {
            return;
        };
        if p.extension().is_none() {
            p.set_extension("obj");
        }
        let baked = self.export_meshes(selected_only);
        let mtl_name = p.with_extension("mtl");
        let lib = mtl_name.file_name().map(|n| n.to_string_lossy().into_owned());
        let items: Vec<nodrix_io::obj::ExportItem> = baked
            .iter()
            .map(|(o, mesh)| {
                let obj = self.scene.object(*o);
                nodrix_io::obj::ExportItem {
                    name: obj.name.as_str(),
                    mesh,
                    matrix: self.scene.world_matrix(*o),
                    material: self.scene.materials.get(obj.material as usize).map(|m| m.name.as_str()),
                    smooth: obj.smooth,
                }
            })
            .collect();
        let faces: usize = baked.iter().map(|(_, m)| m.face_count()).sum();
        let text = nodrix_io::obj::export_obj_items(&items, lib.as_deref());
        let mtl = nodrix_io::obj::export_mtl(&self.scene.materials);
        match std::fs::write(&p, text).and_then(|_| std::fs::write(&mtl_name, mtl)) {
            Ok(()) => self.info(format!(
                "Exported {} object(s), {faces} faces (modifiers applied) to {} + {}",
                items.len(),
                p.display(),
                lib.as_deref().unwrap_or("")
            )),
            Err(e) => self.error(format!("Export failed: {e}")),
        }
    }

    /// Objects to export with their modifiers applied: what you see
    /// (mirrored halves, live subdivision) is what gets written.
    fn export_meshes(&self, selected_only: bool) -> Vec<(ObjectId, Mesh)> {
        self.scene
            .live_objects()
            .filter(|o| !selected_only || self.selected.contains(o))
            .filter(|&o| self.scene.object(o).mesh.is_some())
            .filter_map(|o| Some((o, self.evaluated_mesh(o)?)))
            .collect()
    }

    /// Export as glTF binary (.glb): one self-contained file for game
    /// engines, the web and AR viewers.
    pub fn export_glb(&mut self, selected_only: bool) {
        let Some(mut p) = rfd::FileDialog::new().add_filter("glTF binary", &["glb"]).set_file_name("export.glb").save_file() else {
            return;
        };
        if p.extension().is_none() {
            p.set_extension("glb");
        }
        let baked = self.export_meshes(selected_only);
        let items: Vec<nodrix_io::glb::GlbItem> = baked
            .iter()
            .map(|(o, mesh)| {
                let obj = self.scene.object(*o);
                nodrix_io::glb::GlbItem {
                    name: obj.name.as_str(),
                    mesh,
                    matrix: self.scene.world_matrix(*o),
                    material: Some(obj.material as usize),
                    smooth: obj.smooth,
                }
            })
            .collect();
        let (bytes, stats) = nodrix_io::glb::export_glb(&items, &self.scene.materials);
        match std::fs::write(&p, &bytes) {
            Ok(()) => self.info(format!(
                "Exported {} object(s), {} triangles (modifiers applied) to {} ({})",
                stats.meshes,
                stats.triangles,
                p.display(),
                nodrix_memory::fmt_bytes(bytes.len())
            )),
            Err(e) => self.error(format!("Export failed: {e}")),
        }
    }

    pub fn recover(&mut self) {
        let p = autosave_path();
        match nodrix_io::nodrix_format::load_scene(&p) {
            Ok(s) => {
                self.replace_scene(s);
                self.project_path = None;
                self.dirty = true;
                self.recovery = None;
                self.info("Recovered autosave. Save it to keep it.");
            }
            Err(e) => self.error(format!("Recovery failed: {e}")),
        }
    }

    /// Serialize on the UI thread (fast, consistent), write on a worker
    /// thread with an atomic rename so a crash mid-write is harmless.
    pub fn maybe_autosave(&mut self) {
        if !self.dirty || self.modal.is_some() || self.last_autosave.elapsed() < AUTOSAVE_EVERY {
            return;
        }
        self.last_autosave = Instant::now();
        let bytes = nodrix_io::nodrix_format::write_scene(&self.scene);
        let path = autosave_path();
        std::thread::spawn(move || {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = nodrix_io::nodrix_format::write_atomic(&path, &bytes);
        });
    }

    // ---- view --------------------------------------------------------------------

    fn frame_objects(&mut self, objs: &[ObjectId]) {
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for &o in objs {
            if let Some((a, b)) = self.scene.object_mesh(o).and_then(|m| m.bounds()) {
                let w = self.scene.world_matrix(o);
                // Include the live mirror modifier's reflected copies.
                let mirrored = std::iter::once(Mat4::IDENTITY).chain(self.scene.object(o).mirror.reflections());
                for (i, r) in (0..8).flat_map(|i| mirrored.clone().map(move |r| (i, r))) {
                    let w = w * r;
                    let c = Vec3::new(
                        if i & 1 == 0 { a.x } else { b.x },
                        if i & 2 == 0 { a.y } else { b.y },
                        if i & 4 == 0 { a.z } else { b.z },
                    );
                    let p = w.transform_point3(c);
                    lo = lo.min(p);
                    hi = hi.max(p);
                }
            }
        }
        if lo.x <= hi.x {
            self.camera.frame((lo + hi) * 0.5, (hi - lo).length() * 0.5);
        }
    }

    pub fn frame_all(&mut self) {
        let all: Vec<ObjectId> = self.scene.live_objects().collect();
        self.frame_objects(&all);
    }

    pub fn frame_selected(&mut self) {
        if let Some(e) = &self.edit {
            let mesh = self.scene.mesh(e.mesh).unwrap();
            let verts = e.sel.selected_verts();
            if !verts.is_empty() {
                let w = self.scene.world_matrix(e.object);
                let pts: Vec<Vec3> = verts.iter().map(|&v| w.transform_point3(mesh.position(v))).collect();
                let lo = pts.iter().fold(Vec3::splat(f32::MAX), |a, &p| a.min(p));
                let hi = pts.iter().fold(Vec3::splat(f32::MIN), |a, &p| a.max(p));
                self.camera.frame((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(0.2));
                return;
            }
        }
        let sel = if self.selected.is_empty() { self.scene.live_objects().collect() } else { self.selected.clone() };
        self.frame_objects(&sel);
    }
}
