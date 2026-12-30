"""Puts scanned models, plants, and ground materials of Quixel Megascans, loaded from fab.com as glTF, where bake.sh and the
scenes read them.

python3 -I unpack.py FOLDER NAME ZIP...

The asset gets a folder NAME with a file NAME.gltf in it, as the assets of fetch.py have. A ground material needs two packs: the
one with a glTF file, and the texture set, which has the heights. A folder that is there already is not changed.

The Fab Standard License does not let anyone give these files away on their own, so keep them out of the repository.
"""

import json
import pathlib
import re
import sys
import zipfile


def last(path):
    return path.replace("\\", "/").rsplit("/", 1)[-1]


def reduce(file):
    """Keeps the most detailed form of each shape, since bake.rift makes the others, and the materials of those forms."""
    for node in file["nodes"]:
        if "lod" in node.get("extras", {}):
            del node["mesh"]
    meshes = {node["mesh"] for node in file["nodes"] if "mesh" in node}
    parts = [part for i in meshes for part in file["meshes"][i]["primitives"]]
    kept = sorted({part["material"] for part in parts})
    for part in parts:
        part["material"] = kept.index(part["material"])
    file["materials"] = [file["materials"][i] for i in kept]


def pictures(file, name):
    """Gives the pictures of each material new names, and returns the old and the new ones.

    A picture of a cutout has its holes in the red part of the picture that also has the roughness (its name ends with ORT). bake.rift
    looks for the holes in a file with `_alpha_` where the colours have `_diff_`.
    """
    names = []
    # Two materials can share a picture, and each gets a file of its own.
    olds = [last(image["uri"]) for image in file["images"]]
    for i, material in enumerate(file["materials"]):
        pbr = material["pbrMetallicRoughness"]
        slots = {"diff": pbr.get("baseColorTexture"), "nor_gl": material.get("normalTexture"), "arm": pbr.get("metallicRoughnessTexture")}
        for kind, slot in slots.items():
            if slot is None:
                raise SystemExit(f"a material of {name} does not have all of its pictures")
            source = file["textures"][slot["index"]]["source"]
            old = olds[source]
            stem, end = old.rsplit(".", 1)
            # A slot gets an image and a texture of its own.
            file["images"].append({"uri": f"textures/{name}_{i}_{kind}_.{end}"})
            file["textures"].append({"source": len(file["images"]) - 1})
            slot["index"] = len(file["textures"]) - 1
            names.append((old, file["images"][-1]["uri"]))
            if stem.endswith("_ORT"):
                names.append((old, f"textures/{name}_{i}_alpha_.{end}"))
    return names


def main():
    root, name, packs = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3:]
    if not re.fullmatch(r"\w+", name) or not packs:
        raise SystemExit(__doc__)
    folder = root / name
    if folder.exists():
        print(f"{name}: is there already")
        return

    # A file in a pack is found by the last part of its name, and is written under a name made here.
    files = {}
    for pack in packs:
        archive = zipfile.ZipFile(pack)
        for entry in archive.namelist():
            files.setdefault(last(entry), (archive, entry))
    scenes = sorted((entry.count("/"), entry) for _, entry in files.values() if entry.endswith(".gltf"))
    if not scenes:
        raise SystemExit(f"{name}: no pack has a glTF file")

    def read(key):
        archive, entry = files[key]
        return archive.read(entry)

    file = json.loads(read(last(scenes[0][1])))
    reduce(file)
    writes = {new: read(old) for old, new in pictures(file, name)}
    writes[f"{name}.bin"] = read(last(file["buffers"][0]["uri"]))
    file["buffers"][0]["uri"] = f"{name}.bin"
    writes[f"{name}.gltf"] = json.dumps(file).encode()
    for key in files:
        if re.search(r"_Displacement\.jpg$", key):
            writes["textures/displacement.jpg"] = read(key)

    (folder / "textures").mkdir(parents=True)
    for path, data in writes.items():
        (folder / path).write_bytes(data)
    print(f"{name}: {sum(map(len, writes.values())) / 1e6:.0f} MB, {len(file['materials'])} materials")


if __name__ == "__main__":
    main()
