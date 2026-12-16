//! Command-line mode: `nodrix-cli <command> ...` (or `nodrix <command> ...`).
//!
//! Lets scripts, CI and AI coding agents inspect, render and export
//! `.nodrix` projects without opening a window:
//!
//! * `info`   objects, materials, budget and exact export size (text or JSON)
//! * `render` a PNG of the model from a named view, drawn by the same
//!   renderer as the app (no window needed)
//! * `export` GLB or OBJ with modifiers applied, like the app's Export menu
//! * `check`  compare against the project's budget; exit code 1 when over
//! * `mcp`    Model Context Protocol server for AI agents (see `mcp.rs`)
//! * `agents` the "MCP ON/OFF" switch from the command line (see `agents.rs`)
//!
//! Exit codes: 0 success, 1 over budget (`check`), 2 bad arguments,
//! 3 file or GPU error.

use crate::budget::{fmt_count, measure_scene, Budget, Preset};
use crate::describe::{baked, preset_name, world_bounds};
use crate::headless::{parse_shading, parse_view, render_scene, RenderOptions};
use nodrix_geometry::Mesh;
use nodrix_memory::fmt_bytes;
use nodrix_renderer::Renderer;
use nodrix_scene::{ObjectId, Scene};
use std::path::{Path, PathBuf};

/// Print a line, ignoring a closed pipe (e.g. `nodrix-cli info x | head`),
/// which `println!` would turn into a panic.
macro_rules! out {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), $($t)*);
    }};
}
macro_rules! outn {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let _ = write!(std::io::stdout(), $($t)*);
    }};
}

const USAGE: &str = "\
Nodrix command line

USAGE
  nodrix-cli info   <project.nodrix> [--json]
  nodrix-cli render <project.nodrix> -o <image.png> [options]
  nodrix-cli export <project.nodrix> -o <model.glb|model.obj> [--only NAME]...
  nodrix-cli check  <project.nodrix> [--max-triangles N] [--max-mb MB]
  nodrix-cli mcp    MCP server on stdin/stdout, for AI agents
  nodrix-cli agents on|off|status
                    the app's \"MCP ON/OFF\" switch: connect Claude Code and
                    Codex, or disconnect them and block the MCP server

RENDER OPTIONS
  --view NAME       persp (default), front, back, left, right, top, bottom
  --size WxH        image size in pixels (default 1280x960)
  --shading NAME    material (default), solid, edges, wire
  --ortho/--persp   projection (default: ortho for front/side/top views)
  --dark            dark background
  --no-grid         hide the ground grid
  --no-refs         hide reference images

EXIT CODES
  0 ok, 1 over budget (check), 2 bad arguments, 3 file or GPU error
";

const COMMANDS: [&str; 9] = ["info", "render", "export", "check", "mcp", "agents", "help", "--help", "--version"];

/// Run a command-line command if the arguments ask for one; `None` means
/// start the app normally (no arguments, or files to open).
pub fn run_if_cli() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let first = args.first()?;
    if !COMMANDS.contains(&first.as_str()) {
        return None;
    }
    attach_console();
    Some(match first.as_str() {
        "help" | "--help" => {
            outn!("{USAGE}");
            0
        }
        "--version" => {
            out!("Nodrix {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "mcp" => crate::mcp::serve(),
        "agents" => match args.get(1).map(String::as_str) {
            Some("on") | Some("off") => {
                let outcome = crate::agents::set(args[1] == "on");
                out!("{}", outcome.summary());
                if outcome.is_error() { 3 } else { 0 }
            }
            Some("status") | None => {
                out!("MCP {}", if crate::agents::enabled() { "on" } else { "off" });
                0
            }
            Some(other) => {
                eprintln!("error: unknown agents option '{other}' (use on, off or status)");
                2
            }
        },
        cmd => match run(cmd, &args[1..]) {
            Ok(code) => code,
            Err(Error::Usage(m)) => {
                eprintln!("error: {m}\n\n{USAGE}");
                2
            }
            Err(Error::Failed(m)) => {
                eprintln!("error: {m}");
                3
            }
        },
    })
}

/// Release builds are Windows GUI apps, which start without a console.
/// When run straight from a terminal (not through `nodrix-cli`, which
/// passes pipes), borrow the terminal's console so output shows up.
fn attach_console() {
    #[cfg(windows)]
    unsafe {
        extern "system" {
            fn GetStdHandle(n: u32) -> isize;
            fn AttachConsole(pid: u32) -> i32;
        }
        const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        if GetStdHandle(STD_OUTPUT_HANDLE) == 0 {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

enum Error {
    Usage(String),
    Failed(String),
}

fn usage(m: impl Into<String>) -> Error {
    Error::Usage(m.into())
}
fn failed(m: impl Into<String>) -> Error {
    Error::Failed(m.into())
}

/// Parsed `<file> [--flag [value]]...`.
struct Args {
    file: PathBuf,
    flags: Vec<(String, Option<String>)>,
}

/// Flags that take a value.
const VALUED: [&str; 7] = ["-o", "--view", "--size", "--shading", "--only", "--max-triangles", "--max-mb"];

impl Args {
    fn parse(cmd: &str, args: &[String], allowed: &[&str]) -> Result<Self, Error> {
        let mut file = None;
        let mut flags = Vec::new();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if a.starts_with('-') && a.len() > 1 {
                if !allowed.contains(&a.as_str()) {
                    return Err(usage(format!("`{cmd}` does not take {a}")));
                }
                let value = if VALUED.contains(&a.as_str()) {
                    Some(it.next().ok_or_else(|| usage(format!("{a} needs a value")))?.clone())
                } else {
                    None
                };
                flags.push((a.clone(), value));
            } else if file.is_none() {
                file = Some(PathBuf::from(a));
            } else {
                return Err(usage(format!("unexpected argument `{a}`")));
            }
        }
        let file = file.ok_or_else(|| usage(format!("`{cmd}` needs a .nodrix file")))?;
        Ok(Self { file, flags })
    }
    fn has(&self, f: &str) -> bool {
        self.flags.iter().any(|(k, _)| k == f)
    }
    fn value(&self, f: &str) -> Option<&str> {
        self.flags.iter().rev().find(|(k, _)| k == f).and_then(|(_, v)| v.as_deref())
    }
    fn values(&self, f: &str) -> Vec<&str> {
        self.flags.iter().filter(|(k, _)| k == f).filter_map(|(_, v)| v.as_deref()).collect()
    }
}

fn run(cmd: &str, args: &[String]) -> Result<i32, Error> {
    match cmd {
        "info" => info(&Args::parse(cmd, args, &["--json"])?),
        "render" => render(&Args::parse(
            cmd,
            args,
            &["-o", "--view", "--size", "--shading", "--ortho", "--persp", "--dark", "--no-grid", "--no-refs"],
        )?),
        "export" => export(&Args::parse(cmd, args, &["-o", "--only"])?),
        "check" => check(&Args::parse(cmd, args, &["--max-triangles", "--max-mb"])?),
        _ => Err(usage(format!("unknown command `{cmd}`"))),
    }
}

fn load(path: &Path) -> Result<Scene, Error> {
    nodrix_io::nodrix_format::load_scene(path).map_err(|e| failed(format!("{}: {e}", path.display())))
}



// ---- info ---------------------------------------------------------------------------





fn info(a: &Args) -> Result<i32, Error> {
    let scene = load(&a.file)?;
    let m = measure_scene(&scene);
    let budget = Budget::from_saved(scene.budget);
    let objects: Vec<ObjectId> = scene.live_objects().collect();

    if a.has("--json") {
        let v = crate::describe::scene_json(&scene, &a.file.display().to_string());
        out!("{}", serde_json::to_string(&v).unwrap_or_default());
        return Ok(0);
    }

    out!(
        "{}: {} object(s), {} material(s), {} reference image(s)",
        a.file.display(),
        objects.len(),
        scene.materials.len(),
        scene.references.len()
    );
    out!(
        "Export (GLB, modifiers applied): {}, {} triangles, {} vertices",
        fmt_bytes(m.bytes),
        fmt_count(m.triangles),
        fmt_count(m.vertices)
    );
    if budget.active() {
        let u = budget.usage(&m);
        out!(
            "Budget ({}): {} triangles, {} - {:.0} % used{}",
            preset_name(budget.preset),
            fmt_count(budget.max_triangles),
            fmt_bytes(budget.max_bytes),
            u * 100.0,
            if u > 1.0 { ", OVER" } else { "" }
        );
    } else {
        out!("Budget: none");
    }
    out!();
    let name_w = objects.iter().map(|&o| scene.object(o).name.chars().count()).max().unwrap_or(4).clamp(4, 28);
    out!("{:<name_w$}  {:>9}  {:>7}  {:>3}  {:<6}  {:<14}  size (m)", "Name", "Triangles", "Faces", "Sub", "Mirror", "Material");
    for &o in &objects {
        let obj = scene.object(o);
        let tris = m.objects.iter().find(|s| s.object == o).map_or(0, |s| s.triangles);
        let faces = scene.object_mesh(o).map_or(0, |c| c.face_count());
        let mirror: String = (0..3).filter(|&i| obj.mirror.axes[i]).map(|i| ["X", "Y", "Z"][i]).collect();
        let size = baked(&scene, o)
            .and_then(|b| world_bounds(&b, scene.world_matrix(o)))
            .map_or("-".to_string(), |(lo, hi)| {
                let d = hi - lo;
                format!("{:.2} x {:.2} x {:.2}", d.x, d.y, d.z)
            });
        let mat = scene.materials.get(obj.material as usize).map_or("-", |mt| mt.name.as_str());
        let mut name: String = obj.name.chars().take(name_w).collect();
        if !obj.visible {
            name = format!("({name})");
        }
        out!(
            "{name:<name_w$}  {:>9}  {:>7}  {:>3}  {:<6}  {:<14}  {size}",
            fmt_count(tris),
            faces,
            obj.subdivision,
            if mirror.is_empty() { "-".into() } else { mirror },
            mat.chars().take(14).collect::<String>()
        );
    }
    Ok(0)
}

// ---- render -------------------------------------------------------------------------

fn render(a: &Args) -> Result<i32, Error> {
    let out = PathBuf::from(a.value("-o").ok_or_else(|| usage("render needs -o <image.png>"))?);
    let mut o = RenderOptions::default();
    if let Some(v) = a.value("--view") {
        parse_view(v).ok_or_else(|| usage(format!("unknown view `{v}`")))?;
        o.view = v.to_string();
    }
    if let Some(s) = a.value("--size") {
        let (x, y) = s.split_once(['x', 'X']).ok_or_else(|| usage("--size is WIDTHxHEIGHT, e.g. 1280x960"))?;
        let p = |v: &str| v.trim().parse::<u32>().ok().filter(|&n| (16..=8192).contains(&n));
        o.width = p(x).ok_or_else(|| usage("bad --size width"))?;
        o.height = p(y).ok_or_else(|| usage("bad --size height"))?;
    }
    if let Some(s) = a.value("--shading") {
        o.shading = parse_shading(s).ok_or_else(|| usage(format!("unknown shading `{s}`")))?;
    }
    if a.has("--ortho") {
        o.ortho = Some(true);
    } else if a.has("--persp") {
        o.ortho = Some(false);
    }
    o.dark = a.has("--dark");
    o.grid = !a.has("--no-grid");
    o.references = !a.has("--no-refs");
    let scene = load(&a.file)?;
    let mut renderer = Renderer::headless().map_err(failed)?;
    let (w, h, rgba) = render_scene(&mut renderer, &scene, &o).map_err(failed)?;
    image::save_buffer(&out, &rgba, w, h, image::ExtendedColorType::Rgba8).map_err(|e| failed(format!("{}: {e}", out.display())))?;
    out!("Rendered {} ({w}x{h}, {} view)", out.display(), o.view);
    Ok(0)
}

// ---- export -------------------------------------------------------------------------

fn export(a: &Args) -> Result<i32, Error> {
    let out = PathBuf::from(a.value("-o").ok_or_else(|| usage("export needs -o <model.glb|model.obj>"))?);
    let ext = out.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if ext != "glb" && ext != "obj" {
        return Err(usage("the -o file must end in .glb or .obj"));
    }
    let scene = load(&a.file)?;
    let only = a.values("--only");
    let picked: Vec<ObjectId> =
        scene.live_objects().filter(|&o| only.is_empty() || only.contains(&scene.object(o).name.as_str())).collect();
    for name in &only {
        if !picked.iter().any(|&o| scene.object(o).name == *name) {
            return Err(failed(format!("no object named `{name}`")));
        }
    }
    let baked: Vec<(ObjectId, Mesh)> = picked.iter().filter_map(|&o| Some((o, baked(&scene, o)?))).collect();
    if ext == "glb" {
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
        std::fs::write(&out, &bytes).map_err(|e| failed(format!("{}: {e}", out.display())))?;
        out!(
            "Exported {} object(s), {} triangles to {} ({})",
            stats.meshes,
            stats.triangles,
            out.display(),
            fmt_bytes(bytes.len())
        );
    } else {
        let mtl_path = out.with_extension("mtl");
        let lib = mtl_path.file_name().map(|n| n.to_string_lossy().into_owned());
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
        let text = nodrix_io::obj::export_obj_items(&items, lib.as_deref());
        std::fs::write(&out, text)
            .and_then(|_| std::fs::write(&mtl_path, nodrix_io::obj::export_mtl(&scene.materials)))
            .map_err(|e| failed(format!("{}: {e}", out.display())))?;
        let faces: usize = baked.iter().map(|(_, m)| m.face_count()).sum();
        out!("Exported {} object(s), {faces} faces to {} + {}", items.len(), out.display(), mtl_path.display());
    }
    Ok(0)
}

// ---- check --------------------------------------------------------------------------

fn check(a: &Args) -> Result<i32, Error> {
    let scene = load(&a.file)?;
    let mut budget = Budget::from_saved(scene.budget);
    if !budget.active() && (a.has("--max-triangles") || a.has("--max-mb")) {
        // Only the limits given on the command line apply.
        budget.max_triangles = usize::MAX;
        budget.max_bytes = usize::MAX;
    }
    if let Some(t) = a.value("--max-triangles") {
        budget.max_triangles = t.parse().map_err(|_| usage("--max-triangles must be a whole number"))?;
        budget.preset = Preset::Custom;
    }
    if let Some(mb) = a.value("--max-mb") {
        let mb: f64 = mb.parse().map_err(|_| usage("--max-mb must be a number"))?;
        budget.max_bytes = (mb * 1024.0 * 1024.0).round() as usize;
        budget.preset = Preset::Custom;
    }
    let m = measure_scene(&scene);
    if !budget.active() {
        out!(
            "No budget set: {} triangles, {} GLB. Set one in the app or pass --max-triangles / --max-mb.",
            fmt_count(m.triangles),
            fmt_bytes(m.bytes)
        );
        return Ok(0);
    }
    let tri_ok = m.triangles <= budget.max_triangles;
    let byte_ok = m.bytes <= budget.max_bytes;
    let limit = |v: usize, f: fn(usize) -> String| if v == usize::MAX { "no limit".to_string() } else { f(v) };
    out!(
        "Triangles  {:>8} / {:<8}  {}",
        fmt_count(m.triangles),
        limit(budget.max_triangles, fmt_count),
        if tri_ok { "ok" } else { "OVER" }
    );
    out!(
        "GLB size   {:>8} / {:<8}  {}",
        fmt_bytes(m.bytes),
        limit(budget.max_bytes, fmt_bytes),
        if byte_ok { "ok" } else { "OVER" }
    );
    if tri_ok && byte_ok {
        out!("Within budget ({})", preset_name(budget.preset));
        Ok(0)
    } else {
        out!("Over budget. Heaviest objects:");
        for o in m.objects.iter().take(5) {
            out!("  {:<24} {:>8} triangles  subdivision {}", o.name, fmt_count(o.triangles), o.subdivision);
        }
        Ok(1)
    }
}
