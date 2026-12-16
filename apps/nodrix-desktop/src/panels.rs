//! Workspace layout: top bar, tools card column, object / inspector column,
//! status line, and the 3D view in the middle.

use crate::app::{Mode, NodrixApp, ParamKind, TransformKind};
use crate::theme::{self, Icon};
use eframe::egui::{self, vec2, Align, Layout, Margin, RichText, Sense};
use nodrix_core::math::{EulerRot, Quat};
use nodrix_geometry::primitives;
use nodrix_memory::{fmt_bytes, MemoryProfile};
use nodrix_operations::SelectMode;
use nodrix_renderer::ShadingMode;
use nodrix_scene::SceneCommand;

/// Primitives offered by the Add menu and the Add card.
const PRIMITIVES: [(&str, fn() -> nodrix_geometry::Mesh); 6] = [
    ("Cube", || primitives::cube(2.0)),
    ("Sphere", || primitives::uv_sphere(32, 16, 1.0)),
    ("Cylinder", || primitives::cylinder(32, 1.0, 2.0)),
    ("Torus", || primitives::torus(48, 12, 1.0, 0.25)),
    ("Plane", || primitives::plane(2.0)),
    ("Grid", || primitives::grid(10, 10, 2.0)),
];

impl eframe::App for NodrixApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Tab toggles edit mode; keep egui from using it for focus navigation.
        if !ctx.egui_wants_keyboard_input() {
            if raw.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Tab, pressed: true, repeat: false, .. })) {
                self.pending_tab = true;
            }
            raw.events.retain(|e| !matches!(e, egui::Event::Key { key: egui::Key::Tab, .. }));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Match the title bar to the appearance: after each appearance change,
        // whenever the window gains focus, and a few times during the first
        // seconds. At start-up the window may not be on screen yet when a sync
        // runs, and Windows then drops the repaint.
        self.frames += 1;
        let focused = ctx.input(|i| i.focused);
        let age = self.started.elapsed().as_secs_f32();
        let checkpoint = [0.3f32, 0.8, 1.5, 3.0].iter().filter(|&&t| age >= t).count() as u8;
        if (focused && !self.was_focused) || checkpoint > self.title_bar_checkpoint {
            self.title_bar_synced = None;
            self.title_bar_checkpoint = checkpoint;
        }
        self.was_focused = focused;
        if age < 3.2 {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if self.frames >= 3 && self.title_bar_synced != Some(self.appearance) {
            theme::sync_title_bar(frame, self.appearance == theme::Appearance::Dark);
            self.title_bar_synced = Some(self.appearance);
        } else if self.title_bar_synced.is_none() {
            ctx.request_repaint();
        }
        let dt = ctx.input(|i| i.unstable_dt) * 1000.0;
        self.frame_ms.push_back(dt);
        if self.frame_ms.len() > 120 {
            self.frame_ms.pop_front();
        }
        self.maybe_autosave();
        self.poll_agents_switch();
        self.meter.poll(&self.scene, &ctx);
        self.watch_project_file();
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        for p in dropped {
            self.open_any(p);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(500));

        let p = theme::palette(ui);
        let column = |left: i8, right: i8| egui::Frame::new().fill(p.bg).inner_margin(Margin { left, right, top: 12, bottom: 6 });

        egui::Panel::top("bar")
            .frame(egui::Frame::new().fill(p.bar).inner_margin(Margin::symmetric(12, 8)))
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status")
            .exact_size(26.0)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(p.bg).inner_margin(Margin::symmetric(16, 0)))
            .show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("tools").exact_size(220.0).show_separator_line(false).frame(column(12, 4)).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.toolbar(ui));
        });
        egui::Panel::right("side").default_size(330.0).resizable(true).show_separator_line(false).frame(column(4, 12)).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                theme::section(ui, "Objects", |ui| self.outliner(ui));
                theme::section(ui, "Budget", |ui| self.budget_panel(ui));
                self.inspector(ui);
                self.references_panel(ui);
                if self.show_memory {
                    theme::section(ui, "Memory", |ui| self.memory_panel(ui));
                }
            });
        });
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(Margin { left: 6, right: 6, top: 12, bottom: 0 }))
            .show(ui, |ui| self.viewport_ui(ui));

        if self.disk_conflict.is_some() {
            let name = self
                .project_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            egui::Window::new("File changed on disk")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_TOP, [0.0, 80.0])
                .show(&ctx, |ui| {
                    ui.label(format!("{name} was changed by another program, and you have unsaved changes."));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::filled(ui, "Reload from disk")).on_hover_text("Your unsaved changes are lost").clicked() {
                            self.reload_from_disk();
                        }
                        if ui.add(theme::tinted(ui, "Keep my version")).clicked() {
                            self.ignore_disk_change();
                        }
                    });
                });
        }

        if self.show_help {
            let mut open = true;
            // Fit inside the app window: the list scrolls when the window is short.
            let screen = ctx.content_rect();
            let list_height = (screen.height() - 170.0).max(120.0);
            egui::Window::new("Keyboard & mouse")
                .open(&mut open)
                .resizable(false)
                .collapsible(false)
                .constrain(true)
                .pivot(egui::Align2::CENTER_TOP)
                .default_pos(egui::pos2(screen.center().x, screen.top() + 40.0))
                .show(&ctx, |ui| {
                    // A solid scroll bar with its own column, so it is always
                    // visible when the list is cut and never covers the text.
                    ui.style_mut().spacing.scroll = egui::style::ScrollStyle::solid();
                    egui::ScrollArea::vertical()
                        .max_height(list_height)
                        .min_scrolled_height(list_height)
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                        .show(ui, help);
                });
            self.show_help = open;
        }
    }
}

fn help(ui: &mut egui::Ui) {
    let p = theme::palette(ui);
    egui::Grid::new("help").num_columns(2).spacing([24.0, 8.0]).show(ui, |ui| {
        for (k, d) in [
            ("MMB drag / Alt+LMB", "Orbit"),
            ("Shift+MMB / RMB drag", "Pan"),
            ("Wheel / Ctrl+MMB", "Zoom"),
            ("F / .   Home", "Frame selected / all"),
            ("1 3 7 (object mode), 5", "Front / right / top, ortho toggle"),
            ("Tab", "Object / edit mode"),
            ("1 2 3 (edit mode)", "Vertex / edge / face select"),
            ("LMB, Shift+LMB", "Select, toggle"),
            ("LMB drag (Shift add, Ctrl remove)", "Box select"),
            ("A, Alt+A", "Select all toggle, none"),
            ("G R S", "Move / rotate / scale"),
            ("  then X Y Z, digits", "Constrain axis, exact value"),
            ("  LMB / Enter, RMB / Esc", "Confirm, cancel"),
            ("E", "Extrude faces"),
            ("I", "Inset faces"),
            ("Ctrl+R", "Loop cut at hovered edge (wheel / PgUp PgDn: cuts)"),
            ("Ctrl+B", "Bevel selected edges"),
            ("Alt+click / double-click edge", "Select edge loop (face loop in face mode)"),
            ("O", "Proportional editing (wheel while moving: radius)"),
            ("Ctrl+0 1 2 3", "Live subdivision level"),
            ("M", "Merge at center"),
            ("X / Delete", "Delete"),
            ("Shift+D, Alt+D", "Duplicate (copy-on-write), linked"),
            ("Alt+Z", "X-ray"),
            ("Ctrl+Z, Ctrl+Shift+Z / Ctrl+Y", "Undo, redo"),
            ("Ctrl+S, Ctrl+Shift+S, Ctrl+O, Ctrl+N", "Save, save as, open, new"),
        ] {
            ui.label(RichText::new(k).color(p.secondary));
            ui.label(d);
            ui.end_row();
        }
    });
}

impl NodrixApp {
    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui);
        let bar = ui.max_rect();
        ui.horizontal(|ui| {
            ui.set_min_height(32.0);
            if let Some(t) = &self.logo {
                ui.add(egui::Image::new((t.id(), vec2(24.0, 24.0))).corner_radius(6));
            }
            ui.label(RichText::new("Nodrix").font(theme::semibold(16.0)));
            let title = match &self.project_path {
                Some(p) => p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default(),
                None => "Untitled".into(),
            };
            ui.label(RichText::new(format!("{title}{}", if self.dirty { "  •" } else { "" })).color(p.secondary));
            ui.add_space(10.0);
            egui::MenuBar::new().ui(ui, |ui| self.menus(ui));

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                egui::containers::menu::MenuButton::from_button(theme::filled(ui, "Export")).ui(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new("GLB · games, web, AR").small().weak()).selectable(false));
                    if ui.button("Everything as GLB…").clicked() {
                        self.export_glb(false);
                        ui.close();
                    }
                    if ui.button("Selected as GLB…").clicked() {
                        self.export_glb(true);
                        ui.close();
                    }
                    ui.separator();
                    ui.add(egui::Label::new(RichText::new("OBJ · works in most 3D apps").small().weak()).selectable(false));
                    if ui.button("Everything as OBJ…").clicked() {
                        self.export_obj(false);
                        ui.close();
                    }
                    if ui.button("Selected as OBJ…").clicked() {
                        self.export_obj(true);
                        ui.close();
                    }
                });
                egui::containers::menu::MenuButton::from_button(theme::tinted(ui, "+  Add")).ui(ui, |ui| self.add_menu(ui));
                ui.add_space(6.0);
                ui.add_enabled_ui(self.history.can_redo(), |ui| {
                    if theme::icon_button(ui, Icon::Redo, "Redo (Ctrl+Shift+Z)").clicked() {
                        self.redo();
                    }
                });
                ui.add_enabled_ui(self.history.can_undo(), |ui| {
                    if theme::icon_button(ui, Icon::Undo, "Undo (Ctrl+Z)").clicked() {
                        self.undo();
                    }
                });
                if theme::icon_button(ui, Icon::Help, "Keyboard & mouse (F1)").clicked() {
                    self.show_help = !self.show_help;
                }
                ui.add_space(10.0);
                self.agents_switch(ui);
            });
        });

        // Object / Edit switch, centred in the bar.
        let w = 180.0;
        let r = egui::Rect::from_center_size(bar.center(), vec2(w, 28.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
            let mut m = self.mode;
            if theme::segmented(ui, &mut m, &[(Mode::Object, "Object"), (Mode::Edit, "Edit")], Some(w)) {
                match m {
                    Mode::Object => self.exit_edit(),
                    Mode::Edit => self.enter_edit(),
                }
            }
        });
    }

    /// "MCP ON/OFF" switch: lets AI agents (Claude Code, Codex, any MCP
    /// client) model in Nodrix. See `agents.rs`.
    fn agents_switch(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui);
        let busy = self.agents_job.is_some();
        let tip = if self.agents_on {
            "MCP is on: AI agents such as Claude Code and Codex can build and edit models in Nodrix. Turning it off disconnects them, and the Nodrix MCP server refuses every request."
        } else {
            "MCP is off: no AI agent can use Nodrix. Turn on to connect Claude Code and Codex (if installed) through MCP. Nothing listens on the network: the agent starts Nodrix's MCP server itself."
        };
        let mut on = self.agents_on;
        let changed = ui
            .add_enabled_ui(!busy, |ui| {
                let r = theme::switch(ui, &mut on).on_hover_text(tip);
                r.changed()
            })
            .inner;
        if busy {
            ui.add(egui::Spinner::new().size(14.0));
        }
        let label = ui.add(egui::Label::new(RichText::new(if self.agents_on { "MCP ON" } else { "MCP OFF" }).font(theme::semibold(12.5)).color(if self.agents_on { p.accent } else { p.secondary })).sense(egui::Sense::click()));
        let label_clicked = label.on_hover_text(tip).clicked();
        if !busy && (changed || label_clicked) {
            let target = if changed { on } else { !self.agents_on };
            self.agents_on = target;
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let _ = tx.send(crate::agents::set(target));
                ctx.request_repaint();
            });
            self.agents_job = Some(rx);
            self.info(if target { "Turning MCP on…" } else { "Turning MCP off…" });
        }
    }

    fn poll_agents_switch(&mut self) {
        let Some(rx) = &self.agents_job else {
            // Follow changes made elsewhere (`nodrix-cli agents on`, another window).
            self.agents_on = crate::agents::enabled();
            return;
        };
        match rx.try_recv() {
            Ok(outcome) => {
                self.agents_job = None;
                self.agents_on = outcome.on;
                if outcome.is_error() {
                    self.error(outcome.summary());
                } else {
                    self.info(outcome.summary());
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.agents_job = None;
                self.agents_on = crate::agents::enabled();
            }
        }
    }

    fn menus(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("File", |ui| {
            if ui.button("New  (Ctrl+N)").clicked() {
                self.new_scene();
                ui.close();
            }
            if ui.button("Open…  (Ctrl+O)").clicked() {
                self.open_dialog();
                ui.close();
            }
            if ui.button("Save  (Ctrl+S)").clicked() {
                self.save(false);
                ui.close();
            }
            if ui.button("Save As…").clicked() {
                self.save(true);
                ui.close();
            }
            ui.separator();
            if ui.button("Add Reference Image…").clicked() {
                self.add_reference_dialog();
                ui.close();
            }
            if ui.button("Import OBJ…").clicked() {
                self.import_obj();
                ui.close();
            }
            if ui.button("Export OBJ (all)…").clicked() {
                self.export_obj(false);
                ui.close();
            }
            if ui.button("Export OBJ (selected)…").clicked() {
                self.export_obj(true);
                ui.close();
            }
            if ui.button("Export GLB (all)…").clicked() {
                self.export_glb(false);
                ui.close();
            }
            if ui.button("Export GLB (selected)…").clicked() {
                self.export_glb(true);
                ui.close();
            }
            ui.separator();
            if ui.add_enabled(self.recovery.is_some(), egui::Button::new("Recover Autosave")).clicked() {
                self.recover();
                ui.close();
            }
            if ui.button("Quit").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
        ui.menu_button("Edit", |ui| {
            if ui.add_enabled(self.history.can_undo(), egui::Button::new("Undo  (Ctrl+Z)")).clicked() {
                self.undo();
                ui.close();
            }
            if ui.add_enabled(self.history.can_redo(), egui::Button::new("Redo  (Ctrl+Shift+Z)")).clicked() {
                self.redo();
                ui.close();
            }
            ui.separator();
            if ui.button("Select All / None  (A)").clicked() {
                self.select_all_toggle();
                ui.close();
            }
            if ui.button("Duplicate  (Shift+D)").clicked() {
                self.duplicate_selected(false);
                ui.close();
            }
            if ui.button("Duplicate Linked  (Alt+D)").clicked() {
                self.duplicate_selected(true);
                ui.close();
            }
            if ui.button("Delete  (X)").clicked() {
                self.op_delete();
                ui.close();
            }
        });
        ui.menu_button("Mesh", |ui| {
            ui.add_enabled_ui(self.mode == Mode::Edit, |ui| {
                if ui.button("Extrude Faces  (E)").clicked() {
                    self.start_param(ParamKind::Extrude, self.viewport_rect.center());
                    ui.close();
                }
                if ui.button("Inset Faces  (I)").clicked() {
                    self.start_param(ParamKind::Inset, self.viewport_rect.center());
                    ui.close();
                }
                if ui.button("Loop Cut  (Ctrl+R)").clicked() {
                    self.start_param(ParamKind::LoopCut, self.viewport_rect.center());
                    ui.close();
                }
                if ui.button("Bevel Edges  (Ctrl+B)").clicked() {
                    self.start_param(ParamKind::Bevel, self.viewport_rect.center());
                    ui.close();
                }
                if ui.button("Symmetrize").clicked() {
                    self.op_symmetrize();
                    ui.close();
                }
                if ui.button("Merge at Center  (M)").clicked() {
                    self.op_merge_center();
                    ui.close();
                }
                if ui.button("Merge by Distance").clicked() {
                    self.op_merge_distance();
                    ui.close();
                }
            });
            if ui.button("Subdivide (Catmull-Clark)").clicked() {
                self.op_subdivide();
                ui.close();
            }
            if ui.button("Validate Topology").clicked() {
                self.op_validate();
                ui.close();
            }
        });
        ui.menu_button("View", |ui| {
            for s in ShadingMode::ALL {
                ui.radio_value(&mut self.shading, s, s.name());
            }
            ui.separator();
            ui.checkbox(&mut self.xray, "X-Ray  (Alt+Z)");
            ui.checkbox(&mut self.show_grid, "Grid");
            ui.checkbox(&mut self.camera.ortho, "Orthographic  (5)");
            ui.checkbox(&mut self.show_memory, "Memory card");
            ui.checkbox(&mut self.watch_reload, "Reload when the file changes")
                .on_hover_text("When another program (a script, the command line, an AI agent) saves the open project, show the new version.");
            ui.separator();
            ui.label(RichText::new("Appearance").small().weak());
            for (a, name) in [(theme::Appearance::Light, "Light"), (theme::Appearance::Dark, "Dark")] {
                if ui.radio(self.appearance == a, name).clicked() {
                    self.appearance = a;
                    theme::set_appearance(ui.ctx(), a);
                    ui.close();
                }
            }
            ui.separator();
            if ui.button("Frame Selected  (F)").clicked() {
                self.frame_selected();
                ui.close();
            }
            if ui.button("Frame All  (Home)").clicked() {
                self.frame_all();
                ui.close();
            }
            ui.separator();
            ui.label(RichText::new("Memory profile").small().weak());
            for p in MemoryProfile::ALL {
                if ui.radio(self.profile == p, p.name()).clicked() {
                    self.set_profile(p);
                    ui.close();
                }
            }
        });
        ui.menu_button("Help", |ui| {
            if ui.button("Keyboard & Mouse  (F1)").clicked() {
                self.show_help = true;
                ui.close();
            }
        });
    }

    fn add_menu(&mut self, ui: &mut egui::Ui) {
        for (name, make) in PRIMITIVES {
            if ui.button(name).clicked() {
                self.add_primitive(name, make());
                ui.close();
            }
        }
        ui.separator();
        ui.label(RichText::new("Benchmark meshes").small().weak());
        for (name, n) in [("Grid 250K verts", 499u32), ("Grid 1M verts", 999)] {
            if ui.button(name).clicked() {
                self.add_primitive(name, primitives::grid(n, n, 20.0));
                ui.close();
            }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui);
        let c = self.viewport_rect.center();
        let edit = self.mode == Mode::Edit;
        if edit {
            theme::section(ui, "Select", |ui| {
                let mut m = self.select_mode;
                let items = [(SelectMode::Vertex, "Vertex"), (SelectMode::Edge, "Edge"), (SelectMode::Face, "Face")];
                if theme::segmented(ui, &mut m, &items, Some(ui.available_width())) {
                    self.set_select_mode(m);
                }
                ui.label(RichText::new("Double-click an edge to pick its loop").size(12.0).color(p.secondary));
            });
        }
        theme::section(ui, "Transform", |ui| {
            if theme::action_row(ui, "Move", "G").clicked() {
                self.start_transform(TransformKind::Move, c);
            }
            if theme::action_row(ui, "Rotate", "R").clicked() {
                self.start_transform(TransformKind::Rotate, c);
            }
            if theme::action_row(ui, "Scale", "S").clicked() {
                self.start_transform(TransformKind::Scale, c);
            }
            if edit {
                theme::hairline(ui);
                theme::switch_row(ui, "Soft falloff", &mut self.proportional.enabled);
                if self.proportional.enabled {
                    theme::row(ui, "Radius", |ui| {
                        ui.add(egui::DragValue::new(&mut self.proportional.radius).speed(0.01).range(0.0001..=100000.0).max_decimals(3))
                            .on_hover_text("Mouse wheel or PgUp / PgDn while moving also changes it");
                    });
                }
            }
        });
        if edit {
            theme::section(ui, "Model", |ui| {
                if theme::action_row(ui, "Extrude", "E").clicked() {
                    self.start_param(ParamKind::Extrude, c);
                }
                if theme::action_row(ui, "Inset", "I").clicked() {
                    self.start_param(ParamKind::Inset, c);
                }
                if theme::action_row(ui, "Loop Cut", "Ctrl+R")
                    .on_hover_text("Cuts across the ring of the selected edge; Ctrl+R in the viewport uses the hovered edge")
                    .clicked()
                {
                    self.start_param(ParamKind::LoopCut, c);
                }
                theme::row(ui, "Cuts", |ui| {
                    ui.add(egui::DragValue::new(&mut self.loop_cuts).range(1..=32));
                });
                if theme::action_row(ui, "Bevel", "Ctrl+B").clicked() {
                    self.start_param(ParamKind::Bevel, c);
                }
                if theme::action_row(ui, "Merge", "M").clicked() {
                    self.op_merge_center();
                }
                if theme::action_row(ui, "Subdivide", "").on_hover_text("Bakes one level into the mesh. For live smoothing use Subdivision under Modifiers").clicked() {
                    self.op_subdivide();
                }
                theme::hairline(ui);
                if theme::action_row(ui, "Symmetrize", "").on_hover_text("Replace one side with a mirror of the other").clicked() {
                    self.op_symmetrize();
                }
                let label = |a: usize, keep: bool| format!("{} {}", ["X", "Y", "Z"][a], if keep { "+ to −" } else { "− to +" });
                theme::row(ui, "Side", |ui| {
                    egui::ComboBox::from_id_salt("sym").selected_text(label(self.sym_axis, self.sym_keep_positive)).width(100.0).show_ui(ui, |ui| {
                        for a in 0..3 {
                            for keep in [true, false] {
                                if ui.selectable_label(self.sym_axis == a && self.sym_keep_positive == keep, label(a, keep)).clicked() {
                                    self.sym_axis = a;
                                    self.sym_keep_positive = keep;
                                }
                            }
                        }
                    });
                });
                if theme::action_row(ui, "Weld", "").on_hover_text("Merge points closer than the distance below").clicked() {
                    self.op_merge_distance();
                }
                theme::row(ui, "Distance", |ui| {
                    ui.add(egui::DragValue::new(&mut self.merge_distance).speed(0.0005).range(0.0..=10.0).max_decimals(4));
                });
                theme::hairline(ui);
                if theme::destructive_row(ui, "Delete", "X").clicked() {
                    self.op_delete();
                }
            });
        } else {
            theme::section(ui, "Add", |ui| {
                for (name, make) in PRIMITIVES {
                    if theme::action_row(ui, name, "").clicked() {
                        self.add_primitive(name, make());
                    }
                }
            });
            theme::section(ui, "Model", |ui| {
                if theme::action_row(ui, "Subdivide", "").on_hover_text("Bakes one level into the mesh. For live smoothing use Subdivision under Modifiers").clicked() {
                    self.op_subdivide();
                }
                if theme::destructive_row(ui, "Delete", "X").clicked() {
                    self.op_delete();
                }
            });
        }
        theme::section(ui, "View", |ui| {
            for s in ShadingMode::ALL {
                if theme::choice_row(ui, s.name(), self.shading == s).clicked() {
                    self.shading = s;
                }
            }
            theme::hairline(ui);
            theme::switch_row(ui, "X-Ray", &mut self.xray);
            theme::switch_row(ui, "Orthographic", &mut self.camera.ortho);
            theme::switch_row(ui, "Grid", &mut self.show_grid);
        });
    }

    fn outliner(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui);
        let ids: Vec<_> = self.scene.live_objects().collect();
        if ids.is_empty() {
            ui.label(RichText::new("Empty scene. Use + Add to make a mesh.").color(p.secondary));
            return;
        }
        let mut toggle_vis = None;
        let mut clicked = None;
        egui::ScrollArea::vertical().id_salt("outliner").max_height(300.0).show(ui, |ui| {
            for o in ids {
                let obj = self.scene.object(o);
                let users = obj.mesh.map_or(0, |m| self.scene.mesh_users(m));
                let sel = self.selected.contains(&o);
                let active = self.active == Some(o);
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                let painter = ui.painter();
                if sel {
                    painter.rect_filled(rect, 8, p.accent.gamma_multiply(if p.dark { 0.32 } else { 0.13 }));
                } else if resp.hovered() {
                    painter.rect_filled(rect, 8, p.fill);
                }
                let col = if !obj.visible {
                    p.tertiary
                } else if sel {
                    p.accent
                } else {
                    p.label
                };
                let font = if active { theme::semibold(14.0) } else { egui::FontId::proportional(14.0) };
                let name_rect = painter.text(rect.left_center() + vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, &obj.name, font, col);
                if users > 1 {
                    painter.text(
                        name_rect.right_center() + vec2(8.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        format!("×{users}"),
                        egui::FontId::proportional(12.0),
                        p.secondary,
                    );
                }
                let eye = egui::Rect::from_center_size(rect.right_center() - vec2(18.0, 0.0), vec2(28.0, 28.0));
                let eye_resp = ui.interact(eye, ui.scope_id().with(("eye", o.0)), Sense::click()).on_hover_text("Show / hide");
                let icon = if obj.visible { Icon::Eye } else { Icon::EyeOff };
                let icol = if obj.visible { p.secondary } else { p.tertiary };
                theme::paint_icon(ui.painter(), eye.center(), icon, if eye_resp.hovered() { p.accent } else { icol });
                if eye_resp.clicked() {
                    toggle_vis = Some(o);
                } else if resp.clicked() {
                    clicked = Some((o, ui.input(|i| i.modifiers.shift)));
                }
                if users > 1 {
                    resp.on_hover_text(if obj.copy_on_write { "Shares geometry until edited (copy-on-write)" } else { "Linked geometry" });
                }
            }
        });
        if let Some(o) = toggle_vis {
            let v = !self.scene.object(o).visible;
            self.scene.object_mut(o).visible = v;
            self.push(SceneCommand::Visibility { object: o, visible: v });
        }
        if let Some((o, shift)) = clicked {
            if self.mode == Mode::Edit && self.edit.as_ref().is_some_and(|e| e.object != o) {
                self.exit_edit();
            }
            if shift {
                if !self.selected.contains(&o) {
                    self.selected.push(o);
                }
            } else {
                self.selected = vec![o];
            }
            self.active = Some(o);
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui);
        let Some(o) = self.active.filter(|&o| self.scene.is_live(o)) else {
            theme::section(ui, "Object", |ui| {
                ui.label(RichText::new("Nothing selected").color(p.secondary));
            });
            return;
        };

        // Name and transform.
        let before = self.scene.object(o).transform;
        let mut t = before;
        let mut name = self.scene.object(o).name.clone();
        let mut busy = false;
        let mut changed = false;
        theme::section(ui, "Object", |ui| {
            theme::row(ui, "Name", |ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(170.0));
                if r.lost_focus() && name != self.scene.object(o).name && !name.is_empty() {
                    let old = std::mem::replace(&mut self.scene.object_mut(o).name, name.clone());
                    self.push(SceneCommand::Rename { object: o, before: old, after: name.clone() });
                }
            });
            theme::hairline(ui);
            let (mut rx, mut ry, mut rz) = t.rotation.to_euler(EulerRot::XYZ);
            // Tiny float noise from the quaternion would show as "-0.0".
            let clean = |d: f32| if d.abs() < 5e-4 { 0.0 } else { d };
            let mut rot = [clean(rx.to_degrees()), clean(ry.to_degrees()), clean(rz.to_degrees())];
            egui::Grid::new("xform").num_columns(4).spacing([6.0, 6.0]).show(ui, |ui| {
                let mut row = |ui: &mut egui::Ui, label: &str, v: &mut [f32; 3], speed: f64| {
                    ui.label(label);
                    for x in v.iter_mut() {
                        let r = ui.add_sized([62.0, 26.0], egui::DragValue::new(x).speed(speed).max_decimals(3));
                        busy |= r.dragged() || r.has_focus();
                        changed |= r.changed();
                    }
                    ui.end_row();
                };
                let mut loc = t.translation.to_array();
                row(ui, "Location", &mut loc, 0.02);
                row(ui, "Rotation", &mut rot, 0.5);
                let mut sc = t.scale.to_array();
                row(ui, "Scale", &mut sc, 0.01);
                t.translation = loc.into();
                t.scale = sc.into();
            });
            if changed {
                (rx, ry, rz) = (rot[0].to_radians(), rot[1].to_radians(), rot[2].to_radians());
                t.rotation = Quat::from_euler(EulerRot::XYZ, rx, ry, rz);
            }
        });
        if changed {
            if self.inspector_start.is_none() {
                self.inspector_start = Some((o, before));
            }
            self.scene.object_mut(o).transform = t;
        }
        if !busy {
            if let Some((so, start)) = self.inspector_start.take() {
                let after = self.scene.object(so).transform;
                if after != start {
                    self.push(SceneCommand::Transforms { label: "Edit transform".into(), items: vec![(so, start, after)] });
                }
            }
        }

        // Modifiers and shading.
        theme::section(ui, "Modifiers", |ui| {
            self.mirror_inspector(ui, o);
            theme::hairline(ui);
            self.subdivision_inspector(ui, o);
            theme::hairline(ui);
            let mut smooth = self.scene.object(o).smooth;
            if theme::switch_row(ui, "Smooth shading", &mut smooth) {
                self.scene.object_mut(o).smooth = smooth;
                self.push(SceneCommand::Smooth { object: o, smooth });
            }
        });

        // Material.
        theme::section(ui, "Material", |ui| {
            let mi = self.scene.object(o).material;
            theme::row(ui, "Material", |ui| {
                if ui.add(theme::tinted(ui, "+")).on_hover_text("New material").clicked() {
                    let n = self.scene.materials.len();
                    self.scene.materials.push(nodrix_scene::Material { name: format!("Material.{n:03}"), ..Default::default() });
                    self.scene.object_mut(o).material = n as u32;
                    self.push(SceneCommand::ObjectMaterial { object: o, before: mi, after: n as u32 });
                    return;
                }
                let mut sel = mi;
                egui::ComboBox::from_id_salt("mat").width(150.0).selected_text(&self.scene.materials[mi as usize].name).show_ui(ui, |ui| {
                    for (i, m) in self.scene.materials.iter().enumerate() {
                        ui.selectable_value(&mut sel, i as u32, &m.name);
                    }
                });
                if sel != mi {
                    self.scene.object_mut(o).material = sel;
                    self.push(SceneCommand::ObjectMaterial { object: o, before: mi, after: sel });
                }
            });
            let mi = self.scene.object(o).material;
            let mbefore = self.scene.materials[mi as usize].clone();
            let mut m = mbefore.clone();
            let mut mbusy = false;
            let mut mchanged = false;
            theme::row(ui, "Color", |ui| {
                let r = ui.color_edit_button_rgba_unmultiplied(&mut m.base_color);
                mchanged |= r.changed();
                mbusy |= r.dragged() || r.has_focus();
            });
            theme::row(ui, "Metallic", |ui| {
                let r = ui.add(egui::Slider::new(&mut m.metallic, 0.0..=1.0));
                mchanged |= r.changed();
                mbusy |= r.dragged();
            });
            theme::row(ui, "Roughness", |ui| {
                let r = ui.add(egui::Slider::new(&mut m.roughness, 0.0..=1.0));
                mchanged |= r.changed();
                mbusy |= r.dragged();
            });
            if mchanged {
                if self.material_start.is_none() {
                    self.material_start = Some((mi, mbefore));
                }
                self.scene.materials[mi as usize] = m;
            }
            if !mbusy && ui.ctx().dragged_id().is_none() {
                if let Some((i, start)) = self.material_start.take() {
                    let after = self.scene.materials[i as usize].clone();
                    if after != start {
                        self.push(SceneCommand::Material { index: i, before: start, after });
                    }
                }
            }
            if self.shading != ShadingMode::Material {
                ui.label(RichText::new("Pick Material Preview under View to see metal and gloss").size(12.0).color(p.secondary));
            }
        });

        // Geometry info.
        if let Some(mesh) = self.scene.object_mesh(o) {
            let counts = [
                ("Vertices", mesh.live_vertex_count()),
                ("Edges", mesh.edge_count()),
                ("Faces", mesh.face_count()),
                ("Triangles", mesh.triangle_count()),
            ];
            let selected = self.edit.as_ref().filter(|e| e.object == o).map(|e| (e.sel.verts.count(), e.sel.edges.count(), e.sel.faces.count()));
            theme::section(ui, "Geometry", |ui| {
                for (k, v) in counts {
                    theme::row(ui, k, |ui| ui.label(RichText::new(v.to_string()).color(p.secondary)));
                }
                if let Some((v, e, f)) = selected {
                    theme::row(ui, "Selected", |ui| ui.label(RichText::new(format!("{v} v · {e} e · {f} f")).color(p.accent)));
                }
            });
        }
    }

    fn memory_panel(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui);
        let heap = nodrix_memory::heap_stats();
        let proc_mem = nodrix_memory::process_memory();
        let sm = self.scene.memory();
        let gpu = self.renderer.as_ref().map(|r| r.stats()).unwrap_or_default();
        let sel = self.edit.as_ref().map_or(0, |e| e.sel.heap_bytes());
        let mut row = |k: &str, v: String| {
            theme::row(ui, k, |ui| ui.label(RichText::new(v).color(p.secondary)));
        };
        if let Some(pm) = proc_mem {
            row("Process", fmt_bytes(pm.resident_bytes));
        }
        if heap.tracking {
            row("Heap (live)", fmt_bytes(heap.current_bytes));
            row("Heap (peak)", fmt_bytes(heap.peak_bytes));
            row("Allocations", heap.allocation_count.to_string());
        }
        row("Geometry", format!("{} in {} mesh(es)", fmt_bytes(sm.mesh_bytes), sm.meshes));
        if sm.shared_mesh_saved_bytes > 0 {
            row("Saved by sharing", fmt_bytes(sm.shared_mesh_saved_bytes));
        }
        row(
            "Undo history",
            format!("{} / {} · {} steps", fmt_bytes(self.history.bytes()), fmt_bytes(self.history.budget_bytes()), self.history.undo_steps()),
        );
        if self.history.evicted_steps() > 0 {
            row("Undo evicted", format!("{} steps", self.history.evicted_steps()));
        }
        row("Selection", fmt_bytes(sel));
        row("GPU meshes", fmt_bytes(gpu.mesh_bytes as usize));
        row("GPU targets", fmt_bytes(gpu.target_bytes as usize));
        if !self.scene.references.is_empty() {
            row("Reference images", format!("{} files · {} GPU", fmt_bytes(sm.reference_bytes), fmt_bytes(gpu.texture_bytes as usize)));
        }
        let ss = self.subsurf.heap_bytes();
        if ss > 0 {
            row("Subdivision (live)", fmt_bytes(ss));
        }
        row("GPU upload / frame", fmt_bytes(gpu.uploads_this_frame as usize));
        row("Profile", self.profile.name().into());
        if let Some(mesh) = self.active.filter(|&o| self.scene.is_live(o)).and_then(|o| self.scene.object_mesh(o)) {
            let m = mesh.memory();
            ui.collapsing("Active mesh breakdown", |ui| {
                for (k, v) in [
                    ("Positions", m.positions),
                    ("Half-edges", m.halfedges),
                    ("Face anchors", m.faces),
                    ("Vertex anchors", m.vertex_anchors),
                    ("Vertex flags", m.vertex_flags),
                    ("Attributes", m.attributes),
                    ("Total", m.total()),
                ] {
                    theme::row(ui, k, |ui| ui.label(RichText::new(fmt_bytes(v)).color(p.secondary)));
                }
            });
        }
        ui.collapsing("Recent operations", |ui| {
            egui::Grid::new("ops").num_columns(3).spacing([12.0, 4.0]).show(ui, |ui| {
                ui.label(RichText::new("Operation").color(p.secondary));
                ui.label(RichText::new("Time").color(p.secondary));
                ui.label(RichText::new("Peak temp").color(p.secondary));
                ui.end_row();
                for r in self.telemetry.records().rev().take(12) {
                    ui.label(&r.name);
                    ui.label(format!("{:.2} ms", r.duration.as_secs_f64() * 1000.0));
                    ui.label(fmt_bytes(r.peak_extra));
                    ui.end_row();
                }
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui);
        ui.horizontal_centered(|ui| {
            let color = if self.status_error { p.red } else { p.secondary };
            ui.label(RichText::new(&self.status).size(12.5).color(color));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let avg = self.frame_ms.iter().sum::<f32>() / self.frame_ms.len().max(1) as f32;
                ui.label(RichText::new(format!("{:.1} ms", avg)).size(12.5).color(p.tertiary));
                let (mut v, mut f) = (0, 0);
                for o in self.scene.live_objects() {
                    if let Some(m) = self.scene.object_mesh(o) {
                        v += m.live_vertex_count();
                        f += m.face_count();
                    }
                }
                // Live export size: what Export > GLB would write right now.
                if let Some(m) = &self.meter.result {
                    let color = if self.meter.stale() {
                        p.tertiary
                    } else if self.budget.active() {
                        crate::budget::usage_color(&p, self.budget.usage(m))
                    } else {
                        p.secondary
                    };
                    let mut text = format!("GLB {} · {} triangles", fmt_bytes(m.bytes), crate::budget::fmt_count(m.triangles));
                    if self.budget.active() {
                        text.push_str(&format!(" · {:.0} % of budget", self.budget.usage(m) * 100.0));
                    }
                    ui.add(egui::Label::new(RichText::new(text).size(12.5).color(color)).sense(egui::Sense::hover()))
                        .on_hover_text(format!(
                            "Exact size of Export > Everything as GLB right now, modifiers applied: \
                             {} vertices, {} triangles.\nCage you edit: {v} vertices, {f} faces.",
                            m.vertices, m.triangles
                        ));
                } else {
                    ui.label(RichText::new(format!("{v} vertices · {f} faces")).size(12.5).color(p.secondary));
                }
            });
        });
    }
}
