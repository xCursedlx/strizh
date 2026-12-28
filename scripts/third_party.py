"""Собирает assets/THIRD-PARTY.txt: лицензии всех библиотек, которые попадают в Strizh.exe.
Запуск из корня проекта: python scripts/third_party.py"""
import glob, hashlib, json, os, subprocess

meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc"]))
pk = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
seen, todo = set(), [meta["resolve"]["root"]]
while todo:
    i = todo.pop()
    if i in seen:
        continue
    seen.add(i)
    for d in nodes[i]["deps"]:
        if any(k["kind"] is None for k in d["dep_kinds"]):
            todo.append(d["pkg"])
seen.discard(meta["resolve"]["root"])
libs = sorted((pk[i] for i in seen), key=lambda p: p["name"])
texts, bare = {}, []
for p in libs:
    home = os.path.dirname(p["manifest_path"])
    files = sorted(f for f in glob.glob(home + "/*") if os.path.isfile(f)
                   and os.path.basename(f).upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT")))
    name = f'{p["name"]} {p["version"]}'
    if not files:
        bare.append(name)
    for f in files:
        t = open(f, encoding="utf-8", errors="replace").read().strip()
        texts.setdefault(hashlib.sha256(" ".join(t.split()).encode()).hexdigest(), [t, []])[1].append(name)
out = ["Стриж использует открытые библиотеки. Спасибо их авторам.", ""]
out += [f'{p["name"]} {p["version"]} — {p["license"] or "см. ниже"} — {p["repository"] or ""}'.rstrip(" —") for p in libs]
for t, names in texts.values():
    out += ["", "=" * 78, ", ".join(sorted(set(names))), "-" * 78, t]
open("assets/THIRD-PARTY.txt", "w", encoding="utf-8-sig", newline="\r\n").write("\n".join(out) + "\n")
print(len(libs), "библиотек,", len(texts), "текстов, без файла лицензии:", len(bare))
