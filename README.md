# Nodrix

Nodrix is a small, fast 3D modelling app for making clean low-poly models: game props, web and
AR assets, quick mock-ups and simple product shapes. You build shapes from polygons, see the
exact export size while you work, and export GLB or OBJ for game engines, the web and other 3D
apps. An AI agent such as Claude Code or Codex can model with you while you watch.

Version 0.1, for Windows. Free and open source.

![Nodrix with a low-poly desk scene in Material Preview: the Budget card shows 2.0k triangles and a 91.5 KB GLB, and MCP is on](docs/images/nodrix.png)

More models made in Nodrix from its basic shapes, shown in its own renderer:

![A low-poly penguin, explorer and frog, each on a round stand](docs/images/characters.png)

*Characters: 9.8k triangles, a 255 KB GLB.*

| Headphones | Perfume bottle |
| --- | --- |
| ![Matte black over-ear headphones with a padded band, sliders and thick oval ear cushions](docs/images/headphones.png) | ![A wine-red perfume bottle with chamfered glass, a gold collar and a cut-gem stopper](docs/images/perfume.png) |

*Headphones and perfume bottle together: 19.2k triangles, a 469 KB GLB.*

## Why Nodrix

Nodrix is not trying to be a do-everything 3D suite. It focuses on making simple models quickly
and keeping them light.

- **Small and quick to start.** A 6.7 MB installer and one 16 MB program, with no runtimes or
  extra downloads. It opens in under a second and installs without admin rights.
- **Know your file size while you model.** The status bar always shows the exact size and
  triangle count of the GLB you would export, measured with the real exporter. Set a budget
  (Mobile, Web, PC or your own) and Nodrix shows what is over it, which objects are heaviest,
  and can bring the scene back under with one click. No more exporting to find out.
- **Model together with an AI agent.** Flip *MCP ON* and Claude Code, Codex or any MCP
  client can build and edit the model while you watch it change live in the window, and you
  can take over at any moment. Off by default, and nothing listens on the network.
- **Scriptable.** `nodrix-cli` gives project info as JSON, renders PNGs, exports and checks
  budgets without opening a window, so it fits build scripts and CI (fail the build when a
  model gets too heavy).
- **The essentials, done carefully.** Extrude, inset, loop cut, bevel, live mirror, live
  subdivision with the simple cage on top, proportional editing, reference images, and a
  light or dark look. Undo works within a fixed memory budget, saves are atomic, and autosave
  covers you if something goes wrong.
- **Export that just works.** GLB with materials, Z-up converted to Y-up so models stand
  upright in Unity, Unreal, Godot, three.js and AR viewers, plus OBJ for everything else.
- **Open source, no account.** MIT or Apache-2.0. Works offline, no sign-in, no telemetry.

**When to use something else:** Nodrix 0.1 has no UV editing, textures, sculpting,
animation, rigging or final rendering yet. For those, use a full 3D suite; Nodrix exports
GLB and OBJ that open there.

## How to use it

### Install

Get `Nodrix-Setup-<version>.exe` from the [latest release](../../releases/latest) and run it.
No admin rights are needed. Windows may warn about an unknown publisher because the
installer is not code-signed yet: choose *More info > Run anyway*.

In the installer you can add a desktop icon, open `.nodrix` files with Nodrix, and add
`nodrix-cli` to your PATH (keep this on if you want to use the command line or AI agents).
Running a newer installer updates Nodrix in place and keeps your projects and settings.

### Find your way around

The top bar holds the menus, the **Object / Edit** switch, the **MCP ON/OFF** switch, Undo /
Redo, **+ Add** and **Export**. The left column has the tools (Transform, Add, Model, View); the
right column shows your objects, the budget, and the selected object's settings, modifiers and
material. *View > Appearance* switches between light and dark. Press **F1** or the **?** button
to see every shortcut.

| Input | Action |
|---|---|
| MMB drag / Alt+LMB · Shift+MMB / RMB drag · wheel | Orbit · pan · zoom |
| F, Home · 1 / 3 / 7 (object mode) · 5 | Frame selected/all · front/right/top · orthographic |
| Tab · 1 / 2 / 3 (edit mode) | Edit mode · vertex/edge/face select |
| LMB · Shift+LMB · LMB drag (Shift add, Ctrl remove) · A / Alt+A | Select · toggle · box select · all/none |
| G / R / S, then X/Y/Z, digits, LMB/Enter, RMB/Esc | Move/rotate/scale, constrain, exact value, confirm, cancel |
| E · I · M · X/Delete | Extrude · inset · merge at centre · delete |
| Ctrl+R (wheel / PgUp PgDn: cuts) · Ctrl+B | Loop cut at the hovered edge · bevel selected edges |
| Shift+D · Alt+D | Duplicate · linked duplicate |
| Ctrl+Z · Ctrl+Shift+Z / Ctrl+Y · Ctrl+S / Ctrl+O | Undo · redo · save / open |

### Modelling

- **Start from a shape.** *+ Add* gives a cube, sphere, cylinder, torus, plane or grid. Press
  **Tab** to edit its points, edges and faces.
- **Model over a picture.** Drop a PNG or JPEG on the window (or *File > Add Reference Image*).
  It is placed on the plane of the view you are closest to (front, side or top); press 1 / 3 / 7
  and 5 for the matching flat view. Opacity, size, position and "on top" are in the *Reference
  images* card, and the picture is saved inside the `.nodrix` file.
- **Model one half.** Under *Modifiers*, the *X / Y / Z* chips mirror the object live around its
  origin. *Clip at center* keeps the middle points on the mirror plane. *Apply mirror* makes the
  copy real and joins the seam; *Symmetrize* (edit mode) replaces one side with a mirror of the
  other.
- **Smooth shapes from simple ones.** *Modifiers > Subdivision* 1, 2 or 3 (or Ctrl+0..3) smooths
  the object live while you keep editing the simple cage drawn on top. *Apply* makes it permanent.
- **Select loops.** In edit mode, Alt+click or double-click an edge to select the loop it
  belongs to (in face mode, the ring of faces).
- **Soft moves.** Press **O** (or the *Soft falloff* switch) so moving points also pulls nearby
  points along. The mouse wheel changes the radius while you move.

Nodrix autosaves in the background. If it ever closes unexpectedly, use *File > Recover Autosave*.

### Keep an eye on the file size

The status bar always shows what *Export > Everything as GLB* would write right now: the exact
file size and triangle count, with modifiers applied. It updates in the background whenever
the scene changes, so the app never waits.

The **Budget** card sets a target: *Mobile* (20k triangles, 2 MB), *Web* (100k, 8 MB),
*PC* (500k, 32 MB) or *Custom*. These are starting points; check your engine or store.
Bars turn orange near the limit and red over it, and the card lists the heaviest objects
(click one to select it). **Fit to budget** lowers live subdivision on the heaviest objects
until the scene fits, as one undo step; the shapes you edit are unchanged. The budget is saved
in the project, so it reopens with its target.

### Export

Use the **Export** button (or the File menu). Both formats include the modifiers (mirror, then
subdivision), so you get what you see.

- **GLB** (glTF 2.0): one self-contained file for game engines (Unity, Unreal, Godot), the web
  (three.js, `<model-viewer>`), AR viewers and other 3D apps, with smooth or flat shading and
  materials (colour, metallic, roughness). Models are turned to stand upright in Y-up apps.
- **OBJ**: works in most 3D apps. A `.mtl` file with the material colours is written next to it.

Neither format includes UVs or textures yet. *File > Import OBJ* brings OBJ models in.

### Model with an AI agent (MCP)

Nodrix includes a [Model Context Protocol](https://modelcontextprotocol.io) server, so an AI
agent can build and edit models with proper tools instead of writing files by hand. Every change
is saved to the project right away, so with the project open in Nodrix you watch the model take
shape and can step in at any time. When you save in the app, the agent continues from your
version.

1. Install Nodrix with the *add to PATH* option.
2. Click **MCP OFF** in the header so it says **MCP ON**. Nodrix connects itself to **Claude
   Code** and **Codex** if they are installed. The status bar says which.
3. Restart the agent, then ask for something like *"open C:\models\table.nodrix and model a
   small wooden table with a lamp on it"*.

Turning the switch off disconnects them again, and Nodrix then refuses every request, even from
an agent you set up by hand. Nothing listens on the network either way: the agent starts
`nodrix-cli mcp` itself and talks to it directly.

Other MCP clients (Cursor, Claude Desktop, ...) take this in their JSON settings, with the switch
on: `{"mcpServers": {"nodrix": {"command": "nodrix-cli", "args": ["mcp"]}}}` (or the full path,
e.g. `C:\Program Files\Nodrix\nodrix-cli.exe`). From a terminal, `nodrix-cli agents on`, `off`
and `status` do the same as the switch.

What the agent can do:

| Tool | What it does |
|---|---|
| `open_project` | open or create a `.nodrix` file |
| `get_scene` | objects with sizes and positions, materials, references, budget, exact GLB size |
| `render` | a picture from any view (front, right, top, perspective, ...) |
| `get_mesh` | an object's points and faces |
| `add_object` | cube, sphere, cylinder, torus, plane or grid, placed and sized in meters |
| `update_object` | move, rotate, scale, rename, subdivision, mirror, smoothing, material, parent |
| `duplicate_object`, `delete_object` | copy (optionally linked) or remove |
| `set_material` | create or change a material and assign it |
| `edit_mesh` | extrude, inset, bevel, move, scale or delete faces, or set points |
| `add_reference_image` | put a picture on the front, side or top plane to model over |
| `set_budget` | set the triangle and size target |
| `export` | GLB or OBJ |
| `undo` | undo the agent's last change |

### Command line

`nodrix-cli` works with projects without opening a window, for scripts and build pipelines:

    nodrix-cli info   model.nodrix [--json]          objects, sizes, materials, budget, export size
    nodrix-cli render model.nodrix -o front.png --view front
    nodrix-cli export model.nodrix -o model.glb      (or .obj; --only NAME for some objects)
    nodrix-cli check  model.nodrix                   exit code 1 when over the project's budget

`render` takes the views `persp`, `front`, `back`, `left`, `right`, `top` and `bottom`, plus
`--size 1280x960`, `--shading material|solid|edges|wire`, `--dark` and `--no-grid`. `check`
takes `--max-triangles` and `--max-mb` to override the saved budget, which makes it a simple
build check. Run `nodrix-cli help` for everything.

When another program saves the project that is open in Nodrix, the app reloads it within a
second and keeps your view. If you have unsaved changes it asks first. Turn this off under
*View > Reload when the file changes*.

## License

Nodrix is licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual
licensed as above, without any additional terms or conditions.

Building from source and how the code is organised: [docs/development.md](docs/development.md).
