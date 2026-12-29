"""Loads scanned models and materials from Poly Haven, which gives them to the public domain (CC0).

python3 -I fetch.py FOLDER SIZE NAME...

SIZE is the size of the pictures, such as 2k. Each asset gets a folder of its own, with its glTF file. A file that is there
with the right checksum is not loaded again.
"""

import hashlib
import json
import pathlib
import sys
import urllib.request
from concurrent.futures import ThreadPoolExecutor

HOST = "polyhaven.org"
AGENT = {"User-Agent": "scene-asset-fetch/1.0"}


def read(url):
    if not (url.startswith("https://api.polyhaven.com/") or url.startswith(f"https://dl.{HOST}/")):
        raise SystemExit(f"{url} is not an address of the library")
    with urllib.request.urlopen(urllib.request.Request(url, headers=AGENT), timeout=120) as answer:
        return answer.read()


def inside(folder, name):
    """A path in the folder. The names come from the net, so they cannot leave it."""
    path = (folder / name).resolve()
    if not path.is_relative_to(folder.resolve()):
        raise SystemExit(f"{name} is outside its folder")
    return path


def save(folder, name, entry):
    path = inside(folder, name)
    if path.exists() and hashlib.md5(path.read_bytes()).hexdigest() == entry["md5"]:
        return 0
    data = read(entry["url"])
    if hashlib.md5(data).hexdigest() != entry["md5"]:
        raise SystemExit(f"{entry['url']} came with a wrong checksum")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return len(data)


def main():
    root, wanted, names = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3:]
    for name in names:
        files = json.loads(read(f"https://api.polyhaven.com/files/{name}"))
        if "gltf" not in files:
            print(f"{name}: has no glTF")
            continue
        size = wanted if wanted in files["gltf"] else "1k"
        entry = files["gltf"][size]["gltf"]
        folder = inside(root, name)
        jobs = [(f"{name}.gltf", entry), *entry.get("include", {}).items()]
        # A material also has its heights, and one picture for what light and roughness need.
        for kind in ("Displacement", "arm") if "Displacement" in files else ():
            sizes = files.get(kind, {})
            jobs.append((f"textures/{kind.lower()}.jpg", (sizes.get(size) or sizes["1k"])["jpg"]))
        # The glTF files name only the colours of leaves, and the holes are in another picture next to them.
        for kind in files:
            if kind.lower().endswith("alpha") and size in files[kind]:
                hole = files[kind][size].get("png") or files[kind][size]["jpg"]
                jobs.append((f"textures/{hole['url'].rsplit('/', 1)[1]}", hole))
        with ThreadPoolExecutor(6) as pool:
            loaded = sum(pool.map(lambda job: save(folder, *job), jobs))
        total = sum(e["size"] for _, e in jobs)
        print(f"{name}: {total / 1e6:.0f} MB, {loaded / 1e6:.0f} MB loaded", flush=True)


if __name__ == "__main__":
    main()
