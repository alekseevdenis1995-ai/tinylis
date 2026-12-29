"""Собирает licenses.txt: лицензии всего, что попадает в exe. Запуск: python installer/licenses.py"""
import json
import pathlib
import subprocess

root = pathlib.Path(__file__).parent.parent
packages, used = {}, set()
for platform in ("x86_64-pc-windows-msvc", "aarch64-apple-darwin"):
    command = ["cargo", "metadata", "--format-version", "1", "--filter-platform", platform]
    meta = json.loads(subprocess.run(command, cwd=root, capture_output=True, check=True, encoding="utf8").stdout)
    packages |= {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    # только то, что входит в программу: без инструментов сборки
    seen, queue = set(), [meta["resolve"]["root"]]
    while queue:
        node = queue.pop()
        if node not in seen:
            seen.add(node)
            queue += [d["pkg"] for d in nodes[node]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    used |= seen

texts = {}
names = []
for p in sorted((packages[i] for i in used), key=lambda p: p["name"]):
    if p["name"] == "tinylis":
        continue
    names.append(f'{p["name"]} {p["version"]}: {p["license"] or "см. ниже"}')
    folder = pathlib.Path(p["manifest_path"]).parent
    for f in sorted(folder.iterdir()):
        if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE")):
            texts.setdefault(f.read_text("utf8", errors="replace").strip(), []).append(p["name"])

silero = """MIT License

Copyright (c) 2020-present Silero Team

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""
texts.setdefault(silero, []).append("Silero VAD (https://github.com/snakers4/silero-vad)")

line = "\n\n" + "=" * 78 + "\n"
head = "tinylis использует TinyASR (https://github.com/dkaraush/tinyasr, изменена одна строка src/context.rs),\nSilero VAD и библиотеки Rust:\n\n"
body = line.join(f"{', '.join(sorted(set(who)))}\n\n{text}" for text, who in texts.items())
(root / "installer/licenses.txt").write_text(head + "\n".join(names) + line + body + "\n", "utf-8-sig")
print(len(names), "библиотек,", len(texts), "текстов")
