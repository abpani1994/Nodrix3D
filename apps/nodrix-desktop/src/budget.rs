//! Budget mode and the live export meter.
//!
//! The meter shows what *Export > Everything as GLB* would write right now:
//! the exact file size and triangle count with modifiers applied. It runs
//! the real exporter on a worker thread, and only when the scene actually
//! changed (a cheap fingerprint is compared a few times a second), so the
//! UI never waits for it.
//!
//! A budget is a triangle and file-size target (presets for common uses, or
//! custom numbers). The Budget card compares the measurement against it,
//! lists the heaviest objects, and *Fit to budget* lowers live subdivision
//! levels on the heaviest objects until the estimate fits (one undo step).

use crate::app::{bake, NodrixApp};
use crate::theme;
use eframe::egui::{self, Color32, RichText, Sense};
use nodrix_core::math::Mat4;
use nodrix_geometry::Mesh;
use nodrix_memory::fmt_bytes;
use nodrix_scene::{BudgetPreset, ExportBudget, Material, ObjectId, Scene, SceneCommand};
use std::hash::{Hash, Hasher};
use std::sync::mpsc;
use std::time::{Duration, Instant};

// ---- budget ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    None,
    Mobile,
    Web,
    Pc,
    Custom,
}

impl Preset {
    pub const ALL: [(Preset, &'static str); 5] =
        [(Preset::None, "None"), (Preset::Mobile, "Mobile"), (Preset::Web, "Web"), (Preset::Pc, "PC"), (Preset::Custom, "Custom")];

    /// (triangles, bytes). Starting points, not rules: every engine and
    /// store has its own limits.
    pub fn limits(self) -> Option<(usize, usize)> {
        const MB: usize = 1024 * 1024;
        match self {
            Preset::None | Preset::Custom => None,
            Preset::Mobile => Some((20_000, 2 * MB)),
            Preset::Web => Some((100_000, 8 * MB)),
            Preset::Pc => Some((500_000, 32 * MB)),
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Preset::None => "No target. The meter still shows what an export would write.",
            Preset::Mobile => "A phone game character or prop.",
            Preset::Web => "A model for a web page, an online store or AR.",
            Preset::Pc => "A hero asset for a PC or console game.",
            Preset::Custom => "Your own limits.",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub preset: Preset,
    pub max_triangles: usize,
    pub max_bytes: usize,
}

impl Default for Budget {
    fn default() -> Self {
        let (t, b) = Preset::Web.limits().unwrap();
        Self { preset: Preset::None, max_triangles: t, max_bytes: b }
    }
}

impl Budget {
    pub fn active(&self) -> bool {
        self.preset != Preset::None
    }

    pub fn set_preset(&mut self, p: Preset) {
        self.preset = p;
        if let Some((t, b)) = p.limits() {
            self.max_triangles = t;
            self.max_bytes = b;
        }
    }

    /// The form saved in the project (`None` when there is no target).
    pub fn to_saved(&self) -> Option<ExportBudget> {
        let preset = match self.preset {
            Preset::None => return None,
            Preset::Mobile => BudgetPreset::Mobile,
            Preset::Web => BudgetPreset::Web,
            Preset::Pc => BudgetPreset::Pc,
            Preset::Custom => BudgetPreset::Custom,
        };
        Some(ExportBudget { preset, max_triangles: self.max_triangles as u64, max_bytes: self.max_bytes as u64 })
    }

    /// The budget a loaded project asks for. Saved limits win over the
    /// preset's current numbers, so a file keeps meaning what it meant.
    pub fn from_saved(saved: Option<ExportBudget>) -> Self {
        let Some(b) = saved else { return Self::default() };
        let preset = match b.preset {
            BudgetPreset::Mobile => Preset::Mobile,
            BudgetPreset::Web => Preset::Web,
            BudgetPreset::Pc => Preset::Pc,
            BudgetPreset::Custom => Preset::Custom,
        };
        let clamp = |x: u64| usize::try_from(x).unwrap_or(usize::MAX).max(1);
        Self { preset, max_triangles: clamp(b.max_triangles), max_bytes: clamp(b.max_bytes) }
    }

    /// The larger of the two fractions used (1.0 = exactly at the limit).
    pub fn usage(&self, m: &Measurement) -> f32 {
        let t = m.triangles as f32 / self.max_triangles.max(1) as f32;
        let b = m.bytes as f32 / self.max_bytes.max(1) as f32;
        t.max(b)
    }
}

/// Green-free traffic light: accent while comfortably inside, orange when
/// close (90 %+), red when over.
pub fn usage_color(p: &theme::Palette, usage: f32) -> Color32 {
    if usage > 1.0 {
        p.red
    } else if usage >= 0.9 {
        p.orange
    } else {
        p.accent
    }
}

/// 48,696 -> "48.7k".
pub fn fmt_count(n: usize) -> String {
    if n < 1000 {
        n.to_string()
    } else if n < 1_000_000 {
        let k = n as f64 / 1000.0;
        if k < 100.0 { format!("{k:.1}k") } else { format!("{k:.0}k") }
    } else {
        format!("{:.2}M", n as f64 / 1e6)
    }
}

// ---- meter ----------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ObjectSize {
    pub object: ObjectId,
    pub name: String,
    pub triangles: usize,
    pub bytes: usize,
    pub subdivision: u8,
}

#[derive(Clone, Debug)]
pub struct Measurement {
    /// Exact `.glb` file size.
    pub bytes: usize,
    pub triangles: usize,
    pub vertices: usize,
    /// Objects with geometry, heaviest first.
    pub objects: Vec<ObjectSize>,
    pub took: Duration,
}

struct Snapshot {
    object: ObjectId,
    name: String,
    cage: Mesh,
    mirror: [bool; 3],
    subdivision: u8,
    matrix: Mat4,
    material: u32,
    smooth: bool,
}

/// How often the scene fingerprint is compared.
const CHECK_EVERY: Duration = Duration::from_millis(120);

pub struct ExportMeter {
    pub result: Option<Measurement>,
    /// Fingerprint the current result was measured from.
    measured: Option<u64>,
    /// Latest fingerprint seen.
    current: Option<u64>,
    job: Option<(u64, mpsc::Receiver<Measurement>)>,
    last_check: Option<Instant>,
}

impl Default for ExportMeter {
    fn default() -> Self {
        Self { result: None, measured: None, current: None, job: None, last_check: None }
    }
}

/// Everything the GLB depends on, hashed: objects, their cages (topology
/// revision plus a position fingerprint), modifiers, transforms, names and
/// materials.
pub fn fingerprint(scene: &Scene) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for o in scene.live_objects() {
        let obj = scene.object(o);
        let Some(mesh) = scene.object_mesh(o) else { continue };
        o.0.hash(&mut h);
        obj.name.hash(&mut h);
        mesh.topology_revision.hash(&mut h);
        mesh.vertex_count().hash(&mut h);
        crate::modeling::signature(mesh).hash(&mut h);
        obj.mirror.axes.hash(&mut h);
        obj.subdivision.hash(&mut h);
        obj.smooth.hash(&mut h);
        obj.material.hash(&mut h);
        for x in scene.world_matrix(o).to_cols_array() {
            x.to_bits().hash(&mut h);
        }
    }
    for m in &scene.materials {
        m.name.hash(&mut h);
        for x in m.base_color.into_iter().chain([m.metallic, m.roughness]) {
            x.to_bits().hash(&mut h);
        }
    }
    h.finish()
}

/// Copies of what the exporter needs, so measuring can run on another thread.
fn snapshot(scene: &Scene) -> Vec<Snapshot> {
    scene
        .live_objects()
        .filter_map(|o| {
            let obj = scene.object(o);
            Some(Snapshot {
                object: o,
                name: obj.name.clone(),
                cage: scene.object_mesh(o)?.clone(),
                mirror: obj.mirror.axes,
                subdivision: obj.subdivision,
                matrix: scene.world_matrix(o),
                material: obj.material,
                smooth: obj.smooth,
            })
        })
        .collect()
}

/// Measure on the calling thread (command line).
pub fn measure_scene(scene: &Scene) -> Measurement {
    measure(snapshot(scene), scene.materials.clone())
}

fn measure(snaps: Vec<Snapshot>, materials: Vec<Material>) -> Measurement {
    let t = Instant::now();
    let baked: Vec<Mesh> = snaps.iter().map(|s| bake(s.cage.clone(), s.mirror, s.subdivision, &s.name)).collect();
    let items: Vec<nodrix_io::glb::GlbItem> = snaps
        .iter()
        .zip(&baked)
        .map(|(s, mesh)| nodrix_io::glb::GlbItem {
            name: &s.name,
            mesh,
            matrix: s.matrix,
            material: Some(s.material as usize),
            smooth: s.smooth,
        })
        .collect();
    let (bytes, stats, sizes) = nodrix_io::glb::export_glb_detailed(&items, &materials);
    let mut objects: Vec<ObjectSize> = snaps
        .iter()
        .zip(&sizes)
        .filter(|(_, z)| z.triangles > 0)
        .map(|(s, z)| ObjectSize {
            object: s.object,
            name: s.name.clone(),
            triangles: z.triangles,
            bytes: z.bytes,
            subdivision: s.subdivision,
        })
        .collect();
    objects.sort_by(|a, b| b.triangles.cmp(&a.triangles).then(b.bytes.cmp(&a.bytes)));
    Measurement { bytes: bytes.len(), triangles: stats.triangles, vertices: stats.vertices, objects, took: t.elapsed() }
}

impl ExportMeter {
    /// True while the shown result is older than the scene.
    pub fn stale(&self) -> bool {
        self.current.is_none() || self.current != self.measured
    }

    /// Collect a finished measurement, notice scene changes, and start a new
    /// measurement when needed (at most one runs at a time).
    pub fn poll(&mut self, scene: &Scene, ctx: &egui::Context) {
        if let Some((key, rx)) = &self.job {
            match rx.try_recv() {
                Ok(m) => {
                    self.measured = Some(*key);
                    self.result = Some(m);
                    self.job = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    // The worker failed; do not retry the same scene state.
                    self.measured = Some(*key);
                    self.job = None;
                }
            }
        }
        if self.last_check.is_some_and(|t| t.elapsed() < CHECK_EVERY) {
            if self.job.is_some() || self.stale() {
                ctx.request_repaint_after(CHECK_EVERY);
            }
            return;
        }
        self.last_check = Some(Instant::now());
        let key = fingerprint(scene);
        self.current = Some(key);
        if self.job.is_none() && self.measured != Some(key) {
            let snaps = snapshot(scene);
            let materials = scene.materials.clone();
            let (tx, rx) = mpsc::channel();
            let repaint = ctx.clone();
            let spawned = std::thread::Builder::new().name("export-meter".into()).spawn(move || {
                let _ = tx.send(measure(snaps, materials));
                repaint.request_repaint();
            });
            if spawned.is_ok() {
                self.job = Some((key, rx));
            } else {
                self.measured = Some(key);
            }
        }
        if self.job.is_some() || self.stale() {
            ctx.request_repaint_after(CHECK_EVERY);
        }
    }
}

// ---- fit to budget --------------------------------------------------------------------

/// New subdivision levels that bring the estimate within the budget:
/// repeatedly lower the level of the object with the most triangles that
/// still has one. One Catmull-Clark level multiplies faces by about 4, so a
/// level down divides that object's triangles and bytes by about 4. Returns
/// (object, new level) for each changed object; the meter then re-measures
/// exactly.
pub fn plan_fit(m: &Measurement, max_triangles: usize, max_bytes: usize) -> Vec<(ObjectId, u8)> {
    let mut objs: Vec<(ObjectId, usize, usize, u8, u8)> =
        m.objects.iter().map(|o| (o.object, o.triangles, o.bytes, o.subdivision, o.subdivision)).collect();
    let mut tris = m.triangles;
    let mut bytes = m.bytes;
    while tris > max_triangles || bytes > max_bytes {
        let Some(o) = objs.iter_mut().filter(|o| o.3 > 0).max_by_key(|o| (o.1, o.2)) else { break };
        let (t, b) = (o.1 / 4, o.2 / 4);
        tris -= o.1 - t;
        bytes -= o.2 - b;
        o.1 = t;
        o.2 = b;
        o.3 -= 1;
    }
    objs.into_iter().filter(|o| o.3 != o.4).map(|o| (o.0, o.3)).collect()
}

// ---- UI -------------------------------------------------------------------------------

/// A thin rounded progress bar; `frac` may exceed 1 (drawn full, in red).
fn bar(ui: &mut egui::Ui, frac: f32, color: Color32) {
    let p = theme::palette(ui);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), Sense::hover());
    ui.painter().rect_filled(rect, 3, p.fill_strong);
    let mut fill = rect;
    fill.set_width(rect.width() * frac.clamp(0.0, 1.0));
    if fill.width() > 0.5 {
        ui.painter().rect_filled(fill, 3, color);
    }
}

impl NodrixApp {
    /// Apply [`plan_fit`] as one undo step.
    pub fn fit_to_budget(&mut self) {
        let Some(m) = self.meter.result.clone() else { return };
        let plan = plan_fit(&m, self.budget.max_triangles, self.budget.max_bytes);
        if plan.is_empty() {
            return self.error("Nothing to lower: no object over the budget has live subdivision");
        }
        let mut cmds = Vec::new();
        let mut names = Vec::new();
        for &(o, level) in &plan {
            if !self.scene.is_live(o) {
                continue;
            }
            let before = self.scene.object(o).subdivision;
            self.scene.object_mut(o).subdivision = level;
            cmds.push(SceneCommand::Subdivision { object: o, before, after: level });
            names.push(format!("{} {before}\u{2192}{level}", self.scene.object(o).name));
        }
        let n = cmds.len();
        self.push(SceneCommand::Batch { label: "Fit to budget".into(), cmds });
        self.info(format!("Fit to budget: lowered subdivision on {n} object(s): {}", names.join(", ")));
    }

    pub fn budget_panel(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui);
        let mut preset = self.budget.preset;
        if theme::segmented(ui, &mut preset, &Preset::ALL, Some(ui.available_width())) {
            self.budget.set_preset(preset);
        }
        ui.add(egui::Label::new(RichText::new(self.budget.preset.hint()).small().color(p.secondary)).wrap());
        ui.add_space(4.0);

        if self.budget.preset == Preset::Custom {
            let mut tris = self.budget.max_triangles as u64;
            let mut mb = self.budget.max_bytes as f64 / (1024.0 * 1024.0);
            let t = theme::row(ui, "Max triangles", |ui| {
                ui.add(egui::DragValue::new(&mut tris).range(100..=50_000_000).speed(100.0)).changed()
            });
            let b = theme::row(ui, "Max file size", |ui| {
                ui.add(egui::DragValue::new(&mut mb).range(0.05..=2048.0).speed(0.05).max_decimals(2).suffix(" MB")).changed()
            });
            if t {
                self.budget.max_triangles = tris as usize;
            }
            if b {
                self.budget.max_bytes = (mb * 1024.0 * 1024.0).round() as usize;
            }
        }
        // The budget is part of the project: keep the scene's copy in step.
        let saved = self.budget.to_saved();
        if saved != self.scene.budget {
            self.scene.budget = saved;
            self.dirty = true;
        }

        let Some(m) = self.meter.result.clone() else {
            ui.label(RichText::new("Measuring\u{2026}").color(p.secondary));
            return;
        };
        let stale = self.meter.stale();
        let value_color = if stale { p.tertiary } else { p.label };
        let active = self.budget.active();
        let tri_frac = m.triangles as f32 / self.budget.max_triangles.max(1) as f32;
        let byte_frac = m.bytes as f32 / self.budget.max_bytes.max(1) as f32;

        let meter_row = |ui: &mut egui::Ui, label: &str, value: String, limit: String, frac: f32| {
            theme::row(ui, label, |ui| {
                if active {
                    ui.label(RichText::new(format!(" / {limit}")).color(p.secondary));
                }
                ui.label(RichText::new(value).color(value_color));
            });
            if active {
                bar(ui, frac, usage_color(&p, frac));
                ui.add_space(4.0);
            }
        };
        meter_row(ui, "Triangles", fmt_count(m.triangles), fmt_count(self.budget.max_triangles), tri_frac);
        meter_row(ui, "GLB file", fmt_bytes(m.bytes), fmt_bytes(self.budget.max_bytes), byte_frac);

        if active {
            let over = tri_frac > 1.0 || byte_frac > 1.0;
            let fit = plan_fit(&m, self.budget.max_triangles, self.budget.max_bytes);
            if over {
                let by = if tri_frac >= byte_frac {
                    format!("{} triangles", fmt_count(m.triangles - self.budget.max_triangles))
                } else {
                    fmt_bytes(m.bytes - self.budget.max_bytes)
                };
                ui.label(RichText::new(format!("Over budget by {by}")).color(p.red));
                if !fit.is_empty() {
                    let resp = ui.add(theme::tinted(ui, "Fit to budget")).on_hover_text(
                        "Lowers live subdivision on the heaviest objects until the scene fits (one undo step). \
                         The cages you edit are not changed.",
                    );
                    if resp.clicked() {
                        self.fit_to_budget();
                    }
                } else {
                    ui.add(
                        egui::Label::new(
                            RichText::new("No subdivision left to lower: simplify the heaviest objects below.")
                                .small()
                                .color(p.secondary),
                        )
                        .wrap(),
                    );
                }
            } else if !stale {
                let left = 1.0 - self.budget.usage(&m);
                ui.label(RichText::new(format!("Within budget, {:.0} % to spare", left * 100.0)).color(p.secondary));
            }
        }

        if !m.objects.is_empty() {
            theme::hairline(ui);
            ui.label(RichText::new("Heaviest objects").small().color(p.secondary));
            for o in m.objects.iter().take(5) {
                let share = o.triangles as f32 / m.triangles.max(1) as f32;
                let selected = self.selected.contains(&o.object);
                let row = ui.horizontal(|ui| {
                    theme::row(ui, &o.name, |ui| {
                        let sub = if o.subdivision > 0 { format!("  \u{00b7}  sub {}", o.subdivision) } else { String::new() };
                        ui.label(
                            RichText::new(format!("{}  \u{00b7}  {:.0} %{sub}", fmt_count(o.triangles), share * 100.0))
                                .color(if selected { p.accent } else { p.secondary }),
                        );
                    });
                });
                let click = ui
                    .interact(row.response.rect, ui.scope_id().with(("heavy", o.object.0)), Sense::click())
                    .on_hover_text(format!("{} in the file. Click to select.", fmt_bytes(o.bytes)));
                if click.clicked() && self.mode == crate::app::Mode::Object && self.scene.is_live(o.object) {
                    self.selected = vec![o.object];
                    self.active = Some(o.object);
                }
            }
        }
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "What Export > GLB writes now, modifiers applied. Measured in {:.0} ms.",
                    m.took.as_secs_f64() * 1000.0
                ))
                .small()
                .color(p.tertiary),
            )
            .wrap(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(id: u32, triangles: usize, subdivision: u8) -> ObjectSize {
        ObjectSize { object: ObjectId(id), name: format!("o{id}"), triangles, bytes: triangles * 50, subdivision }
    }

    fn measurement(objects: Vec<ObjectSize>) -> Measurement {
        let triangles = objects.iter().map(|o| o.triangles).sum();
        let bytes = objects.iter().map(|o| o.bytes).sum::<usize>() + 2000;
        Measurement { bytes, triangles, vertices: 0, objects, took: Duration::ZERO }
    }

    #[test]
    fn budget_round_trips_through_the_project() {
        assert_eq!(Budget::default().to_saved(), None);
        for preset in [Preset::Mobile, Preset::Web, Preset::Pc] {
            let mut b = Budget::default();
            b.set_preset(preset);
            let back = Budget::from_saved(b.to_saved());
            assert_eq!((back.preset, back.max_triangles, back.max_bytes), (preset, b.max_triangles, b.max_bytes));
        }
        let custom = Budget { preset: Preset::Custom, max_triangles: 7_777, max_bytes: 123_456 };
        let back = Budget::from_saved(custom.to_saved());
        assert_eq!((back.preset, back.max_triangles, back.max_bytes), (Preset::Custom, 7_777, 123_456));
        assert_eq!(Budget::from_saved(None).preset, Preset::None);
    }

    #[test]
    fn counts_read_naturally() {
        assert_eq!(fmt_count(999), "999");
        assert_eq!(fmt_count(48_696), "48.7k");
        assert_eq!(fmt_count(150_000), "150k");
        assert_eq!(fmt_count(2_500_000), "2.50M");
    }

    #[test]
    fn fit_lowers_heaviest_first_and_stops_when_inside() {
        let m = measurement(vec![obj(0, 32_000, 2), obj(1, 8_000, 2), obj(2, 4_000, 0)]);
        // 44k triangles, target 20k: lowering the 32k object once (-> 8k) gives 20k.
        let plan = plan_fit(&m, 20_000, usize::MAX);
        assert_eq!(plan, vec![(ObjectId(0), 1)]);
        // Already inside: nothing to do.
        assert!(plan_fit(&m, 50_000, usize::MAX).is_empty());
    }

    #[test]
    fn fit_respects_the_file_size_too() {
        let m = measurement(vec![obj(0, 16_000, 1), obj(1, 16_000, 1)]);
        // Triangles fit, bytes (1.6 MB + 2 KB) do not: both levels go down.
        let plan = plan_fit(&m, 100_000, 600_000);
        assert_eq!(plan.len(), 2);
        assert!(plan.iter().all(|&(_, l)| l == 0));
    }

    #[test]
    fn fit_never_goes_below_zero() {
        let m = measurement(vec![obj(0, 90_000, 0)]);
        assert!(plan_fit(&m, 1_000, 1_000).is_empty());
    }
}
