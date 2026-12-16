# Memory budget

System RAM and GPU VRAM are tracked separately and never added together.

## Measured kernel memory (release, `.\nodrix.ps1 bench`)

| Mesh | Verts | Faces | Positions | Half-edges | Faces | Anchors | Flags | **Total** | Build peak |
|---|---|---|---|---|---|---|---|---|---|
| Grid 10K | 10K | 9.8K | 117 KB | 464 KB | 38 KB | 39 KB | 10 KB | **668 KB** | 1.4 MB |
| Grid 250K | 250K | 249K | 2.9 MB | 11.4 MB | 0.97 MB | 0.98 MB | 0.24 MB | **16.4 MB** | 38 MB |
| Grid 1M | 1M | 998K | 11.4 MB | 45.7 MB | 3.8 MB | 3.8 MB | 0.98 MB | **65.8 MB** | 154 MB |

The design brief estimated 66 MB for a 1M-vertex quad mesh; the measured figure is 65.8 MB.
Sizes are capacity based (over-allocation counts).

Measured process RSS for the headless benchmark after the 1M-vertex run is 78 MB. The desktop
app with the default cube is about 220 MB RSS; nearly all of that is the GPU driver and window
system, while Nodrix's own heap is about 3.6 MB. Measurements were taken on the development machine
with one run each, not on a defined reference machine.

## Latency (same runs, single thread)

| Op | 250K verts | 1M verts | Target |
|---|---|---|---|
| Move 1% of vertices | 0.13 ms | 0.11 ms | < 16 ms ✓ |
| Undo move | < 0.01 ms | 0.01 ms | < 50 ms ✓ |
| Extrude 1% of faces | 35 ms | 188 ms | < 100 ms (✓ / ✗) |
| Undo extrude | 32 ms | 175 ms | < 50 ms (✓ / ✗) |
| Validate | 3 ms | 16 ms | — |
| Triangulate | 5 ms | 23 ms | — |

The two misses at 1M come from the O(F) patch application (see geometry-kernel.md). The undo
record itself is small (1.2 MB). Local patch application is the Phase 4 fix.

## Undo records

| Edit | Record |
|---|---|
| Move 10K vertices of a 1M mesh | 273 KB (indices + old + new positions) |
| Extrude 10K faces of a 1M mesh | 1.2 MB |
| Extrude 98 faces of a 10K mesh | 17.5 KB |

## Profiles

| Profile | Undo budget | Undo steps | Scratch kept | Smooth-normal cache |
|---|---|---|---|---|
| Economy | 32 MB | 64 | 4 MB | dropped after upload |
| Balanced (default) | 90 MB | 256 | 32 MB | kept |
| Performance | 512 MB | 1024 | 256 MB | kept |

## Techniques in use

Lazy attributes · copy-on-write duplicates · linked instancing (shared GPU buffers too) ·
dirty-range uploads · bitset selection (1 bit per element, also on the GPU) · byte-budgeted undo ·
tombstoned undo memory (a deleted object's mesh lives in its undo command and is freed on
eviction) · capacity-based accounting · release of oversized triangulation scratch buffers ·
the standard allocator, wrapped only for counting.

## GPU

A flat-shaded mesh on the GPU costs 12 B/vertex of positions plus 12 B/triangle of indices,
4 B/triangle for the face map, 8 B/edge, and 1 bit per element for selection. Smooth normals add
12 B/vertex only when enabled. The 4x MSAA viewport target is about 28 MB at 1400×900.
