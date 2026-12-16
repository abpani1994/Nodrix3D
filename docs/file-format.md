# `.nodrix` file format, version 1

Little-endian throughout. Every field is written explicitly; Rust structs are never dumped.

```
HEADER   magic "NODRIX\0\0" (8) | version u32 | flags u32 | chunk count u32
TABLE    per chunk (40 bytes):
           tag [4] | index u32 | offset u64 | stored len u64 | raw len u64 |
           compression u8 (0 none, 1 LZ4 size-prepended) | pad [3] | crc32 u32 (of stored bytes)
CHUNKS
  META  app version string (u32 length + UTF-8)
  MATL  count u32, then per material: name, rgba f32x4, metallic f32, roughness f32
  SCEN  count u32, then per object: name, mesh index i32 (-1 none), parent index i32 (-1 none),
        translation f32x3, rotation quat f32x4 (xyzw), scale f32x3,
        flags u32 (bit0 visible, bit1 smooth, bit2 copy-on-write, bits3-5 mirror X/Y/Z,
        bit6 mirror clipping), material u32
  MESH  (index = mesh number) vertex count u32, positions f32x3 each, vertex flags u8 each,
        face count u32, face sizes u32 each, corner count u32, corners u32 each,
        has-materials u8, then face material u16 each
  REFS  (optional) count u32, then per reference image: id u32, name, plane u32 (0 front,
        1 side, 2 top), center f32x3, width f32, aspect f32, opacity f32,
        flags u32 (bit0 visible, bit1 on top, bit2 flip), byte length u64, original file bytes
  BUDG  (optional) export budget: preset u8 (1 mobile, 2 web, 3 PC, 4 custom; unknown = custom),
        max triangles u64, max GLB bytes u64. Absent when the project has no budget.
```

## Decisions

- **Loops, not half-edges.** A quad mesh stores 4 B per corner plus 4 B per face, versus 12 B per
  half-edge plus face anchors: about 2.5x smaller. Loading must validate untrusted topology anyway,
  and rebuilding while validating costs about the same as validating stored half-edges.
- **Per-chunk compression.** LZ4 is applied to chunks of 4 KB or more, only when it actually saves
  space. Zstandard is a planned option for archival saves.
- **Lazy access.** `read_table` validates the header and table bounds without touching chunk
  payloads. `read_chunk` verifies the CRC and decompresses one chunk on demand.
- **Reference images are embedded.** The original PNG/JPEG bytes are stored unchanged, so a
  project opens on another machine without its pictures. They are not re-encoded and, being
  compressed already, are not LZ4-packed. Readers that predate `REFS` skip the chunk, and they
  ignore the mirror flag bits.
- **The budget is saved with its limits, not only its preset.** If a later version changes a
  preset's numbers, old projects keep the limits they were checked against. Readers that predate
  `BUDG` skip it.
- **Shared meshes are stored once.** Linked and copy-on-write duplicates reference the same `MESH`.
- **Integrity.** Each chunk has a CRC32. Counts are bounded by the chunk size before allocating.
  The format version is checked, and parent cycles are cut on load.
- **Atomic save.** Data is written to `name.nodrix.tmp`, fsynced, then renamed over the target.
  Autosave goes to `%LOCALAPPDATA%\nodrix\autosave.nodrix` every 2 minutes when the scene has
  changed. It is removed after a successful manual save and offered under *File > Recover Autosave*
  on the next start.
