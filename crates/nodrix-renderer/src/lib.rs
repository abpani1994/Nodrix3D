//! Nodrix viewport renderer (wgpu).
//!
//! The renderer owns a disposable, regenerable GPU copy of each mesh; the
//! editable half-edge mesh stays authoritative on the CPU.
//!
//! * **Incremental updates**: a camera move rewrites one uniform; a vertex
//!   drag uploads only the dirty position range; a selection change uploads
//!   packed selection bits; only topology edits rebuild buffers.
//! * **Instancing**: objects sharing a mesh share its GPU buffers.
//! * **Compact GPU layout**: flat shading needs only positions (normals come
//!   from screen-space derivatives); smooth normals are allocated on demand.
//!
//! The scene renders into an offscreen MSAA target which the application
//! displays (e.g. as an egui image).

pub use eframe::wgpu;

use bytemuck::{Pod, Zeroable};
use nodrix_core::math::{Mat4, Vec3};
use nodrix_core::BitSet;
use nodrix_geometry::triangulate::{triangulate_into, TriangulateScratch};
use nodrix_geometry::{Mesh, VERTEX_DELETED};
use std::collections::HashMap;
use wgpu::util::DeviceExt;

pub const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
pub const SAMPLES: u32 = 4;
const OBJECT_STRIDE: u64 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ShadingMode {
    #[default]
    Solid,
    Wireframe,
    SolidWire,
    Material,
}

impl ShadingMode {
    pub const ALL: [ShadingMode; 4] = [Self::Solid, Self::Wireframe, Self::SolidWire, Self::Material];
    pub fn name(self) -> &'static str {
        match self {
            Self::Solid => "Solid",
            Self::Wireframe => "Wireframe",
            Self::SolidWire => "Solid + Edges",
            Self::Material => "Material Preview",
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CameraUniform {
    view_proj: [[f32; 4]; 4],
    view: [[f32; 4]; 4],
    proj: [[f32; 4]; 4],
    eye: [f32; 4],
    viewport: [f32; 4],
    light: [f32; 4],
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ObjectUniform {
    model: [[f32; 4]; 4],
    color: [f32; 4],
    params: [f32; 4],
    wire_color: [f32; 4],
    sel_color: [f32; 4],
    extra: [f32; 4],
}

/// One object to draw.
#[derive(Clone, Debug)]
pub struct DrawItem {
    pub mesh: u64,
    pub model: Mat4,
    pub color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub smooth: bool,
    /// Object-mode selection highlight.
    pub selected: bool,
    pub active: bool,
}

/// Edit-mode overlay for one mesh.
#[derive(Clone, Debug)]
pub struct EditOverlay {
    pub mesh: u64,
    pub model: Mat4,
    pub show_vertices: bool,
    pub show_faces: bool,
    /// Draw edges and points through the surface (the cage of a subdivided
    /// object sits outside its smooth surface).
    pub on_top: bool,
}

pub struct FrameDesc<'a> {
    pub width: u32,
    pub height: u32,
    pub view: Mat4,
    pub proj: Mat4,
    pub eye: Vec3,
    pub orthographic: bool,
    pub view_distance: f32,
    pub shading: ShadingMode,
    pub xray: bool,
    pub show_grid: bool,
    pub items: &'a [DrawItem],
    pub edit: Option<EditOverlay>,
    pub references: &'a [RefDraw],
    pub clear: [f64; 3],
}

/// A reference image to draw (uploaded earlier with
/// [`Renderer::set_reference_image`]).
#[derive(Clone, Copy, Debug)]
pub struct RefDraw {
    pub key: u64,
    /// Maps the unit quad [-0.5, 0.5]^2 (local XY) to world space.
    pub model: Mat4,
    pub opacity: f32,
    /// Draw over the model instead of depth-testing against it.
    pub on_top: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RefUniform {
    model: [[f32; 4]; 4],
    tint: [f32; 4],
}

struct GpuRef {
    _texture: wgpu::Texture,
    params: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
    bytes: u64,
}

/// Largest reference texture side; bigger images are downscaled on upload.
pub const MAX_REFERENCE_SIZE: u32 = 2048;

/// Selection colours (Nodrix blue): active object outline, other selected
/// objects, and selected vertices / edges / faces in edit mode.
const SELECT_ACTIVE: [f32; 4] = [0.30, 0.55, 1.0, 1.0];
const SELECT_OTHER: [f32; 4] = [0.16, 0.38, 0.90, 1.0];
const SELECT_ELEMENT: [f32; 4] = [0.28, 0.56, 1.0, 1.0];

struct GpuMesh {
    positions: wgpu::Buffer,
    normals: Option<wgpu::Buffer>,
    indices: wgpu::Buffer,
    _tri_face: wgpu::Buffer,
    _edges: wgpu::Buffer,
    vert_sel: wgpu::Buffer,
    _vert_dead: wgpu::Buffer,
    edge_sel: wgpu::Buffer,
    face_sel: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    index_count: u32,
    edge_count: u32,
    vertex_count: u32,
    topology_revision: u64,
    bytes: u64,
}

struct Target {
    width: u32,
    height: u32,
    msaa: wgpu::TextureView,
    resolve: wgpu::TextureView,
    /// The resolved image itself, kept for [`Renderer::read_pixels`].
    resolve_texture: wgpu::Texture,
    depth: wgpu::TextureView,
    bytes: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GpuStats {
    pub mesh_bytes: u64,
    pub target_bytes: u64,
    pub uniform_bytes: u64,
    pub texture_bytes: u64,
    pub meshes: usize,
    pub uploads_this_frame: u64,
    pub triangles_drawn: u64,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    camera_buf: wgpu::Buffer,
    camera_bg: wgpu::BindGroup,
    object_bgl: wgpu::BindGroupLayout,
    object_buf: wgpu::Buffer,
    object_bg: wgpu::BindGroup,
    object_capacity: u64,
    mesh_bgl: wgpu::BindGroupLayout,
    solid: wgpu::RenderPipeline,
    solid_xray: wgpu::RenderPipeline,
    faces: wgpu::RenderPipeline,
    edges: wgpu::RenderPipeline,
    edges_xray: wgpu::RenderPipeline,
    points: wgpu::RenderPipeline,
    points_xray: wgpu::RenderPipeline,
    grid: wgpu::RenderPipeline,
    reference: wgpu::RenderPipeline,
    reference_top: wgpu::RenderPipeline,
    ref_bgl: wgpu::BindGroupLayout,
    ref_sampler: wgpu::Sampler,
    references: HashMap<u64, GpuRef>,
    meshes: HashMap<u64, GpuMesh>,
    target: Option<Target>,
    target_generation: u64,
    scratch: TriangulateScratch,
    tri_indices: Vec<u32>,
    tri_face: Vec<u32>,
    stats: GpuStats,
}

fn shader(device: &wgpu::Device, label: &str, parts: &[&str]) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(parts.join("\n").into()),
    })
}

const COMMON: &str = include_str!("../../../shaders/common.wgsl");
const MESH: &str = include_str!("../../../shaders/mesh.wgsl");
const MESHDATA: &str = include_str!("../../../shaders/meshdata.wgsl");
const SELECTION: &str = include_str!("../../../shaders/selection.wgsl");
const GRID: &str = include_str!("../../../shaders/grid.wgsl");
const REF: &str = include_str!("../../../shaders/ref.wgsl");

fn alpha_blend() -> Option<wgpu::BlendState> {
    Some(wgpu::BlendState::ALPHA_BLENDING)
}

struct PipeDesc<'a> {
    label: &'a str,
    module: &'a wgpu::ShaderModule,
    vs: &'a str,
    fs: &'a str,
    layout: &'a wgpu::PipelineLayout,
    buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    blend: Option<wgpu::BlendState>,
    depth_write: bool,
    depth_compare: wgpu::CompareFunction,
}

fn pipeline(device: &wgpu::Device, d: PipeDesc) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(d.label),
        layout: Some(d.layout),
        vertex: wgpu::VertexState {
            module: d.module,
            entry_point: Some(d.vs),
            compilation_options: Default::default(),
            buffers: d.buffers,
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(d.depth_write),
            depth_compare: Some(d.depth_compare),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
        fragment: Some(wgpu::FragmentState {
            module: d.module,
            entry_point: Some(d.fs),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: COLOR_FORMAT,
                blend: d.blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn storage_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn bits_bytes(b: &BitSet) -> Vec<u8> {
    let mut v: Vec<u8> = bytemuck::cast_slice(b.words()).to_vec();
    if v.len() < 16 {
        v.resize(16, 0);
    }
    v
}

impl Renderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let uniform_entry = |dynamic: bool| wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: dynamic,
                min_binding_size: None,
            },
            count: None,
        };
        let camera_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("camera"),
            entries: &[uniform_entry(false)],
        });
        let object_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("object"),
            entries: &[uniform_entry(true)],
        });
        let mesh_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh data"),
            entries: &(0..8).map(storage_entry).collect::<Vec<_>>(),
        });

        let camera_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("camera"),
            size: std::mem::size_of::<CameraUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("camera"),
            layout: &camera_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: camera_buf.as_entire_binding() }],
        });
        let (object_buf, object_bg) = Self::make_object_buffer(device, &object_bgl, 64);

        let base_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("base"),
            bind_group_layouts: &[Some(&camera_bgl), Some(&object_bgl)],
            immediate_size: 0,
        });
        let overlay_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("overlay"),
            bind_group_layouts: &[Some(&camera_bgl), Some(&object_bgl), Some(&mesh_bgl)],
            immediate_size: 0,
        });

        let ref_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("reference"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 2, ..uniform_entry(false) },
            ],
        });
        let ref_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("reference"),
            bind_group_layouts: &[Some(&camera_bgl), Some(&object_bgl), Some(&ref_bgl)],
            immediate_size: 0,
        });
        let ref_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("reference"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 4,
            ..Default::default()
        });
        let ref_sm = shader(device, "ref.wgsl", &[COMMON, REF]);

        let mesh_sm = shader(device, "mesh.wgsl", &[COMMON, MESH]);
        let sel_sm = shader(device, "selection.wgsl", &[COMMON, MESHDATA, SELECTION]);
        let grid_sm = shader(device, "grid.wgsl", &[COMMON, GRID]);

        let attr = |loc| wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 0, shader_location: loc };
        let pos_attr = [attr(0)];
        let nrm_attr = [attr(1)];
        let vbufs = [
            Some(wgpu::VertexBufferLayout { array_stride: 12, step_mode: wgpu::VertexStepMode::Vertex, attributes: &pos_attr }),
            Some(wgpu::VertexBufferLayout { array_stride: 12, step_mode: wgpu::VertexStepMode::Vertex, attributes: &nrm_attr }),
        ];
        use wgpu::CompareFunction::{Always, LessEqual};
        let p = |label, module, vs, fs, layout, buffers, blend, depth_write, depth_compare| {
            pipeline(device, PipeDesc { label, module, vs, fs, layout, buffers, blend, depth_write, depth_compare })
        };
        let solid = p("solid", &mesh_sm, "vs_main", "fs_main", &base_layout, &vbufs, None, true, LessEqual);
        let solid_xray = p("solid xray", &mesh_sm, "vs_main", "fs_main", &base_layout, &vbufs, alpha_blend(), false, LessEqual);
        let faces = p("faces", &sel_sm, "vs_faces", "fs_faces", &overlay_layout, &[], alpha_blend(), false, LessEqual);
        let edges = p("edges", &sel_sm, "vs_edges", "fs_color", &overlay_layout, &[], alpha_blend(), false, LessEqual);
        let edges_xray = p("edges xray", &sel_sm, "vs_edges", "fs_color", &overlay_layout, &[], alpha_blend(), false, Always);
        let points = p("points", &sel_sm, "vs_points", "fs_points", &overlay_layout, &[], alpha_blend(), false, LessEqual);
        let points_xray = p("points xray", &sel_sm, "vs_points", "fs_points", &overlay_layout, &[], alpha_blend(), false, Always);
        let grid = p("grid", &grid_sm, "vs_grid", "fs_grid", &base_layout, &[], alpha_blend(), false, LessEqual);
        let reference = p("reference", &ref_sm, "vs_ref", "fs_ref", &ref_layout, &[], alpha_blend(), false, LessEqual);
        let reference_top = p("reference top", &ref_sm, "vs_ref", "fs_ref", &ref_layout, &[], alpha_blend(), false, Always);

        Self {
            device: device.clone(),
            queue: queue.clone(),
            camera_buf,
            camera_bg,
            object_bgl,
            object_buf,
            object_bg,
            object_capacity: 64,
            mesh_bgl,
            solid,
            solid_xray,
            faces,
            edges,
            edges_xray,
            points,
            points_xray,
            grid,
            reference,
            reference_top,
            ref_bgl,
            ref_sampler,
            references: HashMap::new(),
            meshes: HashMap::new(),
            target: None,
            target_generation: 0,
            scratch: TriangulateScratch::default(),
            tri_indices: Vec::new(),
            tri_face: Vec::new(),
            stats: GpuStats::default(),
        }
    }

    fn make_object_buffer(
        device: &wgpu::Device,
        bgl: &wgpu::BindGroupLayout,
        capacity: u64,
    ) -> (wgpu::Buffer, wgpu::BindGroup) {
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("objects"),
            size: capacity * OBJECT_STRIDE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("objects"),
            layout: bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buf,
                    offset: 0,
                    size: wgpu::BufferSize::new(std::mem::size_of::<ObjectUniform>() as u64),
                }),
            }],
        });
        (buf, bg)
    }

    fn buffer(&self, label: &str, data: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        let mut padded;
        let contents = if data.len() < 16 || data.len() % 4 != 0 {
            padded = data.to_vec();
            padded.resize(data.len().max(16).next_multiple_of(4), 0);
            &padded[..]
        } else {
            data
        };
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage })
    }

    /// Bring the GPU copy of `mesh` up to date. Consumes the mesh's dirty
    /// state. `smooth` requests a normal buffer.
    pub fn sync_mesh(&mut self, key: u64, mesh: &mut Mesh, smooth: bool, keep_normal_cache: bool) {
        let dirty = mesh.take_dirty();
        let rebuild = match self.meshes.get(&key) {
            None => true,
            Some(g) => dirty.topology || g.topology_revision != mesh.topology_revision,
        };
        if rebuild {
            self.rebuild_mesh(key, mesh);
        } else if let Some((lo, hi)) = dirty.positions {
            let g = &self.meshes[&key];
            let lo = lo as usize;
            let hi = (hi as usize).min(mesh.vertex_count().saturating_sub(1));
            if lo <= hi {
                let bytes: &[u8] = bytemuck::cast_slice(&mesh.geometry.positions[lo..=hi]);
                self.queue.write_buffer(&g.positions, lo as u64 * 12, bytes);
                self.stats.uploads_this_frame += bytes.len() as u64;
            }
            if g.normals.is_some() {
                self.upload_normals(key, mesh);
            }
        }
        if smooth && self.meshes[&key].normals.is_none() {
            self.upload_normals(key, mesh);
        }
        if !keep_normal_cache {
            mesh.drop_caches();
        }
    }

    fn upload_normals(&mut self, key: u64, mesh: &mut Mesh) {
        let n = mesh.vertex_normals();
        let bytes: &[u8] = bytemuck::cast_slice(n);
        self.stats.uploads_this_frame += bytes.len() as u64;
        let g = self.meshes.get_mut(&key).unwrap();
        match &g.normals {
            Some(buf) if buf.size() >= bytes.len() as u64 => self.queue.write_buffer(buf, 0, bytes),
            _ => {
                let buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("normals"),
                    contents: if bytes.is_empty() { &[0; 16] } else { bytes },
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                });
                g.bytes += buf.size();
                g.normals = Some(buf);
            }
        }
    }

    fn rebuild_mesh(&mut self, key: u64, mesh: &Mesh) {
        triangulate_into(mesh, &mut self.tri_indices, &mut self.tri_face, &mut self.scratch);
        let t = &mesh.topology;
        let mut edges = Vec::with_capacity(t.edge_count() * 2);
        for e in 0..t.edge_count() as u32 {
            let (a, b) = t.edge_vertices(e);
            edges.push(a);
            edges.push(b);
        }
        let mut dead = BitSet::new(mesh.vertex_count());
        for (v, &f) in mesh.geometry.flags.iter().enumerate() {
            if f & VERTEX_DELETED != 0 {
                dead.insert(v);
            }
        }
        use wgpu::BufferUsages as U;
        let positions = self.buffer("positions", bytemuck::cast_slice(&mesh.geometry.positions), U::VERTEX | U::STORAGE | U::COPY_DST);
        let indices = self.buffer("indices", bytemuck::cast_slice(&self.tri_indices), U::INDEX | U::STORAGE);
        let tri_face = self.buffer("tri_face", bytemuck::cast_slice(&self.tri_face), U::STORAGE);
        let edges_buf = self.buffer("edges", bytemuck::cast_slice(&edges), U::STORAGE);
        let vert_sel = self.buffer("vert_sel", &bits_bytes(&BitSet::new(mesh.vertex_count())), U::STORAGE | U::COPY_DST);
        let vert_dead = self.buffer("vert_dead", &bits_bytes(&dead), U::STORAGE);
        let edge_sel = self.buffer("edge_sel", &bits_bytes(&BitSet::new(t.edge_count())), U::STORAGE | U::COPY_DST);
        let face_sel = self.buffer("face_sel", &bits_bytes(&BitSet::new(t.face_count())), U::STORAGE | U::COPY_DST);
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh data"),
            layout: &self.mesh_bgl,
            entries: &[&positions, &indices, &tri_face, &edges_buf, &vert_sel, &vert_dead, &edge_sel, &face_sel]
                .iter()
                .enumerate()
                .map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32, resource: b.as_entire_binding() })
                .collect::<Vec<_>>(),
        });
        let bytes = [&positions, &indices, &tri_face, &edges_buf, &vert_sel, &vert_dead, &edge_sel, &face_sel]
            .iter()
            .map(|b| b.size())
            .sum();
        self.stats.uploads_this_frame += bytes;
        self.meshes.insert(
            key,
            GpuMesh {
                positions,
                normals: None,
                indices,
                _tri_face: tri_face,
                _edges: edges_buf,
                vert_sel,
                _vert_dead: vert_dead,
                edge_sel,
                face_sel,
                bind_group,
                index_count: self.tri_indices.len() as u32,
                edge_count: t.edge_count() as u32,
                vertex_count: mesh.vertex_count() as u32,
                topology_revision: mesh.topology_revision,
                bytes,
            },
        );
        // Release large scratch buffers instead of pinning peak memory.
        if self.tri_indices.capacity() > 1 << 22 {
            self.tri_indices = Vec::new();
            self.tri_face = Vec::new();
        }
    }

    /// Upload edit-mode selection bits for a mesh.
    pub fn update_selection(&mut self, key: u64, verts: &BitSet, edges: &BitSet, faces: &BitSet) {
        let Some(g) = self.meshes.get(&key) else { return };
        for (buf, bits) in [(&g.vert_sel, verts), (&g.edge_sel, edges), (&g.face_sel, faces)] {
            let b = bits_bytes(bits);
            if b.len() as u64 <= buf.size() {
                self.queue.write_buffer(buf, 0, &b);
                self.stats.uploads_this_frame += b.len() as u64;
            }
        }
    }

    pub fn has_mesh(&self, key: u64) -> bool {
        self.meshes.contains_key(&key)
    }

    /// Drop GPU meshes whose key is not in `live`.
    pub fn retain_meshes(&mut self, live: &dyn Fn(u64) -> bool) {
        self.meshes.retain(|k, _| live(*k));
    }

    /// Upload (or replace) a reference image. `rgba` is 8-bit sRGB RGBA,
    /// `w * h * 4` bytes; images larger than [`MAX_REFERENCE_SIZE`] should be
    /// downscaled by the caller. A full mip chain is built on the CPU, and
    /// no copy is kept after upload.
    pub fn set_reference_image(&mut self, key: u64, rgba: &[u8], w: u32, h: u32) {
        assert_eq!(rgba.len(), (w * h * 4) as usize, "reference image size");
        let levels = 32 - w.max(h).max(1).leading_zeros();
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("reference"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut level = rgba.to_vec();
        let (mut lw, mut lh) = (w, h);
        let mut bytes = 0u64;
        for mip in 0..levels {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: mip,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &level,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(lw * 4), rows_per_image: Some(lh) },
                wgpu::Extent3d { width: lw, height: lh, depth_or_array_layers: 1 },
            );
            bytes += level.len() as u64;
            if mip + 1 < levels {
                let (nw, nh) = ((lw / 2).max(1), (lh / 2).max(1));
                level = downsample(&level, lw, lh, nw, nh);
                (lw, lh) = (nw, nh);
            }
        }
        let params = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("reference params"),
            size: std::mem::size_of::<RefUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view = texture.create_view(&Default::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("reference"),
            layout: &self.ref_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.ref_sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: params.as_entire_binding() },
            ],
        });
        self.references.insert(key, GpuRef { _texture: texture, params, bind_group, width: w, height: h, bytes });
    }

    pub fn has_reference(&self, key: u64) -> bool {
        self.references.contains_key(&key)
    }

    /// Size of an uploaded reference texture.
    pub fn reference_size(&self, key: u64) -> Option<(u32, u32)> {
        self.references.get(&key).map(|r| (r.width, r.height))
    }

    pub fn retain_references(&mut self, keep: impl Fn(u64) -> bool) {
        self.references.retain(|k, _| keep(*k));
    }

    pub fn clear_meshes(&mut self) {
        self.meshes.clear();
    }

    pub fn stats(&self) -> GpuStats {
        GpuStats {
            mesh_bytes: self.meshes.values().map(|m| m.bytes).sum(),
            target_bytes: self.target.as_ref().map_or(0, |t| t.bytes),
            uniform_bytes: self.object_capacity * OBJECT_STRIDE + std::mem::size_of::<CameraUniform>() as u64,
            texture_bytes: self.references.values().map(|r| r.bytes).sum(),
            meshes: self.meshes.len(),
            ..self.stats
        }
    }

    /// Incremented whenever the output texture is recreated.
    pub fn target_generation(&self) -> u64 {
        self.target_generation
    }

    /// A renderer without a window (command line, tests): picks the default
    /// GPU adapter and creates its own device.
    pub fn headless() -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_err(|e| format!("no GPU adapter: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("nodrix headless"),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .map_err(|e| format!("GPU device: {e}"))?;
        Ok(Self::new(&device, &queue))
    }

    /// Copy the last rendered frame back to the CPU: (width, height, RGBA8
    /// sRGB rows, tightly packed).
    pub fn read_pixels(&self) -> Option<(u32, u32, Vec<u8>)> {
        let t = self.target.as_ref()?;
        let (w, h) = (t.width, t.height);
        let row = w * 4;
        let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: padded as u64 * h as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("readback") });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &t.resolve_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        rx.recv().ok()?.ok()?;
        let data = buffer.get_mapped_range(..).ok()?;
        let mut out = Vec::with_capacity((row * h) as usize);
        for y in 0..h as usize {
            let start = y * padded as usize;
            out.extend_from_slice(&data[start..start + row as usize]);
        }
        Some((w, h, out))
    }

    pub fn output_view(&self) -> Option<&wgpu::TextureView> {
        self.target.as_ref().map(|t| &t.resolve)
    }

    fn ensure_target(&mut self, w: u32, h: u32) {
        if self.target.as_ref().is_some_and(|t| t.width == w && t.height == h) {
            return;
        }
        let texture = |label, format, samples, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let tex = |label, format, samples, usage| texture(label, format, samples, usage).create_view(&Default::default());
        use wgpu::TextureUsages as T;
        let msaa = tex("viewport msaa", COLOR_FORMAT, SAMPLES, T::RENDER_ATTACHMENT);
        let resolve_texture = texture("viewport", COLOR_FORMAT, 1, T::RENDER_ATTACHMENT | T::TEXTURE_BINDING | T::COPY_SRC);
        let resolve = resolve_texture.create_view(&Default::default());
        let depth = tex("viewport depth", DEPTH_FORMAT, SAMPLES, T::RENDER_ATTACHMENT);
        let px = w as u64 * h as u64;
        self.target = Some(Target {
            width: w,
            height: h,
            msaa,
            resolve,
            resolve_texture,
            depth,
            bytes: px * (4 * SAMPLES as u64 * 2 + 4),
        });
        self.target_generation += 1;
    }

    pub fn render(&mut self, f: &FrameDesc) {
        let (w, h) = (f.width.max(1), f.height.max(1));
        self.ensure_target(w, h);
        self.stats.triangles_drawn = 0;

        let to = |m: Mat4| m.to_cols_array_2d();
        let view_dir = f.view.inverse().transform_vector3(-Vec3::Z).normalize();
        let right = f.view.inverse().transform_vector3(Vec3::X).normalize();
        let light = (-view_dir + Vec3::Z * 0.6 + right * 0.35).normalize();
        let cam = CameraUniform {
            view_proj: to(f.proj * f.view),
            view: to(f.view),
            proj: to(f.proj),
            eye: [f.eye.x, f.eye.y, f.eye.z, 1.0],
            viewport: [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32],
            light: [light.x, light.y, light.z, 1.0],
            params: [
                f.orthographic as u32 as f32,
                (f.view_distance * 6.0).clamp(30.0, 3000.0),
                f.view_distance,
                0.0,
            ],
        };
        self.queue.write_buffer(&self.camera_buf, 0, bytemuck::bytes_of(&cam));

        // Object uniforms: one slot per item, plus one for the edit overlay.
        let count = f.items.len() as u64 + 1;
        if count > self.object_capacity {
            let cap = count.next_power_of_two();
            let (b, g) = Self::make_object_buffer(&self.device, &self.object_bgl, cap);
            self.object_buf = b;
            self.object_bg = g;
            self.object_capacity = cap;
        }
        let wire_mode = matches!(f.shading, ShadingMode::Wireframe | ShadingMode::SolidWire);
        let mut data = vec![0u8; (count * OBJECT_STRIDE) as usize];
        let alpha = if f.xray { 0.35 } else { 1.0 };
        // Wireframe lines must contrast with the background, light or dark.
        let light_bg = (f.clear[0] + f.clear[1] + f.clear[2]) / 3.0 > 0.5;
        for (i, it) in f.items.iter().enumerate() {
            let wire = if it.selected {
                if it.active { SELECT_ACTIVE } else { SELECT_OTHER }
            } else if f.shading == ShadingMode::Wireframe {
                if light_bg { [0.22, 0.23, 0.27, 0.9] } else { [0.75, 0.75, 0.78, 0.9] }
            } else {
                [0.05, 0.05, 0.06, 0.55]
            };
            let u = ObjectUniform {
                model: to(it.model),
                color: it.color,
                params: [it.smooth as u32 as f32, it.metallic, it.roughness, (f.shading == ShadingMode::Material) as u32 as f32],
                wire_color: wire,
                sel_color: SELECT_ELEMENT,
                // w: winding sign; a mirrored copy (negative determinant)
                // turns its outward faces into back faces.
                extra: [if it.selected { 1.3 } else { 0.9 }, 3.0, alpha, if it.model.determinant() < 0.0 { -1.0 } else { 1.0 }],
            };
            let o = i * OBJECT_STRIDE as usize;
            data[o..o + std::mem::size_of::<ObjectUniform>()].copy_from_slice(bytemuck::bytes_of(&u));
        }
        if let Some(e) = &f.edit {
            let u = ObjectUniform {
                model: to(e.model),
                color: [0.0; 4],
                params: [0.0; 4],
                wire_color: [0.02, 0.02, 0.03, 0.85],
                sel_color: SELECT_ELEMENT,
                extra: [1.1, 3.2, 1.0, 0.0],
            };
            let o = f.items.len() * OBJECT_STRIDE as usize;
            data[o..o + std::mem::size_of::<ObjectUniform>()].copy_from_slice(bytemuck::bytes_of(&u));
        }
        self.queue.write_buffer(&self.object_buf, 0, &data);
        for r in f.references {
            if let Some(g) = self.references.get(&r.key) {
                let u = RefUniform { model: to(r.model), tint: [r.opacity.clamp(0.0, 1.0), 0.0, 0.0, 0.0] };
                self.queue.write_buffer(&g.params, 0, bytemuck::bytes_of(&u));
            }
        }

        let target = self.target.as_ref().unwrap();
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("viewport") });
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewport"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.msaa,
                    depth_slice: None,
                    resolve_target: Some(&target.resolve),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: f.clear[0], g: f.clear[1], b: f.clear[2], a: 1.0 }),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_bind_group(0, &self.camera_bg, &[]);

            // 1. Surfaces.
            if f.shading != ShadingMode::Wireframe {
                rp.set_pipeline(if f.xray { &self.solid_xray } else { &self.solid });
                for (i, it) in f.items.iter().enumerate() {
                    let Some(g) = self.meshes.get(&it.mesh) else { continue };
                    if g.index_count == 0 {
                        continue;
                    }
                    rp.set_bind_group(1, &self.object_bg, &[(i as u64 * OBJECT_STRIDE) as u32]);
                    rp.set_vertex_buffer(0, g.positions.slice(..));
                    let nb = if it.smooth { g.normals.as_ref().unwrap_or(&g.positions) } else { &g.positions };
                    rp.set_vertex_buffer(1, nb.slice(..));
                    rp.set_index_buffer(g.indices.slice(..), wgpu::IndexFormat::Uint32);
                    rp.draw_indexed(0..g.index_count, 0, 0..1);
                    self.stats.triangles_drawn += g.index_count as u64 / 3;
                }
            }

            // 2. Ground grid.
            if f.show_grid {
                rp.set_pipeline(&self.grid);
                rp.set_bind_group(1, &self.object_bg, &[0]);
                rp.draw(0..6, 0..1);
            }

            // 2b. Reference images (depth tested; on-top ones come later).
            self.draw_references(&mut rp, f, false);

            // 3. Object wires (wireframe modes and object-mode selection).
            let edit_mesh = f.edit.as_ref().map(|e| e.mesh);
            rp.set_pipeline(if f.xray || f.shading == ShadingMode::Wireframe { &self.edges_xray } else { &self.edges });
            for (i, it) in f.items.iter().enumerate() {
                if !(wire_mode || it.selected) || (Some(it.mesh) == edit_mesh && it.active) {
                    continue;
                }
                let Some(g) = self.meshes.get(&it.mesh) else { continue };
                rp.set_bind_group(1, &self.object_bg, &[(i as u64 * OBJECT_STRIDE) as u32]);
                rp.set_bind_group(2, &g.bind_group, &[]);
                rp.draw(0..6, 0..g.edge_count);
            }

            // 3b. Reference images drawn over the model.
            self.draw_references(&mut rp, f, true);

            // 4. Edit overlay.
            if let Some(e) = &f.edit {
                if let Some(g) = self.meshes.get(&e.mesh) {
                    let off = (f.items.len() as u64 * OBJECT_STRIDE) as u32;
                    rp.set_bind_group(1, &self.object_bg, &[off]);
                    rp.set_bind_group(2, &g.bind_group, &[]);
                    if e.show_faces && g.index_count > 0 {
                        rp.set_pipeline(&self.faces);
                        rp.draw(0..g.index_count, 0..1);
                    }
                    let through = f.xray || e.on_top;
                    rp.set_pipeline(if through { &self.edges_xray } else { &self.edges });
                    rp.draw(0..6, 0..g.edge_count);
                    if e.show_vertices {
                        rp.set_pipeline(if through { &self.points_xray } else { &self.points });
                        rp.draw(0..6, 0..g.vertex_count);
                    }
                }
            }
        }
        self.queue.submit([enc.finish()]);
    }

    fn draw_references(&self, rp: &mut wgpu::RenderPass<'_>, f: &FrameDesc, on_top: bool) {
        let mut set = false;
        for r in f.references.iter().filter(|r| r.on_top == on_top && r.opacity > 0.0) {
            let Some(g) = self.references.get(&r.key) else { continue };
            if !set {
                rp.set_pipeline(if on_top { &self.reference_top } else { &self.reference });
                rp.set_bind_group(1, &self.object_bg, &[0]);
                set = true;
            }
            rp.set_bind_group(2, &g.bind_group, &[]);
            rp.draw(0..6, 0..1);
        }
    }

    /// Reset per-frame counters (call once per frame before syncing).
    pub fn begin_frame(&mut self) {
        self.stats.uploads_this_frame = 0;
    }
}

#[allow(dead_code)]
fn _assert_sizes() {
    const _: () = assert!(std::mem::size_of::<ObjectUniform>() as u64 <= OBJECT_STRIDE);
}

/// 2x box filter (with edge clamping for odd sizes) for the mip chain.
fn downsample(src: &[u8], w: u32, h: u32, nw: u32, nh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        for x in 0..nw {
            let (x0, y0) = ((x * 2).min(w - 1), (y * 2).min(h - 1));
            let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
            for c in 0..4 {
                let px = |xx: u32, yy: u32| src[((yy * w + xx) * 4 + c) as usize] as u32;
                let v = (px(x0, y0) + px(x1, y0) + px(x0, y1) + px(x1, y1) + 2) / 4;
                out[((y * nw + x) * 4 + c) as usize] = v as u8;
            }
        }
    }
    out
}
