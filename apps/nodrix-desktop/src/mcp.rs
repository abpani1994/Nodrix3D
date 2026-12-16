//! MCP server: `nodrix-cli mcp`.
//!
//! Lets AI agents (Claude Code, Codex, Cursor and others that speak the
//! Model Context Protocol) build and edit Nodrix models. JSON-RPC 2.0
//! messages, one per line, on stdin/stdout; logs go to stderr.
//!
//! The session works on one `.nodrix` file. Every change is saved to it at
//! once (atomically), so a Nodrix window showing the same file reloads and
//! the person watches the model being built. If the file is changed by
//! someone else (for example saved from the app), the server reloads it
//! before the next tool call, so the file is always the source of truth.

use crate::budget::{measure_scene, Budget, Preset};
use crate::describe::{axes_names, preset_name, r4, scene_json, to_linear, v3};
use crate::headless::{encode_png, parse_shading, parse_view, render_scene, RenderOptions, VIEWS};
use nodrix_core::math::{EulerRot, Mat3, Mat4, Quat, Vec3};
use nodrix_geometry::{primitives, Mesh};
use nodrix_io::nodrix_format;
use nodrix_operations::EditResult;
use nodrix_renderer::Renderer;
use nodrix_scene::{
    BudgetPreset, ExportBudget, Material, ObjectId, RefPlane, ReferenceImage, Scene, SceneCommand, MAX_SUBDIVISION,
};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const UNDO_STEPS: usize = 30;
const OFF_MESSAGE: &str = "MCP is turned off in Nodrix. Ask the person to switch it to \"MCP ON\" in the Nodrix header (or run: nodrix-cli agents on), then try again.";

const INSTRUCTIONS: &str = "\
Nodrix is a lightweight polygon modeller. Units are meters, Z is up, the front view looks \
along +Y (from -Y), X is to the right. Start with open_project (it creates the file if \
needed). Build with add_object (cube, sphere, cylinder, torus, plane, grid), place with \
update_object, refine shapes with edit_mesh (extrude, inset, bevel, move, scale faces). \
Prefer low-poly cages with a subdivision level of 1-2 and smooth=true for organic shapes. \
Mirror reflects across the object's own origin (its location): for a symmetric pair such as \
legs or arms, keep the location on the symmetry plane (e.g. x=0), move the cage to one side \
with edit_mesh {operation: move, all: true, offset}, then set mirror [\"X\"]. Check your work often with render (front/right/top/persp \
views) and get_scene (exact sizes). Every change is saved to the file right away; if the \
person has it open in Nodrix they see it update live. undo reverts the last change.";

/// Run the server until stdin closes. Returns the process exit code.
pub fn serve() -> i32 {
    let stdin = std::io::stdin();
    let mut session = Session { gated: true, ..Session::default() };
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(line) {
            Ok(Value::Array(batch)) => {
                let replies: Vec<Value> = batch.iter().filter_map(|m| session.handle(m)).collect();
                (!replies.is_empty()).then(|| Value::Array(replies))
            }
            Ok(msg) => session.handle(&msg),
            Err(e) => Some(rpc_error(Value::Null, -32700, &format!("parse error: {e}"))),
        };
        if let Some(reply) = reply {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
    0
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// A tool failed in a way the agent should read and fix.
struct ToolError(String);

impl<E: std::fmt::Display> From<E> for ToolError {
    fn from(e: E) -> Self {
        ToolError(e.to_string())
    }
}

type ToolResult = Result<Vec<Value>, ToolError>;

fn text(s: impl Into<String>) -> Value {
    json!({ "type": "text", "text": s.into() })
}

#[derive(Default)]
struct Session {
    path: Option<PathBuf>,
    scene: Scene,
    /// Modified time and size of the file as last loaded or saved.
    stamp: Option<crate::app::FileStamp>,
    undo: Vec<Scene>,
    renderer: Option<Renderer>,
    /// Refuse tool calls while the app's "MCP ON/OFF" switch is off. Set by
    /// `serve`; tests drive a session directly without it.
    gated: bool,
}

impl Session {
    fn handle(&mut self, msg: &Value) -> Option<Value> {
        let method = msg.get("method").and_then(Value::as_str);
        let id = msg.get("id").cloned();
        // Notifications (no id) get no reply; responses from the client are ignored.
        let id = id?;
        let Some(method) = method else { return None };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSIONS[1]);
                let version = if PROTOCOL_VERSIONS.contains(&asked) { asked } else { PROTOCOL_VERSIONS[1] };
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "nodrix", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" => json!({}),
            "tools/list" => json!({ "tools": tool_list() }),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                if self.gated && !crate::agents::enabled() {
                    return Some(json!({ "jsonrpc": "2.0", "id": id, "result": {
                        "content": [text(OFF_MESSAGE)], "isError": true } }));
                }
                match self.call(name, &args) {
                    Ok(content) => json!({ "content": content, "isError": false }),
                    Err(ToolError(e)) => json!({ "content": [text(e)], "isError": true }),
                }
            }
            "resources/list" => json!({ "resources": [] }),
            "prompts/list" => json!({ "prompts": [] }),
            _ => return Some(rpc_error(id, -32601, &format!("method not found: {method}"))),
        };
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    fn call(&mut self, name: &str, a: &Value) -> ToolResult {
        if name == "open_project" {
            return self.open_project(a);
        }
        let mut notes = Vec::new();
        if self.path.is_none() {
            return Err(ToolError("No project is open. Call open_project with a .nodrix path first.".into()));
        }
        self.sync_from_disk(&mut notes)?;
        let mut out = match name {
            "get_scene" => self.get_scene(),
            "render" => self.render(a),
            "get_mesh" => self.get_mesh(a),
            "add_object" => self.mutate(a, Self::add_object),
            "update_object" => self.mutate(a, Self::update_object),
            "duplicate_object" => self.mutate(a, Self::duplicate_object),
            "delete_object" => self.mutate(a, Self::delete_object),
            "set_material" => self.mutate(a, Self::set_material),
            "edit_mesh" => self.mutate(a, Self::edit_mesh),
            "add_reference_image" => self.mutate(a, Self::add_reference_image),
            "set_budget" => self.mutate(a, Self::set_budget),
            "export" => self.export(a),
            "undo" => self.undo(),
            _ => Err(ToolError(format!("unknown tool `{name}`"))),
        }?;
        for n in notes.into_iter().rev() {
            out.insert(0, text(n));
        }
        Ok(out)
    }

    // ---- file -----------------------------------------------------------------------

    fn path(&self) -> &Path {
        self.path.as_deref().expect("checked in call")
    }

    /// The file changed outside this session (saved from the app, another
    /// agent): work on the new version.
    fn sync_from_disk(&mut self, notes: &mut Vec<String>) -> Result<(), ToolError> {
        let path = self.path().to_path_buf();
        let now = crate::app::file_stamp(&path);
        if now.is_some() && now != self.stamp {
            self.scene = nodrix_format::load_scene(&path)?;
            self.stamp = now;
            self.undo.clear();
            notes.push("Note: the file was changed outside this session (for example saved in the Nodrix app); continuing from that version.".into());
        }
        Ok(())
    }

    fn save(&mut self) -> Result<(), ToolError> {
        let path = self.path().to_path_buf();
        nodrix_format::save_scene(&self.scene, &path)?;
        self.stamp = crate::app::file_stamp(&path);
        Ok(())
    }

    /// Run an edit: snapshot for undo, apply, save. A failed edit leaves the
    /// scene as it was.
    fn mutate(&mut self, a: &Value, f: fn(&mut Self, &Value) -> ToolResult) -> ToolResult {
        let before = self.scene.clone();
        match f(self, a) {
            Ok(out) => {
                self.undo.push(before);
                if self.undo.len() > UNDO_STEPS {
                    self.undo.remove(0);
                }
                self.save()?;
                Ok(out)
            }
            Err(e) => {
                self.scene = before;
                Err(e)
            }
        }
    }

    fn open_project(&mut self, a: &Value) -> ToolResult {
        let path = PathBuf::from(req_str(a, "path")?);
        if path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()) != Some("nodrix".into()) {
            return Err(ToolError("path must end in .nodrix".into()));
        }
        let create = a.get("create").and_then(Value::as_bool).unwrap_or(true);
        self.undo.clear();
        if path.exists() {
            self.scene = nodrix_format::load_scene(&path)?;
            self.stamp = crate::app::file_stamp(&path);
            self.path = Some(path.clone());
            let n = self.scene.live_objects().count();
            Ok(vec![text(format!("Opened {} ({n} objects). Call get_scene for details or render to look at it.", path.display()))])
        } else if create {
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)?;
            }
            self.scene = Scene::new();
            self.path = Some(path.clone());
            self.save()?;
            Ok(vec![text(format!(
                "Created an empty project at {}. Open it in Nodrix to watch changes live.",
                path.display()
            ))])
        } else {
            Err(ToolError(format!("{} does not exist", path.display())))
        }
    }

    // ---- reading --------------------------------------------------------------------

    fn get_scene(&mut self) -> ToolResult {
        let v = scene_json(&self.scene, &self.path().display().to_string());
        Ok(vec![text(serde_json::to_string_pretty(&v)?)])
    }

    fn render(&mut self, a: &Value) -> ToolResult {
        let mut o = RenderOptions { width: 800, height: 600, ..Default::default() };
        if let Some(v) = opt_str(a, "view") {
            parse_view(v).ok_or_else(|| ToolError(format!("view must be one of {}", VIEWS.join(", "))))?;
            o.view = v.to_string();
        }
        if let Some(s) = opt_str(a, "shading") {
            o.shading = parse_shading(s).ok_or_else(|| ToolError("shading must be material, solid, edges or wire".into()))?;
        }
        o.width = opt_u32(a, "width")?.unwrap_or(o.width).clamp(64, 2048);
        o.height = opt_u32(a, "height")?.unwrap_or(o.height).clamp(64, 2048);
        o.ortho = a.get("orthographic").and_then(Value::as_bool);
        o.grid = a.get("grid").and_then(Value::as_bool).unwrap_or(true);
        o.references = a.get("references").and_then(Value::as_bool).unwrap_or(true);
        o.dark = a.get("dark").and_then(Value::as_bool).unwrap_or(false);
        if let Some(names) = a.get("focus").and_then(Value::as_array) {
            for n in names {
                let n = n.as_str().ok_or_else(|| ToolError("focus is a list of object names".into()))?;
                o.focus.push(self.find(n)?);
            }
        }
        if self.renderer.is_none() {
            self.renderer = Some(Renderer::headless()?);
        }
        let (w, h, rgba) = render_scene(self.renderer.as_mut().unwrap(), &self.scene, &o)?;
        let png = encode_png(w, h, &rgba)?;
        let mut out = vec![json!({ "type": "image", "data": base64(&png), "mimeType": "image/png" })];
        if let Some(p) = opt_str(a, "save_to") {
            std::fs::write(p, &png)?;
            out.push(text(format!("Saved to {p}")));
        }
        out.push(text(format!("{} view, {w}x{h}{}", o.view, if o.ortho.unwrap_or(o.view != "persp") { ", orthographic" } else { "" })));
        Ok(out)
    }

    fn get_mesh(&mut self, a: &Value) -> ToolResult {
        let o = self.find(req_str(a, "name")?)?;
        let world = opt_str(a, "space").unwrap_or("world") == "world";
        let max_faces = opt_u32(a, "max_faces")?.unwrap_or(300) as usize;
        let m = if world { self.scene.world_matrix(o) } else { Mat4::IDENTITY };
        let nm = normal_matrix(m);
        let mesh = self.scene.object_mesh(o).ok_or_else(|| ToolError("object has no mesh".into()))?;
        let nf = mesh.face_count();
        let faces: Vec<Value> = (0..nf as u32)
            .take(max_faces)
            .map(|f| {
                json!({
                    "index": f,
                    "vertices": mesh.topology.face_vertices(f).collect::<Vec<u32>>(),
                    "center": v3(m.transform_point3(mesh.face_centroid(f))),
                    "normal": v3((nm * mesh.face_normal(f)).normalize_or_zero()),
                })
            })
            .collect();
        let used: std::collections::BTreeSet<u32> =
            (0..nf.min(max_faces) as u32).flat_map(|f| mesh.topology.face_vertices(f).collect::<Vec<_>>()).collect();
        let vertices: Vec<Value> = used.iter().map(|&v| json!([v, v3(m.transform_point3(mesh.position(v)))])).collect();
        let v = json!({
            "object": self.scene.object(o).name,
            "space": if world { "world" } else { "local" },
            "note": "This is the editable cage (before mirror and subdivision). vertices: [index, [x,y,z]].",
            "face_count": nf,
            "faces_shown": faces.len(),
            "vertices": vertices,
            "faces": faces,
        });
        Ok(vec![text(serde_json::to_string(&v)?)])
    }

    fn export(&mut self, a: &Value) -> ToolResult {
        let out = PathBuf::from(req_str(a, "path")?);
        let ext = out.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let scene = &self.scene;
        let baked: Vec<(ObjectId, Mesh)> =
            scene.live_objects().filter_map(|o| Some((o, crate::describe::baked(scene, o)?))).collect();
        match ext.as_str() {
            "glb" => {
                let items: Vec<nodrix_io::glb::GlbItem> = baked
                    .iter()
                    .map(|(o, mesh)| {
                        let obj = scene.object(*o);
                        nodrix_io::glb::GlbItem {
                            name: &obj.name,
                            mesh,
                            matrix: scene.world_matrix(*o),
                            material: Some(obj.material as usize),
                            smooth: obj.smooth,
                        }
                    })
                    .collect();
                let (bytes, stats) = nodrix_io::glb::export_glb(&items, &scene.materials);
                std::fs::write(&out, &bytes)?;
                Ok(vec![text(format!("Exported {} triangles to {} ({} bytes)", stats.triangles, out.display(), bytes.len()))])
            }
            "obj" => {
                let mtl = out.with_extension("mtl");
                let lib = mtl.file_name().map(|n| n.to_string_lossy().into_owned());
                let items: Vec<nodrix_io::obj::ExportItem> = baked
                    .iter()
                    .map(|(o, mesh)| {
                        let obj = scene.object(*o);
                        nodrix_io::obj::ExportItem {
                            name: obj.name.as_str(),
                            mesh,
                            matrix: scene.world_matrix(*o),
                            material: scene.materials.get(obj.material as usize).map(|m| m.name.as_str()),
                            smooth: obj.smooth,
                        }
                    })
                    .collect();
                std::fs::write(&out, nodrix_io::obj::export_obj_items(&items, lib.as_deref()))?;
                std::fs::write(&mtl, nodrix_io::obj::export_mtl(&scene.materials))?;
                Ok(vec![text(format!("Exported to {} and {}", out.display(), mtl.display()))])
            }
            _ => Err(ToolError("path must end in .glb or .obj".into())),
        }
    }

    fn undo(&mut self) -> ToolResult {
        let Some(prev) = self.undo.pop() else { return Err(ToolError("Nothing to undo in this session".into())) };
        self.scene = prev;
        self.save()?;
        Ok(vec![text(format!("Undone. {} more step(s) can be undone.", self.undo.len()))])
    }

    // ---- objects --------------------------------------------------------------------

    fn find(&self, name: &str) -> Result<ObjectId, ToolError> {
        self.scene.live_objects().find(|&o| self.scene.object(o).name == name).ok_or_else(|| {
            let names: Vec<String> = self.scene.live_objects().map(|o| self.scene.object(o).name.clone()).collect();
            ToolError(format!("No object named `{name}`. Objects: {}", if names.is_empty() { "(none)".into() } else { names.join(", ") }))
        })
    }

    fn material_index(&self, name: &str) -> Result<u32, ToolError> {
        self.scene.materials.iter().position(|m| m.name == name).map(|i| i as u32).ok_or_else(|| {
            let names: Vec<&str> = self.scene.materials.iter().map(|m| m.name.as_str()).collect();
            ToolError(format!("No material named `{name}` (create it with set_material). Materials: {}", names.join(", ")))
        })
    }

    fn add_object(&mut self, a: &Value) -> ToolResult {
        let shape = req_str(a, "shape")?;
        let f = |k: &str, d: f32| -> Result<f32, ToolError> {
            let x = opt_f32(a, k)?.unwrap_or(d);
            if x > 0.0 { Ok(x) } else { Err(ToolError(format!("{k} must be positive"))) }
        };
        let seg = |k: &str, d: u32| -> Result<u32, ToolError> { Ok(opt_u32(a, k)?.unwrap_or(d).clamp(3, 256)) };
        let mesh = match shape {
            "cube" => primitives::cube(f("size", 1.0)?),
            "sphere" => primitives::uv_sphere(seg("segments", 24)?, seg("rings", 12)?, f("radius", 0.5)?),
            "cylinder" => primitives::cylinder(seg("segments", 24)?, f("radius", 0.5)?, f("depth", 1.0)?),
            "torus" => primitives::torus(seg("segments", 32)?, seg("minor_segments", 12)?, f("radius", 0.5)?, f("minor_radius", 0.15)?),
            "plane" => primitives::plane(f("size", 1.0)?),
            "grid" => primitives::grid(seg("subdivisions", 10)?, seg("subdivisions", 10)?, f("size", 1.0)?),
            s => return Err(ToolError(format!("unknown shape `{s}` (cube, sphere, cylinder, torus, plane, grid)"))),
        };
        let base = opt_str(a, "name").unwrap_or(match shape {
            "cube" => "Cube",
            "sphere" => "Sphere",
            "cylinder" => "Cylinder",
            "torus" => "Torus",
            "plane" => "Plane",
            _ => "Grid",
        });
        let name = self.scene.unique_name(base);
        let o = self.scene.add_mesh_object(name.clone(), mesh);
        if matches!(shape, "sphere" | "cylinder" | "torus") {
            self.scene.object_mut(o).smooth = true;
        }
        self.apply_object_fields(o, a)?;
        Ok(vec![text(format!("Added `{name}`. {}", self.object_summary(o)))])
    }

    fn update_object(&mut self, a: &Value) -> ToolResult {
        let o = self.find(req_str(a, "name")?)?;
        if let Some(n) = opt_str(a, "new_name") {
            if n.trim().is_empty() {
                return Err(ToolError("new_name is empty".into()));
            }
            if self.scene.live_objects().any(|x| x != o && self.scene.object(x).name == n) {
                return Err(ToolError(format!("an object named `{n}` already exists")));
            }
            self.scene.object_mut(o).name = n.to_string();
        }
        self.apply_object_fields(o, a)?;
        Ok(vec![text(format!("Updated `{}`. {}", self.scene.object(o).name, self.object_summary(o)))])
    }

    /// Fields shared by add_object and update_object.
    fn apply_object_fields(&mut self, o: ObjectId, a: &Value) -> Result<(), ToolError> {
        if let Some(p) = opt_vec3(a, "location")? {
            self.scene.object_mut(o).transform.translation = p;
        }
        if let Some(r) = opt_vec3(a, "rotation_deg")? {
            self.scene.object_mut(o).transform.rotation =
                Quat::from_euler(EulerRot::XYZ, r.x.to_radians(), r.y.to_radians(), r.z.to_radians());
        }
        if let Some(s) = a.get("scale") {
            let s = if let Some(k) = s.as_f64() { Vec3::splat(k as f32) } else { vec3_of(s, "scale")? };
            if s.x == 0.0 || s.y == 0.0 || s.z == 0.0 {
                return Err(ToolError("scale must not be 0".into()));
            }
            self.scene.object_mut(o).transform.scale = s;
        }
        if let Some(l) = opt_u32(a, "subdivision")? {
            self.scene.object_mut(o).subdivision = (l as u8).min(MAX_SUBDIVISION);
        }
        if let Some(m) = a.get("mirror") {
            let list = m.as_array().ok_or_else(|| ToolError("mirror is a list of axes, e.g. [\"X\"] or []".into()))?;
            let mut axes = [false; 3];
            for x in list {
                match x.as_str().map(|s| s.to_ascii_uppercase()) {
                    Some(s) if s == "X" => axes[0] = true,
                    Some(s) if s == "Y" => axes[1] = true,
                    Some(s) if s == "Z" => axes[2] = true,
                    _ => return Err(ToolError("mirror axes are \"X\", \"Y\" or \"Z\"".into())),
                }
            }
            self.scene.object_mut(o).mirror.axes = axes;
        }
        if let Some(s) = a.get("smooth").and_then(Value::as_bool) {
            self.scene.object_mut(o).smooth = s;
        }
        if let Some(v) = a.get("visible").and_then(Value::as_bool) {
            self.scene.object_mut(o).visible = v;
        }
        if let Some(m) = opt_str(a, "material") {
            let i = self.material_index(m)?;
            self.scene.object_mut(o).material = i;
        }
        if let Some(p) = a.get("parent") {
            if p.is_null() || p.as_str() == Some("") {
                self.scene.object_mut(o).parent = None;
            } else {
                let parent = self.find(p.as_str().ok_or_else(|| ToolError("parent is an object name".into()))?)?;
                if parent == o || self.scene.would_cycle(o, parent) {
                    return Err(ToolError("that parent would create a loop".into()));
                }
                self.scene.object_mut(o).parent = Some(parent);
            }
        }
        Ok(())
    }

    fn object_summary(&self, o: ObjectId) -> String {
        let obj = self.scene.object(o);
        let size = crate::describe::baked(&self.scene, o)
            .and_then(|b| crate::describe::world_bounds(&b, self.scene.world_matrix(o)))
            .map(|(lo, hi)| {
                let d = hi - lo;
                let c = (lo + hi) * 0.5;
                format!("Size {:.3} x {:.3} x {:.3} m, center ({:.3}, {:.3}, {:.3})", d.x, d.y, d.z, c.x, c.y, c.z)
            })
            .unwrap_or_default();
        let mirror = axes_names(obj.mirror.axes);
        let mut s = format!(
            "{size}; subdivision {}, mirror {}, material {}",
            obj.subdivision,
            if mirror.is_empty() { "off".into() } else { mirror.join("") },
            self.scene.materials.get(obj.material as usize).map_or("-", |m| m.name.as_str())
        );
        // A cage that straddles its own mirror plane just mirrors onto itself.
        if let Some((lo, hi)) = self.scene.object_mesh(o).and_then(|m| m.bounds()) {
            let ext = (hi - lo).max_element().max(1e-6);
            let crossed: Vec<&str> = ["X", "Y", "Z"]
                .into_iter()
                .enumerate()
                .filter(|&(i, _)| obj.mirror.axes[i] && lo[i] < -0.01 * ext && hi[i] > 0.01 * ext)
                .map(|(_, a)| a)
                .collect();
            if !crossed.is_empty() {
                s.push_str(&format!(
                    ". Warning: the cage crosses the {} mirror plane(s) through the object's origin, so the mirror \
                     adds nothing visible; to make a pair, put the location on the symmetry plane and move the cage \
                     to one side (edit_mesh move, all: true)",
                    crossed.join(", ")
                ));
            }
        }
        s
    }

    fn duplicate_object(&mut self, a: &Value) -> ToolResult {
        let o = self.find(req_str(a, "name")?)?;
        let linked = a.get("linked").and_then(Value::as_bool).unwrap_or(false);
        let copy = self.scene.duplicate(o, linked);
        let base = opt_str(a, "new_name").map(str::to_string).unwrap_or_else(|| self.scene.object(o).name.clone());
        let name = self.scene.unique_name(&base);
        self.scene.object_mut(copy).name = name.clone();
        self.apply_object_fields(copy, a)?;
        Ok(vec![text(format!(
            "Added `{name}` ({}). {}",
            if linked { "linked: shares the mesh, edits affect both" } else { "independent copy" },
            self.object_summary(copy)
        ))])
    }

    fn delete_object(&mut self, a: &Value) -> ToolResult {
        let o = self.find(req_str(a, "name")?)?;
        let name = self.scene.object(o).name.clone();
        let _ = SceneCommand::delete_objects(&mut self.scene, vec![o]);
        Ok(vec![text(format!("Deleted `{name}`"))])
    }

    fn set_material(&mut self, a: &Value) -> ToolResult {
        let name = req_str(a, "name")?.to_string();
        let i = match self.scene.materials.iter().position(|m| m.name == name) {
            Some(i) => i,
            None => {
                self.scene.materials.push(Material { name: name.clone(), ..Default::default() });
                self.scene.materials.len() - 1
            }
        };
        let m = &mut self.scene.materials[i];
        if let Some(c) = a.get("color") {
            let rgb = parse_color(c)?;
            m.base_color = [to_linear(rgb[0]), to_linear(rgb[1]), to_linear(rgb[2]), m.base_color[3]];
        }
        if let Some(x) = opt_f32(a, "alpha")? {
            m.base_color[3] = x.clamp(0.0, 1.0);
        }
        if let Some(x) = opt_f32(a, "metallic")? {
            m.metallic = x.clamp(0.0, 1.0);
        }
        if let Some(x) = opt_f32(a, "roughness")? {
            m.roughness = x.clamp(0.0, 1.0);
        }
        let mut assigned = Vec::new();
        if let Some(list) = a.get("assign_to").and_then(Value::as_array) {
            for n in list {
                let o = self.find(n.as_str().ok_or_else(|| ToolError("assign_to is a list of object names".into()))?)?;
                self.scene.object_mut(o).material = i as u32;
                assigned.push(self.scene.object(o).name.clone());
            }
        }
        let m = &self.scene.materials[i];
        Ok(vec![text(format!(
            "Material `{}`: color {}, metallic {}, roughness {}{}",
            m.name,
            crate::describe::hex_color(m.base_color),
            r4(m.metallic),
            r4(m.roughness),
            if assigned.is_empty() { String::new() } else { format!("; assigned to {}", assigned.join(", ")) }
        ))])
    }

    fn add_reference_image(&mut self, a: &Value) -> ToolResult {
        let path = PathBuf::from(req_str(a, "path")?);
        let bytes = std::fs::read(&path)?;
        let img = image::load_from_memory(&bytes).map_err(|e| ToolError(format!("not a PNG/JPEG image: {e}")))?;
        let plane = match opt_str(a, "plane").unwrap_or("front") {
            "front" => RefPlane::Front,
            "side" | "right" => RefPlane::Side,
            "top" => RefPlane::Top,
            p => return Err(ToolError(format!("plane `{p}`: use front, side or top"))),
        };
        let aspect = img.height() as f32 / img.width().max(1) as f32;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "reference".into());
        let mut r = ReferenceImage::new(self.scene.next_reference_id(), name.clone(), bytes.into(), plane, aspect);
        r.width = opt_f32(a, "width")?.unwrap_or(2.0).max(0.001);
        r.center = opt_vec3(a, "center")?.unwrap_or(Vec3::new(0.0, 0.0, r.width * aspect * 0.5));
        r.opacity = opt_f32(a, "opacity")?.unwrap_or(0.5).clamp(0.0, 1.0);
        self.scene.references.push(r);
        Ok(vec![text(format!(
            "Added reference {name} on the {} plane, {:.2} m wide. Render the {} view to compare.",
            plane.name(),
            r4(self.scene.references.last().unwrap().width),
            match plane {
                RefPlane::Front => "front",
                RefPlane::Side => "right",
                RefPlane::Top => "top",
            }
        ))])
    }

    fn set_budget(&mut self, a: &Value) -> ToolResult {
        let mut b = Budget::from_saved(self.scene.budget);
        if let Some(p) = opt_str(a, "preset") {
            b.set_preset(match p {
                "none" => Preset::None,
                "mobile" => Preset::Mobile,
                "web" => Preset::Web,
                "pc" => Preset::Pc,
                "custom" => Preset::Custom,
                p => return Err(ToolError(format!("preset `{p}`: use none, mobile, web, pc or custom"))),
            });
        }
        if let Some(t) = opt_u32(a, "max_triangles")? {
            b.max_triangles = t.max(1) as usize;
            b.preset = Preset::Custom;
        }
        if let Some(mb) = opt_f32(a, "max_mb")? {
            b.max_bytes = ((mb.max(0.001)) as f64 * 1024.0 * 1024.0) as usize;
            b.preset = Preset::Custom;
        }
        self.scene.budget = b.to_saved().map(|s| ExportBudget {
            preset: if b.preset == Preset::Custom { BudgetPreset::Custom } else { s.preset },
            ..s
        });
        let m = measure_scene(&self.scene);
        Ok(vec![text(if b.active() {
            format!(
                "Budget {}: {} triangles, {} bytes. Now {} triangles, {} bytes ({:.0} % used{}).",
                preset_name(b.preset),
                b.max_triangles,
                b.max_bytes,
                m.triangles,
                m.bytes,
                b.usage(&m) * 100.0,
                if b.usage(&m) > 1.0 { ", OVER: lower subdivision levels or simplify the heaviest objects" } else { "" }
            )
        } else {
            format!("No budget. Now {} triangles, {} bytes as GLB.", m.triangles, m.bytes)
        })])
    }

    // ---- mesh editing ---------------------------------------------------------------

    fn edit_mesh(&mut self, a: &Value) -> ToolResult {
        let o = self.find(req_str(a, "name")?)?;
        let op = req_str(a, "operation")?;
        // Copy-on-write duplicates get their own mesh before the first edit.
        if self.scene.object(o).copy_on_write {
            self.scene.make_mesh_unique(o);
        }
        let world = self.scene.world_matrix(o);
        let inv = world.inverse();
        let mid = self.scene.object(o).mesh.ok_or_else(|| ToolError("object has no mesh".into()))?;
        let faces_before = self.scene.mesh(mid).map_or(0, |m| m.face_count());
        let faces = if matches!(op, "set_vertices" | "bevel") { Vec::new() } else { self.select_faces(o, a)? };
        let mesh = self.scene.mesh_mut(mid).ok_or_else(|| ToolError("mesh missing".into()))?;
        let result: Option<EditResult> = match op {
            "extrude" | "inset" => {
                let amount = opt_f32(a, "amount")?.ok_or_else(|| ToolError("amount is required (meters)".into()))?;
                let r = if op == "extrude" {
                    nodrix_operations::extrude::extrude_faces(mesh, &faces)?
                } else {
                    nodrix_operations::inset::inset_faces(mesh, &faces)?
                };
                if let Some(d) = &r.driver {
                    d.apply(mesh, d.clamp(amount));
                }
                Some(r)
            }
            "delete" => Some(nodrix_operations::delete::delete_faces(mesh, &faces)?),
            "move" => {
                let offset = opt_vec3(a, "offset")?.ok_or_else(|| ToolError("offset [x,y,z] is required (world meters)".into()))?;
                let local = inv.transform_vector3(offset);
                for v in face_verts(mesh, &faces) {
                    let p = mesh.position(v) + local;
                    mesh.set_position(v, p);
                }
                None
            }
            "scale" => {
                let factor = match a.get("factor") {
                    Some(f) if f.is_number() => Vec3::splat(f.as_f64().unwrap() as f32),
                    Some(f) => vec3_of(f, "factor")?,
                    None => return Err(ToolError("factor is required (a number or [x,y,z])".into())),
                };
                let verts = face_verts(mesh, &faces);
                // Scale about the selection's centre, along world axes.
                let pts: Vec<Vec3> = verts.iter().map(|&v| world.transform_point3(mesh.position(v))).collect();
                let c = pts.iter().fold(Vec3::ZERO, |s, p| s + *p) / pts.len().max(1) as f32;
                for (&v, p) in verts.iter().zip(&pts) {
                    let q = c + (*p - c) * factor;
                    mesh.set_position(v, inv.transform_point3(q));
                }
                None
            }
            "bevel" => {
                let pairs = a.get("edges").and_then(Value::as_array).ok_or_else(|| {
                    ToolError("edges is required: a list of [vertex, vertex] pairs from get_mesh".into())
                })?;
                let mut edges = Vec::new();
                for p in pairs {
                    let ab = p.as_array().filter(|x| x.len() == 2).ok_or_else(|| ToolError("each edge is [vertex, vertex]".into()))?;
                    let (va, vb) = (ab[0].as_u64().unwrap_or(u64::MAX) as u32, ab[1].as_u64().unwrap_or(u64::MAX) as u32);
                    let h = mesh
                        .topology
                        .find_halfedge(va, vb)
                        .ok_or_else(|| ToolError(format!("vertices {va} and {vb} are not joined by an edge")))?;
                    edges.push(nodrix_geometry::MeshTopology::edge_of(h));
                }
                let amount = opt_f32(a, "amount")?.ok_or_else(|| ToolError("amount is required (bevel width, meters)".into()))?;
                let r = nodrix_operations::bevel::bevel_edges(mesh, &edges)?;
                if let Some(d) = &r.driver {
                    d.apply(mesh, d.clamp(amount));
                }
                Some(r)
            }
            "set_vertices" => {
                let list = a.get("vertices").and_then(Value::as_array).ok_or_else(|| {
                    ToolError("vertices is required: a list of [index, x, y, z] (world meters)".into())
                })?;
                let local_space = opt_str(a, "space") == Some("local");
                for item in list {
                    let x = item.as_array().filter(|x| x.len() == 4).ok_or_else(|| ToolError("each vertex is [index, x, y, z]".into()))?;
                    let v = x[0].as_u64().filter(|&v| (v as usize) < mesh.vertex_count()).ok_or_else(|| ToolError("vertex index out of range".into()))? as u32;
                    let p = Vec3::new(num(&x[1])?, num(&x[2])?, num(&x[3])?);
                    mesh.set_position(v, if local_space { p } else { inv.transform_point3(p) });
                }
                None
            }
            _ => return Err(ToolError("operation must be extrude, inset, bevel, move, scale, delete or set_vertices".into())),
        };
        mesh.validate().map_err(|e| ToolError(format!("the edit produced an invalid mesh: {e}")))?;
        let faces_after = mesh.face_count();
        let mut msg = format!(
            "{op} on `{}`: {} face(s) selected; the cage now has {faces_after} faces (was {faces_before}).",
            self.scene.object(o).name,
            faces.len()
        );
        if let Some(r) = result.filter(|r| !r.select_faces.is_empty()) {
            let shown: Vec<String> = r.select_faces.iter().take(64).map(u32::to_string).collect();
            msg.push_str(&format!(
                " Resulting faces (use as `faces` for the next step): [{}]{}",
                shown.join(", "),
                if r.select_faces.len() > 64 { " ..." } else { "" }
            ));
        }
        msg.push(' ');
        msg.push_str(&self.object_summary(o));
        Ok(vec![text(msg)])
    }

    /// Faces chosen by `faces` (indices), `all`, or `where` (world-space
    /// normal direction and/or a box around face centres).
    fn select_faces(&self, o: ObjectId, a: &Value) -> Result<Vec<u32>, ToolError> {
        let mesh = self.scene.object_mesh(o).ok_or_else(|| ToolError("object has no mesh".into()))?;
        let nf = mesh.face_count() as u32;
        let mut picked: Vec<u32> = if let Some(list) = a.get("faces").and_then(Value::as_array) {
            let mut v = Vec::new();
            for f in list {
                let f = f.as_u64().filter(|&f| f < nf as u64).ok_or_else(|| ToolError(format!("face indices go from 0 to {}", nf.saturating_sub(1))))?;
                v.push(f as u32);
            }
            v
        } else if a.get("all").and_then(Value::as_bool) == Some(true) {
            (0..nf).collect()
        } else if let Some(w) = a.get("where") {
            let world = self.scene.world_matrix(o);
            let nm = normal_matrix(world);
            let dir = match w.get("normal") {
                None => None,
                Some(Value::String(s)) => Some(match s.as_str() {
                    "+X" | "X" => Vec3::X,
                    "-X" => -Vec3::X,
                    "+Y" | "Y" => Vec3::Y,
                    "-Y" => -Vec3::Y,
                    "+Z" | "Z" => Vec3::Z,
                    "-Z" => -Vec3::Z,
                    _ => return Err(ToolError("normal is +X, -X, +Y, -Y, +Z, -Z or [x,y,z]".into())),
                }),
                Some(v) => Some(vec3_of(v, "normal")?.normalize_or_zero()),
            };
            let min_dot = w.get("min_dot").and_then(Value::as_f64).unwrap_or(0.9) as f32;
            let lo = w.get("box_min").map(|v| vec3_of(v, "box_min")).transpose()?.unwrap_or(Vec3::splat(f32::MIN));
            let hi = w.get("box_max").map(|v| vec3_of(v, "box_max")).transpose()?.unwrap_or(Vec3::splat(f32::MAX));
            (0..nf)
                .filter(|&f| {
                    let c = world.transform_point3(mesh.face_centroid(f));
                    let inside = c.cmpge(lo).all() && c.cmple(hi).all();
                    let facing = dir.is_none_or(|d| (nm * mesh.face_normal(f)).normalize_or_zero().dot(d) >= min_dot);
                    inside && facing
                })
                .collect()
        } else {
            return Err(ToolError("choose faces with `faces` (indices from get_mesh), `all: true`, or `where` {normal, min_dot, box_min, box_max}".into()));
        };
        picked.sort_unstable();
        picked.dedup();
        if picked.is_empty() {
            return Err(ToolError("no faces matched; check with get_mesh".into()));
        }
        Ok(picked)
    }
}

fn face_verts(mesh: &Mesh, faces: &[u32]) -> Vec<u32> {
    let mut v: Vec<u32> = faces.iter().flat_map(|&f| mesh.topology.face_vertices(f).collect::<Vec<_>>()).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Transforms normals correctly under non-uniform scale.
fn normal_matrix(m: Mat4) -> Mat3 {
    Mat3::from_mat4(m).inverse().transpose()
}

// ---- argument helpers -----------------------------------------------------------------

fn req_str<'a>(a: &'a Value, k: &str) -> Result<&'a str, ToolError> {
    a.get(k).and_then(Value::as_str).ok_or_else(|| ToolError(format!("`{k}` is required")))
}
fn opt_str<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str)
}
fn num(v: &Value) -> Result<f32, ToolError> {
    v.as_f64().map(|x| x as f32).filter(|x| x.is_finite()).ok_or_else(|| ToolError("expected a number".into()))
}
fn opt_f32(a: &Value, k: &str) -> Result<Option<f32>, ToolError> {
    match a.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => num(v).map(Some).map_err(|_| ToolError(format!("`{k}` must be a number"))),
    }
}
fn opt_u32(a: &Value, k: &str) -> Result<Option<u32>, ToolError> {
    match a.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(|x| x.min(u32::MAX as u64) as u32).map(Some).ok_or_else(|| ToolError(format!("`{k}` must be a whole number"))),
    }
}
fn vec3_of(v: &Value, k: &str) -> Result<Vec3, ToolError> {
    let a = v.as_array().filter(|a| a.len() == 3).ok_or_else(|| ToolError(format!("`{k}` must be [x, y, z]")))?;
    Ok(Vec3::new(num(&a[0])?, num(&a[1])?, num(&a[2])?))
}
fn opt_vec3(a: &Value, k: &str) -> Result<Option<Vec3>, ToolError> {
    match a.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => vec3_of(v, k).map(Some),
    }
}
/// "#RRGGBB", "#RGB" or [r, g, b] in 0..1 (sRGB, as in colour pickers).
fn parse_color(v: &Value) -> Result<[f32; 3], ToolError> {
    if let Some(s) = v.as_str() {
        let h = s.trim_start_matches('#');
        let h = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect::<String>() } else { h.to_string() };
        if h.len() == 6 {
            if let Ok(x) = u32::from_str_radix(&h, 16) {
                return Ok([(x >> 16 & 255) as f32 / 255.0, (x >> 8 & 255) as f32 / 255.0, (x & 255) as f32 / 255.0]);
            }
        }
        return Err(ToolError(format!("color `{s}`: use \"#RRGGBB\" or [r, g, b] from 0 to 1")));
    }
    let c = vec3_of(v, "color")?;
    Ok([c.x, c.y, c.z])
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

// ---- tool descriptions ----------------------------------------------------------------

fn tool_list() -> Value {
    let vec3 = |d: &str| json!({ "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": d });
    let object_fields = json!({
        "location": vec3("World position in meters [x, y, z]; Z is up"),
        "rotation_deg": vec3("Rotation in degrees around X, Y, Z"),
        "scale": { "description": "A number or [x, y, z]" },
        "subdivision": { "type": "integer", "minimum": 0, "maximum": 3, "description": "Live smooth subdivision level (0 = off). The low-poly cage stays editable." },
        "mirror": { "type": "array", "items": { "type": "string", "enum": ["X", "Y", "Z"] }, "description": "Live mirror across planes through the object's origin (its location), along its local axes, e.g. [\"X\"]; [] turns it off. The origin must sit on the symmetry plane: an object located at x=0.5 mirrors onto itself. For a pair, locate it at x=0 and offset the cage with edit_mesh move." },
        "smooth": { "type": "boolean", "description": "Smooth shading" },
        "visible": { "type": "boolean" },
        "material": { "type": "string", "description": "Name of a material made with set_material" },
        "parent": { "type": ["string", "null"], "description": "Parent object name, or null" }
    });
    let with = |extra: Value| {
        let mut p = object_fields.as_object().unwrap().clone();
        for (k, v) in extra.as_object().unwrap() {
            p.insert(k.clone(), v.clone());
        }
        Value::Object(p)
    };
    json!([
        {
            "name": "open_project",
            "description": "Open a .nodrix project, or create an empty one. Every later change is saved to this file immediately (a Nodrix window showing it updates live).",
            "inputSchema": { "type": "object", "properties": {
                "path": { "type": "string", "description": "Absolute path ending in .nodrix" },
                "create": { "type": "boolean", "description": "Create the file if missing (default true)" }
            }, "required": ["path"] }
        },
        {
            "name": "get_scene",
            "description": "Everything about the project as JSON: objects with world size, center and bounds after modifiers, materials, reference images, budget and the exact GLB export size.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "render",
            "description": "Look at the model: renders a PNG with the app's renderer. Use front/right/top (orthographic) to check proportions and persp for the overall look. Reference images are drawn too.",
            "inputSchema": { "type": "object", "properties": {
                "view": { "type": "string", "enum": VIEWS },
                "shading": { "type": "string", "enum": ["material", "solid", "edges", "wire"], "description": "edges shows the polygons" },
                "width": { "type": "integer" }, "height": { "type": "integer" },
                "focus": { "type": "array", "items": { "type": "string" }, "description": "Frame only these objects" },
                "orthographic": { "type": "boolean" },
                "grid": { "type": "boolean" }, "references": { "type": "boolean" }, "dark": { "type": "boolean" },
                "save_to": { "type": "string", "description": "Also save the PNG to this path" }
            } }
        },
        {
            "name": "get_mesh",
            "description": "The editable cage of one object: vertex positions and faces with centers and normals, for precise edit_mesh calls.",
            "inputSchema": { "type": "object", "properties": {
                "name": { "type": "string" },
                "space": { "type": "string", "enum": ["world", "local"], "description": "default world" },
                "max_faces": { "type": "integer", "description": "default 300" }
            }, "required": ["name"] }
        },
        {
            "name": "add_object",
            "description": "Add a primitive. Sizes in meters: cube `size`; sphere `radius`, `segments`, `rings`; cylinder `radius`, `depth` (along Z), `segments`; torus `radius`, `minor_radius`; plane `size`; grid `size`, `subdivisions`. Primitives are centred on their location.",
            "inputSchema": { "type": "object", "properties": with(json!({
                "shape": { "type": "string", "enum": ["cube", "sphere", "cylinder", "torus", "plane", "grid"] },
                "name": { "type": "string" },
                "size": { "type": "number" }, "radius": { "type": "number" }, "depth": { "type": "number" },
                "minor_radius": { "type": "number" }, "segments": { "type": "integer" }, "rings": { "type": "integer" },
                "minor_segments": { "type": "integer" }, "subdivisions": { "type": "integer" }
            })), "required": ["shape"] }
        },
        {
            "name": "update_object",
            "description": "Change an object: rename, move, rotate, scale, modifiers (subdivision, mirror), shading, visibility, material, parent. Only the given fields change.",
            "inputSchema": { "type": "object", "properties": with(json!({
                "name": { "type": "string" }, "new_name": { "type": "string" }
            })), "required": ["name"] }
        },
        {
            "name": "duplicate_object",
            "description": "Copy an object (optionally linked: shares its mesh). Accepts the same fields as update_object for the copy.",
            "inputSchema": { "type": "object", "properties": with(json!({
                "name": { "type": "string" }, "new_name": { "type": "string" }, "linked": { "type": "boolean" }
            })), "required": ["name"] }
        },
        {
            "name": "delete_object",
            "description": "Delete an object.",
            "inputSchema": { "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }
        },
        {
            "name": "set_material",
            "description": "Create or update a material (PBR) and optionally assign it to objects.",
            "inputSchema": { "type": "object", "properties": {
                "name": { "type": "string" },
                "color": { "description": "\"#RRGGBB\" or [r, g, b] from 0 to 1 (sRGB)" },
                "alpha": { "type": "number" }, "metallic": { "type": "number" }, "roughness": { "type": "number" },
                "assign_to": { "type": "array", "items": { "type": "string" } }
            }, "required": ["name"] }
        },
        {
            "name": "edit_mesh",
            "description": "Edit an object's cage. Choose faces with `faces` (indices from get_mesh or a previous result), `all: true`, or `where` {normal: \"+Z\" or [x,y,z], min_dot (default 0.9), box_min, box_max} in world space on face centres. Operations: extrude (amount, meters along the normal), inset (amount), move (offset [x,y,z]), scale (factor, number or [x,y,z], about the selection centre), delete, bevel (edges: [[v,v],...], amount), set_vertices (vertices: [[index,x,y,z],...]).",
            "inputSchema": { "type": "object", "properties": {
                "name": { "type": "string" },
                "operation": { "type": "string", "enum": ["extrude", "inset", "move", "scale", "delete", "bevel", "set_vertices"] },
                "faces": { "type": "array", "items": { "type": "integer" } },
                "all": { "type": "boolean" },
                "where": { "type": "object", "properties": {
                    "normal": { "description": "\"+X\", \"-X\", \"+Y\", \"-Y\", \"+Z\", \"-Z\" or [x, y, z]" },
                    "min_dot": { "type": "number" },
                    "box_min": vec3("World-space lower corner"), "box_max": vec3("World-space upper corner")
                } },
                "amount": { "type": "number" },
                "offset": vec3("World-space offset in meters"),
                "factor": { "description": "A number or [x, y, z]" },
                "edges": { "type": "array", "items": { "type": "array", "items": { "type": "integer" } } },
                "vertices": { "type": "array", "items": { "type": "array", "items": { "type": "number" } } },
                "space": { "type": "string", "enum": ["world", "local"], "description": "For set_vertices (default world)" }
            }, "required": ["name", "operation"] }
        },
        {
            "name": "add_reference_image",
            "description": "Put a picture (PNG/JPEG) on the front, side or top plane to model over; render the matching view to compare.",
            "inputSchema": { "type": "object", "properties": {
                "path": { "type": "string" },
                "plane": { "type": "string", "enum": ["front", "side", "top"] },
                "width": { "type": "number", "description": "Width in meters (default 2)" },
                "center": vec3("Center in world meters (default: standing on the ground at the origin)"),
                "opacity": { "type": "number" }
            }, "required": ["path"] }
        },
        {
            "name": "set_budget",
            "description": "Set the triangle and file-size target (saved in the project) and report the current usage.",
            "inputSchema": { "type": "object", "properties": {
                "preset": { "type": "string", "enum": ["none", "mobile", "web", "pc", "custom"] },
                "max_triangles": { "type": "integer" }, "max_mb": { "type": "number" }
            } }
        },
        {
            "name": "export",
            "description": "Write a .glb (games, web, AR) or .obj (+ .mtl) with modifiers applied.",
            "inputSchema": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }
        },
        {
            "name": "undo",
            "description": "Revert the last change made in this session.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(s: &mut Session, id: u64, name: &str, args: Value) -> Value {
        s.handle(&json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": args } }))
            .unwrap()["result"]
            .clone()
    }

    fn text_of(r: &Value) -> String {
        r["content"].as_array().unwrap().iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn handshake_and_tool_list() {
        let mut s = Session::default();
        let r = s
            .handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } }))
            .unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert!(s.handle(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).is_none());
        let r = s.handle(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().all(|t| t["inputSchema"]["type"] == "object" && t["description"].is_string()));
        let r = s.handle(&json!({ "jsonrpc": "2.0", "id": 3, "method": "nope" })).unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[test]
    fn build_edit_undo_and_save() {
        let dir = std::env::temp_dir().join(format!("nodrix-mcp-test-{}", std::process::id()));
        let path = dir.join("t.nodrix");
        let mut s = Session::default();
        let r = call(&mut s, 1, "get_scene", json!({}));
        assert_eq!(r["isError"], true, "needs a project first");
        let r = call(&mut s, 2, "open_project", json!({ "path": path.to_str().unwrap() }));
        assert_eq!(r["isError"], false, "{}", text_of(&r));
        assert!(path.exists(), "created on open");

        let r = call(&mut s, 3, "add_object", json!({ "shape": "cube", "name": "Body", "size": 2.0, "location": [0, 0, 1] }));
        assert_eq!(r["isError"], false, "{}", text_of(&r));
        let r = call(&mut s, 4, "set_material", json!({ "name": "Red", "color": "#FF0000", "assign_to": ["Body"] }));
        assert!(text_of(&r).contains("#FF0000"), "{}", text_of(&r));
        // Extrude the top face 0.5 m: the body grows to 2.5 m tall.
        let r = call(&mut s, 5, "edit_mesh", json!({ "name": "Body", "operation": "extrude", "where": { "normal": "+Z" }, "amount": 0.5 }));
        assert_eq!(r["isError"], false, "{}", text_of(&r));
        let scene = nodrix_format::load_scene(&path).unwrap();
        let v = scene_json(&scene, "t");
        let dims = &v["objects"][0]["dimensions"];
        assert_eq!(dims[2].as_f64().unwrap(), 2.5, "{v}");
        assert_eq!(v["objects"][0]["cage_faces"], 10);
        assert_eq!(v["objects"][0]["material"], "Red");

        // Undo the extrude: back to 2 m, saved to disk.
        call(&mut s, 6, "undo", json!({}));
        let scene = nodrix_format::load_scene(&path).unwrap();
        assert_eq!(scene_json(&scene, "t")["objects"][0]["dimensions"][2].as_f64().unwrap(), 2.0);

        // Errors name the alternatives and change nothing.
        let r = call(&mut s, 7, "update_object", json!({ "name": "Nope", "location": [1, 1, 1] }));
        assert_eq!(r["isError"], true);
        assert!(text_of(&r).contains("Body"));

        // A change made outside (the app) is picked up before the next call.
        let mut other = nodrix_format::load_scene(&path).unwrap();
        other.add_mesh_object("FromApp", primitives::cube(1.0));
        std::thread::sleep(std::time::Duration::from_millis(20));
        nodrix_format::save_scene(&other, &path).unwrap();
        let r = call(&mut s, 8, "get_scene", json!({}));
        assert!(text_of(&r).contains("FromApp") && text_of(&r).contains("changed outside"), "{}", text_of(&r));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
