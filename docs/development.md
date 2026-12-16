# Developing Nodrix

How to build Nodrix, how the code is organised, and what is known to be missing. For using
the app, see the [README](../README.md).

## Build from source (Windows)

```powershell
.\nodrix.ps1 run        # release build + launch
.\nodrix.ps1 test       # 79 tests, including randomized edit sequences
.\nodrix.ps1 bench      # headless kernel benchmarks
.\nodrix.ps1 installer  # Windows installer: installer\Output\Nodrix-Setup-<version>.exe
```

Requirements: Rust stable. With the GNU toolchain (`x86_64-pc-windows-gnu`), MinGW's
`dlltool`/`as` are also needed (`winget install BrechtSanders.WinLibs.POSIX.UCRT`);
`nodrix.ps1` puts them on PATH. With the MSVC toolchain, plain `cargo run --release -p nodrix-desktop`
works. On macOS and Linux, `cargo run --release -p nodrix-desktop` builds as is.

## Installer

`.\nodrix.ps1 installer` builds the release exe, regenerates `installer/THIRD-PARTY-LICENSES.txt`
from the crate sources (`installer/licenses.py`), and runs Inno Setup 6
(`winget install JRSoftware.InnoSetup`) on `installer/nodrix.iss`. The result,
`installer\Output\Nodrix-Setup-<version>.exe`:

- installs per user without admin rights, or for all users if chosen in the wizard
- adds a Start menu entry and an optional desktop icon
- opens `.nodrix` files on double-click
- optionally adds the install folder to your PATH, so `nodrix-cli` works in any terminal
  (the uninstaller removes it again)
- registers an uninstaller, which also turns MCP off (disconnects Claude Code and Codex)
- updates an existing install in place (same folder and options; projects and settings are kept)
- refuses to replace a newer installed version with an older one; run it with `/ALLOWDOWNGRADE`
  to do that on purpose

The version comes from `Cargo.toml`. `nodrix.exe` needs no DLLs that Windows 10/11 doesn't already
include. Never change the installer's `AppIdGuid`: Windows uses it to recognise upgrades.

## Workspace

```
crates/nodrix-core        BitSet, bounded undo History, math re-exports
crates/nodrix-memory      counting allocator, RSS, memory profiles, scratch pools, telemetry
crates/nodrix-topology    compact half-edge topology (12-byte half-edges, implicit twins)
crates/nodrix-geometry    Mesh, attribute domains, transactional MeshEdit/MeshPatch, primitives, triangulation
crates/nodrix-operations  selection, transforms, extrude, inset, loop cut, bevel, mirror, merge, delete, subdivide, picking
crates/nodrix-scene       objects, hierarchy, copy-on-write shared meshes, undoable commands
crates/nodrix-io          OBJ, chunked .nodrix format
crates/nodrix-renderer    wgpu renderer, GPU mesh cache, WGSL in shaders/
apps/nodrix-desktop       the editor, command line (cli.rs) and MCP server (mcp.rs, agents.rs)
apps/nodrix-cli           console front end for the command line and MCP server (runs nodrix.exe)
apps/nodrix-bench         headless benchmarks (no UI, no GPU)
```

The geometry kernel (`nodrix-topology`, `nodrix-geometry`, `nodrix-operations`) has no dependency
on wgpu, egui or winit. See [architecture.md](architecture.md),
[geometry-kernel.md](geometry-kernel.md), [memory-budget.md](memory-budget.md)
and [file-format.md](file-format.md).

## MVP checklist (from the design brief, §14)

- [x] Native Rust application starts (eframe = winit + wgpu + egui)
- [x] wgpu renderer initializes (custom pipelines, offscreen 4x MSAA viewport)
- [x] Camera orbit, pan and zoom (+ ortho, view presets)
- [x] Create cube, sphere and plane (+ grid, cylinder, torus, 250K/1M benchmark grids)
- [x] Object transforms (modal G/R/S with axis constraints and numeric input, inspector)
- [x] Vertex, edge and face selection (click, toggle, box, occlusion-aware)
- [x] Extrude faces (region extrude, interactive)
- [x] Inset faces (uniform-width miter offset, interactive)
- [x] Merge (at centre, by distance) and delete (verts/edges/faces)
- [x] Loop cut (edge ring through quads, N cuts, interactive slide; stops at n-gons and boundaries)
- [x] Bevel edges (one-segment chamfer with miter corners and end caps, interactive width)
- [x] Mirror (live modifier with clipping, apply, symmetrize with plane bisect)
- [x] Reference images (front/side/top, opacity, on-top, embedded in `.nodrix`)
- [x] Undo and redo (delta-based, byte-budgeted)
- [x] Wireframe and solid modes (+ solid+edges, material preview, x-ray)
- [x] OBJ import and export (with explicit non-manifold repair report)
- [x] Memory profiler integrated
- Extras: Catmull-Clark subdivision, native `.nodrix` format with LZ4 and checksums, atomic save,
  autosave and recovery, copy-on-write and linked instancing, hierarchy, materials, smooth shading.

## Known limitations (0.1)

- **Topology commits are O(mesh).** Patches, undo data and validation are local, but applying a
  patch re-links the whole half-edge array: about 35 ms at 250K vertices and about 185 ms at 1M. Making
  it local is the main Phase 4 task; the `MeshPatch` API stays the same.
- Picking is CPU ray casting without a BVH. Box select skips occlusion on meshes over 20K faces.
- No wire edges (edges without faces), UVs or booleans yet (Phase 5).
- Bevel has one segment and works on interior edges only. Widths are measured along the
  neighbouring edges (offset mode); there are no rounded profiles yet.
- The mirror modifier reflects around the object origin in local axes. Picking in edit mode
  only reaches the real half.
- Extrude works on faces only; inset is per face (no region inset).
- The `.nodrix` format stores polygon loops, not half-edges (see the format doc for why).
