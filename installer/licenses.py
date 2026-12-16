"""Write THIRD-PARTY-LICENSES.txt for nodrix.exe.

Walks the dependency graph of nodrix-desktop (normal dependencies only, for the
Windows target) using `cargo metadata`, and copies each crate's license files
from its downloaded source. Crates that ship no license file get a note with
their declared SPDX expression. Run from the workspace root:

    python installer/licenses.py installer/THIRD-PARTY-LICENSES.txt
"""
import json, os, subprocess, sys

TARGET = "x86_64-pc-windows-gnu"
out_path = sys.argv[1]
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET]))
pkgs = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
workspace = set(meta["workspace_members"])
root = next(i for i in workspace if pkgs[i]["name"] == "nodrix-desktop")

seen, stack = set(), [root]
while stack:
    i = stack.pop()
    if i in seen:
        continue
    seen.add(i)
    for d in nodes[i]["deps"]:
        if any(k["kind"] is None for k in d["dep_kinds"]):  # normal deps only
            stack.append(d["pkg"])

third = sorted((pkgs[i] for i in seen if i not in workspace), key=lambda p: (p["name"], p["version"]))
by_text = {}  # license text -> list of "name version"
missing = []
for p in third:
    d = os.path.dirname(p["manifest_path"])
    files = sorted(f for f in os.listdir(d)
                   if f.upper().startswith(("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE"))
                   and os.path.isfile(os.path.join(d, f)))
    # Bundled assets (e.g. egui's fonts) keep their licenses in a subfolder.
    for sub in ("fonts", "licenses", "LICENSES"):
        sd = os.path.join(d, sub)
        if os.path.isdir(sd):
            files += sorted(os.path.join(sub, f) for f in os.listdir(sd) if f.lower().endswith(".txt"))
    label = f'{p["name"]} {p["version"]}'
    if not files:
        missing.append(f'{label}: {p.get("license") or "see crate"}')
        continue
    for f in files:
        text = open(os.path.join(d, f), encoding="utf-8", errors="replace").read().strip()
        by_text.setdefault(text, []).append(label)

with open(out_path, "w", encoding="utf-8", newline="\r\n") as o:
    o.write("Nodrix - third-party licenses\n===============================\n\n")
    o.write(f"Nodrix is built with {len(third)} open-source libraries (Rust crates).\n")
    o.write("Their licenses require these notices to be included with the program.\n")
    o.write("Identical license texts are listed once, with every crate that uses them.\n\n")
    o.write("Crates and declared licenses:\n")
    for p in third:
        o.write(f'  {p["name"]} {p["version"]}  ({p.get("license") or "see below"})\n')
    for text, users in sorted(by_text.items(), key=lambda kv: kv[1][0]):
        o.write("\n" + "-" * 78 + "\nUsed by: " + ", ".join(users) + "\n" + "-" * 78 + "\n\n")
        o.write(text + "\n")
    if missing:
        o.write("\n" + "-" * 78 + "\nCrates without a license file in their package\n" + "-" * 78 + "\n\n")
        o.write("These are distributed under the license expression shown; the standard\n")
        o.write("texts of MIT and Apache-2.0 appear above.\n\n")
        for m in missing:
            o.write(f"  {m}\n")
print(f"{len(third)} crates, {len(by_text)} distinct license texts, {len(missing)} without a file")
