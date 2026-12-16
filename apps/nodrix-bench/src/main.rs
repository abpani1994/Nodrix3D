//! Headless Nodrix benchmarks: geometry kernel only, no UI, no GPU.
//!
//! `cargo run --release -p nodrix-bench [-- --large]`
//!
//! Reports build/validate/triangulate/extrude/undo latency, topology memory
//! (capacity based), undo patch size and process RSS for standard scenes.

use nodrix_core::math::Vec3;
use nodrix_geometry::{primitives, triangulate, Mesh};
use nodrix_memory::{fmt_bytes, heap_stats, process_memory, CountingAllocator};
use nodrix_operations::{extrude, inset, subdivide, PositionDelta};
use std::time::Instant;

#[global_allocator]
static ALLOC: CountingAllocator = CountingAllocator;

fn ms(t: Instant) -> String {
    format!("{:>9.2} ms", t.elapsed().as_secs_f64() * 1000.0)
}

fn bench(name: &str, make: impl FnOnce() -> Mesh) {
    println!("\n== {name}");
    nodrix_memory::reset_peak();
    let h0 = heap_stats().current_bytes;
    let t = Instant::now();
    let mut mesh = make();
    println!("  build              {}", ms(t));
    let m = mesh.memory();
    println!(
        "  verts {} · edges {} · faces {} · tris {}",
        mesh.vertex_count(),
        mesh.edge_count(),
        mesh.face_count(),
        mesh.triangle_count()
    );
    println!(
        "  memory             positions {} · half-edges {} · faces {} · anchors {} · flags {} = {}",
        fmt_bytes(m.positions),
        fmt_bytes(m.halfedges),
        fmt_bytes(m.faces),
        fmt_bytes(m.vertex_anchors),
        fmt_bytes(m.vertex_flags),
        fmt_bytes(m.total())
    );
    println!("  build peak heap    {}", fmt_bytes(heap_stats().peak_bytes.saturating_sub(h0)));

    let t = Instant::now();
    let r = mesh.validate().expect("valid");
    println!("  validate           {}   (euler {}, boundary loops {})", ms(t), r.topology.euler_characteristic, r.topology.boundary_loops);

    let t = Instant::now();
    let tri = triangulate::triangulate(&mesh);
    println!("  triangulate        {}   ({} index bytes)", ms(t), fmt_bytes(tri.indices.len() * 4));
    drop(tri);

    // Move 1% of vertices: delta-only undo record.
    let n = (mesh.vertex_count() / 100).max(1);
    let idx: Vec<u32> = (0..n as u32).collect();
    let t = Instant::now();
    let mut d = PositionDelta::capture(&mesh, idx);
    d.map_from_old(&mut mesh, |p| p + Vec3::Z);
    d.record_new(&mesh);
    println!("  move {n:>7} verts  {}   (undo record {})", ms(t), fmt_bytes(d.size_bytes()));
    let t = Instant::now();
    d.apply_old(&mut mesh);
    println!("  undo move          {}", ms(t));

    // Extrude a block of faces.
    let k = (mesh.face_count() / 100).clamp(1, 10_000) as u32;
    let faces: Vec<u32> = (0..k).collect();
    let t = Instant::now();
    let mut res = extrude::extrude_faces(&mut mesh, &faces).expect("extrude");
    let drv = res.driver.take().unwrap();
    drv.apply(&mut mesh, 0.5);
    drv.fold_into(&mut res.patch, 0.5);
    println!("  extrude {k:>6} faces {}  (undo patch {})", ms(t), fmt_bytes(res.patch.size_bytes()));
    let t = Instant::now();
    mesh.revert_patch(&res.patch).expect("undo");
    println!("  undo extrude       {}", ms(t));
    let t = Instant::now();
    mesh.apply_patch(&res.patch).expect("redo");
    println!("  redo extrude       {}", ms(t));
    mesh.revert_patch(&res.patch).unwrap();

    let t = Instant::now();
    let r = inset::inset_faces(&mut mesh, &faces).expect("inset");
    r.driver.unwrap().apply(&mut mesh, 0.01);
    println!("  inset  {k:>6} faces {}", ms(t));

    if mesh.face_count() < 300_000 {
        let t = Instant::now();
        subdivide::catmull_clark(&mut mesh).expect("subdivide");
        println!("  catmull-clark      {}   (-> {} faces)", ms(t), mesh.face_count());
    }
    if let Some(p) = process_memory() {
        println!("  process RSS        {}", fmt_bytes(p.resident_bytes));
    }
}

fn main() {
    let large = std::env::args().any(|a| a == "--large");
    println!("Nodrix geometry benchmark (single thread, {} build)", if cfg!(debug_assertions) { "DEBUG" } else { "release" });
    if let Some(p) = process_memory() {
        println!("baseline RSS {}", fmt_bytes(p.resident_bytes));
    }
    bench("small: grid 10K vertices", || primitives::grid(99, 99, 10.0));
    bench("irregular: UV sphere ~20K vertices (poles, triangles)", || primitives::uv_sphere(200, 100, 1.0));
    bench("medium: grid 250K vertices", || primitives::grid(499, 499, 10.0));
    bench("large: grid 1M vertices", || primitives::grid(999, 999, 10.0));
    if large {
        bench("stress: grid 5M vertices", || primitives::grid(2235, 2235, 10.0));
    }
}
