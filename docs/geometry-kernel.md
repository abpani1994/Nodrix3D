# Geometry kernel

## Representation

| Array | Element | Bytes |
|---|---|---|
| `geometry.positions` | `Vec3` per vertex | 12 |
| `geometry.flags` | `u8` per vertex (deleted bit) | 1 |
| `topology.halfedges` | `{origin, next, face}` | 12 |
| `topology.faces` | `first_halfedge` | 4 |
| `topology.vertex_halfedge` | one outgoing half-edge per vertex | 4 |
| `attributes.*` | optional, lazily allocated | — |

- Edge `e` owns half-edges `2e` and `2e+1`. `twin(h) = h ^ 1` and `edge(h) = h >> 1`.
- Boundary half-edges have `face == INVALID` and are linked into closed boundary loops, so
  traversal code never special-cases boundaries.
- `vertex_halfedge` costs 4 B/vertex beyond the brief's minimum. It makes one-ring traversal
  O(valence) instead of O(F), and it prefers a boundary half-edge so fans start at the boundary.

## Invariants

Enforced by `MeshTopology::build` and checked by `validate` (O(H)):

- every edge has at most two faces (manifold), with consistent winding,
- faces have three or more distinct corners,
- `dest(h) == origin(next(h))`, and `next` stays within one face or boundary loop,
- face loops cover exactly the half-edges that reference a face,
- vertex anchors are correct.

**Non-manifold vertices** (two fans meeting at one vertex) are *allowed* and reported. Deleting
faces creates them routinely, and every current operation handles them. Non-manifold edges are
rejected. OBJ import repairs them explicitly (flip, then skip) and reports the counts.

## Attribute domains

`AttributeDomain::{Vertex, Edge, Face, Corner}`. In 0.1: smooth normals (vertex domain, a
regenerable cache dropped on edit) and face material indices (face domain, `None` when all faces
use slot 0). Corner-domain UVs are reserved for the UV milestone.

## Stable references

Vertices are tombstoned, not removed, so indices held by undo patches stay valid.
`Mesh::compacted()` produces a dense copy for export. Faces and edges are re-indexed by edits
(faces keep their relative order: surviving faces first, then added ones), and operations return
the new indices of what they created.

## Transactions and patches

```rust
let mut edit = mesh.begin_edit();
let v = edit.add_vertex(p);
edit.remove_face(f);
edit.add_face(&[a, b, v], material);
let patch = edit.commit()?;   // validated; on Err the mesh is unchanged
mesh.revert_patch(&patch)?;   // undo
mesh.apply_patch(&patch)?;    // redo
```

A `MeshPatch` stores only removed face loops, added face loops, added vertex positions,
tombstoned vertices and moved vertices. Its size is proportional to the edit, never the mesh
(1.2 MB for extruding 10K faces of a 1M-vertex mesh).

Applying a patch currently re-links the full half-edge array from loops (O(F)). Local in-place
patching is the Phase 4 optimisation. The API above does not change.

## Operations

| Op | Notes |
|---|---|
| Region extrude | Adjacent faces form one region (no internal walls). Only region-boundary vertices are duplicated. Each connected region moves along its own normal. |
| Inset | Per face. Miter offset so each edge moves exactly `t`. Sharp corners are clamped. |
| Merge | At centre, or by distance (spatial hash). Collapsed faces are removed; non-manifold results are rejected atomically. |
| Delete | Verts, edges or faces. Vertices left loose are tombstoned. |
| Catmull-Clark | Whole mesh, standard boundary rules, n-gons become quads. |
| Picking | Möller–Trumbore ray casts; screen-space vertex/edge queries with occlusion tests. |

The randomized test (`crates/nodrix-operations/tests/random_edits.rs`) runs about 3,000 random
operations on closed, open and pole-heavy meshes. It validates every step, then undoes everything
and requires bit-identical geometry and topology.
