"""Writes THIRD_PARTY_LICENSES.txt from the licence files of all crates shipped in OmniTune.exe.

Run after changing dependencies:  python tools/third_party.py
"""
import json
import pathlib
import subprocess

root = pathlib.Path(__file__).resolve().parent.parent
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc"],
    cwd=root, text=True, encoding="utf-8"))
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

# Everything reachable through normal dependencies (no build or dev tools).
todo, seen = list(meta["workspace_members"]), set()
while todo:
    current = todo.pop()
    if current in seen:
        continue
    seen.add(current)
    todo += [d["pkg"] for d in nodes[current]["deps"]
             if any(k["kind"] is None for k in d["dep_kinds"])]

shipped = sorted((packages[i] for i in seen if i not in meta["workspace_members"]),
                 key=lambda p: (p["name"], p["version"]))
texts: dict[str, list[str]] = {}
lines = ["OmniTune uses the following open source components.", ""]
for p in shipped:
    label = f'{p["name"]} {p["version"]}'
    authors = ", ".join(p.get("authors") or [])
    lines.append(f'- {label}: {p.get("license") or "see licence text"}' + (f" ({authors})" if authors else ""))
    folder = pathlib.Path(p["manifest_path"]).parent
    for f in sorted(folder.rglob("*")):
        name = f.name.upper()
        if f.is_file() and (name.startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "OFL", "UFL"))
                            or name.endswith(("OFL.TXT", "UFL.TXT"))):
            text = f.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").strip()
            if label not in texts.setdefault(text, []):
                texts[text].append(label)
for text, users in sorted(texts.items(), key=lambda item: item[1]):
    lines += ["", "=" * 78, "Applies to: " + ", ".join(users), "=" * 78, "", text]
(root / "THIRD_PARTY_LICENSES.txt").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
print(f"{len(shipped)} crates, {len(texts)} licence texts")
