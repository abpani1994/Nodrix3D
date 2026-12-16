# Architecture

```
nodrix-desktop   viewport · tool cards · objects · inspector · memory card · theme
      │  command layer: every scene change is a SceneCommand in a bounded History
      ├── nodrix-scene       objects, hierarchy, shared copy-on-write meshes
      ├── nodrix-operations  extrude, inset, merge, delete, subdivide, selection, picking
      ├── nodrix-geometry    Mesh, attribute domains, transactional MeshEdit -> MeshPatch
      ├── nodrix-topology    half-edge structure, build, traversal, validation
      ├── nodrix-memory      counting allocator, RSS, profiles, scratch pools, telemetry
      ├── nodrix-io          OBJ, .nodrix
      └── nodrix-renderer    wgpu: GPU mesh cache, pipelines, offscreen target
```

## Decisions that are locked in

1. **Standalone geometry kernel.** The topology, geometry and operations crates depend only on
   `glam` and `thiserror`. `nodrix-bench` runs the whole kernel with no window and no GPU.
2. **Compact half-edge topology.** Each half-edge is 12 bytes (`origin`, `next`, `face`). The twin
   is `h ^ 1` and the edge is `h >> 1`. See [geometry-kernel.md](geometry-kernel.md).
3. **Separate editable and render meshes.** The renderer keeps a disposable GPU copy, keyed by
   mesh id and topology revision. Instances share it.
4. **Memory-budgeted operations.** Undo has a byte budget and a step limit. Operations are measured
   (latency and peak temporary heap), and profiles trade memory for caching.
5. **Native project format.** Chunked, versioned, checksummed and LZ4-compressed. Saves are atomic.

## Data flow of one edit

1. Input (e.g. `E`) reaches `NodrixApp::start_param`.
2. `extrude_faces` stages changes on a `MeshEdit`. `commit` builds and validates the new topology
   *before* it mutates anything. On error the mesh is untouched.
3. The op returns an `EditResult`: the applied `MeshPatch` plus a `VertexDriver` (`base + dir * t`).
4. While the mouse moves, only the driven positions change. The mesh records a dirty position range
   and the renderer uploads just that range.
5. On confirm, the final positions are folded into the patch. One `SceneCommand::MeshTopology`
   goes into history. Undo is `revert_patch` and redo is `apply_patch`.

## Renderer

- Flat shading derives normals from screen-space derivatives, so a flat mesh costs only
  12 B/vertex of positions plus the index buffer on the GPU. Smooth normals are allocated on demand.
- Selection is uploaded as packed bitsets (1 bit per element) and read in the overlay shaders.
  A selection change never rebuilds geometry buffers.
- Edges and vertex dots are expanded to screen-space quads in the vertex shader (pixel widths,
  near-plane clipping) from storage buffers, with no CPU-side line geometry.
- Dirty levels: camera move = one uniform; vertex drag = dirty position range; selection = bit
  buffers; topology = rebuild that mesh's buffers.

## Threading

The MVP uses a single owner per mesh on the UI thread, as the brief recommends. Autosave
serializes on the UI thread (fast and consistent) and writes on a worker thread with an atomic
rename. Parallel normals, triangulation and BVH builds are planned for Phase 4–6.
