//! Rendering a project without a window, for `nodrix-cli render` and the
//! MCP server's `render` tool. Uses the app's own renderer, so the picture
//! matches what the viewport shows (modifiers applied, same shading).

use crate::camera::OrbitCamera;
use crate::describe::{baked, world_bounds};
use nodrix_core::math::Vec3;
use nodrix_renderer::{DrawItem, FrameDesc, RefDraw, Renderer, ShadingMode};
use nodrix_scene::{ObjectId, Scene};

pub struct RenderOptions {
    pub view: String,
    pub width: u32,
    pub height: u32,
    pub shading: ShadingMode,
    /// `None`: orthographic for front/side/top views, perspective otherwise.
    pub ortho: Option<bool>,
    pub dark: bool,
    pub grid: bool,
    pub references: bool,
    /// Frame these objects instead of everything visible.
    pub focus: Vec<ObjectId>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            view: "persp".into(),
            width: 1280,
            height: 960,
            shading: ShadingMode::Material,
            ortho: None,
            dark: false,
            grid: true,
            references: true,
            focus: Vec::new(),
        }
    }
}

pub const VIEWS: [&str; 7] = ["persp", "front", "back", "left", "right", "top", "bottom"];

/// (yaw, pitch, is an axis view) for a view name.
pub fn parse_view(v: &str) -> Option<(f32, f32, bool)> {
    Some(match v {
        "persp" | "perspective" => (-60.0, 28.0, false),
        "front" => (-90.0, 0.0, true),
        "back" => (90.0, 0.0, true),
        "right" => (0.0, 0.0, true),
        "left" => (180.0, 0.0, true),
        "top" => (-90.0, 90.0, true),
        "bottom" => (-90.0, -90.0, true),
        _ => return None,
    })
}

pub fn parse_shading(s: &str) -> Option<ShadingMode> {
    Some(match s {
        "material" => ShadingMode::Material,
        "solid" => ShadingMode::Solid,
        "edges" => ShadingMode::SolidWire,
        "wire" | "wireframe" => ShadingMode::Wireframe,
        _ => return None,
    })
}

/// Render `scene` and return (width, height, RGBA8 pixels).
pub fn render_scene(renderer: &mut Renderer, scene: &Scene, o: &RenderOptions) -> Result<(u32, u32, Vec<u8>), String> {
    let (yaw, pitch, axis_view) = parse_view(&o.view).ok_or_else(|| format!("unknown view `{}`", o.view))?;
    renderer.clear_meshes();
    renderer.retain_references(|_| false);
    renderer.begin_frame();
    let mut items = Vec::new();
    let mut lo = Vec3::splat(f32::MAX);
    let mut hi = Vec3::splat(f32::MIN);
    for obj_id in scene.live_objects() {
        let obj = scene.object(obj_id);
        if !obj.visible {
            continue;
        }
        let Some(mut mesh) = baked(scene, obj_id) else { continue };
        let model = scene.world_matrix(obj_id);
        if o.focus.is_empty() || o.focus.contains(&obj_id) {
            if let Some((a, b)) = world_bounds(&mesh, model) {
                lo = lo.min(a);
                hi = hi.max(b);
            }
        }
        let key = obj_id.0 as u64;
        renderer.sync_mesh(key, &mut mesh, obj.smooth, false);
        let mat = scene.materials.get(obj.material as usize).cloned().unwrap_or_default();
        items.push(DrawItem {
            mesh: key,
            model,
            color: mat.base_color,
            metallic: mat.metallic,
            roughness: mat.roughness,
            smooth: obj.smooth,
            selected: false,
            active: false,
        });
    }

    let mut refs = Vec::new();
    if o.references {
        for r in scene.references.iter().filter(|r| r.visible) {
            match image::load_from_memory(&r.data) {
                Ok(img) => {
                    let max = nodrix_renderer::MAX_REFERENCE_SIZE;
                    let img = if img.width().max(img.height()) > max {
                        img.resize(max, max, image::imageops::FilterType::Triangle)
                    } else {
                        img
                    };
                    let rgba = img.to_rgba8();
                    renderer.set_reference_image(r.id as u64, &rgba, rgba.width(), rgba.height());
                    refs.push(RefDraw { key: r.id as u64, model: r.matrix(), opacity: r.opacity, on_top: r.on_top });
                }
                Err(e) => eprintln!("warning: reference {} skipped: {e}", r.name),
            }
        }
    }

    let mut camera = OrbitCamera::default();
    camera.set_view(yaw, pitch);
    camera.ortho = o.ortho.unwrap_or(axis_view);
    if lo.x <= hi.x {
        camera.frame((lo + hi) * 0.5, (hi - lo).length() * 0.5);
    }
    renderer.render(&FrameDesc {
        width: o.width,
        height: o.height,
        view: camera.view(),
        proj: camera.proj(o.width as f32 / o.height as f32),
        eye: camera.eye(),
        orthographic: camera.ortho,
        view_distance: camera.distance,
        shading: o.shading,
        xray: false,
        show_grid: o.grid,
        items: &items,
        edit: None,
        references: &refs,
        clear: if o.dark { crate::theme::DARK.viewport } else { crate::theme::LIGHT.viewport },
    });
    renderer.read_pixels().ok_or_else(|| "could not read the image back from the GPU".to_string())
}

/// PNG file bytes.
pub fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(&mut out, rgba, w, h, image::ExtendedColorType::Rgba8, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}
