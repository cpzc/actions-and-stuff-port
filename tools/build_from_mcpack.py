"""Build the mod in one step from your own Actions & Stuff .mcpack.

    python -I tools/build_from_mcpack.py <pack.mcpack | pack.zip | pack folder> [--subpack SP2] [--game 26.4.1]

What it does:
  1. Unpacks the .mcpack (it is a zip) into build-work/pack/ and finds the resource pack in it.
  2. Picks a subpack: --subpack, or else the last one the pack lists (A&S: "Full Experience").
  3. Gets the Java item textures and sound names the bundlers need: from a local Horizon
     install if there is one, else straight from Mojang's servers for --game (default: the
     game version in horizon-mod/horizon-mod.toml). Without them the build still works, with
     fewer item outlines and fewer vanilla sounds.
  4. Runs bundle_pack.py, bundle_sounds.py and package_mod.py.

The result is dist/actions_and_stuff-<version>.hmod. The GitHub workflow
.github/workflows/build-mod.yml runs this same script.
"""
import argparse
import glob
import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import urllib.request
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TOOLS = os.path.join(ROOT, "tools")
WORK = os.path.join(ROOT, "build-work")
MANIFEST_URL = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json"
UA = {"User-Agent": "actions-and-stuff-port-build"}


def step(msg):
    print(f"\n== {msg}", flush=True)


def fail(msg):
    # `::error::` shows up as a red box on the GitHub run page; it is harmless elsewhere.
    print(f"::error::{msg}" if os.environ.get("GITHUB_ACTIONS") else f"error: {msg}", flush=True)
    sys.exit(1)


def safe_extract(zf, dest):
    root = os.path.realpath(dest)
    for info in zf.infolist():
        name = info.filename.replace("\\", "/")
        target = os.path.realpath(os.path.join(root, name))
        if target != root and not target.startswith(root + os.sep):
            fail(f"the pack contains a path outside itself: {info.filename}")
        if name.endswith("/"):
            os.makedirs(target, exist_ok=True)
            continue
        os.makedirs(os.path.dirname(target), exist_ok=True)
        with zf.open(info) as src, open(target, "wb") as out:
            shutil.copyfileobj(src, out)


def read_manifest(path):
    with open(path, "rb") as f:
        text = f.read().decode("utf-8-sig", errors="replace")
    text = "\n".join(l for l in text.splitlines() if not l.lstrip().startswith("//"))
    return json.loads(text)


def find_resource_pack(base):
    """The shallowest folder under base whose manifest.json has a `resources` module."""
    found = []
    for dp, dirs, names in os.walk(base):
        if os.sep + "subpacks" in dp[len(base):]:
            continue
        if "manifest.json" in names:
            try:
                m = read_manifest(os.path.join(dp, "manifest.json"))
            except Exception:
                continue
            if any(mod.get("type") == "resources" for mod in m.get("modules", [])):
                found.append((dp.count(os.sep), dp, m))
    found.sort(key=lambda t: t[0])
    return (found[0][1], found[0][2]) if found else (None, None)


def unpack(src):
    step(f"Unpacking {os.path.basename(src)}")
    dest = os.path.join(WORK, "pack")
    if os.path.isdir(src):
        return src
    if not zipfile.is_zipfile(src):
        fail(f"{src} is not a .mcpack/.zip file (or it is damaged)")
    shutil.rmtree(dest, ignore_errors=True)
    os.makedirs(dest)
    with zipfile.ZipFile(src) as zf:
        safe_extract(zf, dest)
    # A .mcaddon (or a zip of the download) can hold the .mcpack inside it.
    if find_resource_pack(dest)[0] is None:
        for inner in sorted(p for ext in ("mcpack", "zip")
                            for p in glob.glob(os.path.join(glob.escape(dest), "**", "*." + ext), recursive=True)):
            if not zipfile.is_zipfile(inner):
                continue
            with zipfile.ZipFile(inner) as zf:
                safe_extract(zf, os.path.join(dest, os.path.splitext(os.path.basename(inner))[0]))
    return dest


# Which packs are Actions & Stuff: tools/pack_rules.json, shared with the build page.
# The resources module UUID stays the same when people re-upload the pack; the header UUID
# does not (re-uploads of 1.13 have a new one), so it is never checked. A&S 1.13 has 1,642
# attachables and 128 client entities; a pack with far fewer is a cut-down copy, or a
# different pack, that would build into a mod with nothing in it.
with open(os.path.join(TOOLS, "pack_rules.json"), encoding="utf-8") as _f:
    RULES = json.load(_f)
ANS_MODULE_UUIDS = {u.lower() for u in RULES["module_uuids"]}
TESTED_VERSIONS = RULES["tested_versions"]  # manifest version -> A&S release tested with this port
MIN_FILES = RULES["min_files"]


def check_pack(pack, manifest):
    """Stops the build unless the pack is Actions & Stuff. Returns its version."""
    header = manifest.get("header", {})
    meta = manifest.get("metadata", {}).get("authors", [])
    authors = " ".join(meta) if isinstance(meta, list) else str(meta)
    version = header.get("version")
    version = ".".join(map(str, version)) if isinstance(version, list) else str(version)
    print(f"pack: {pack}\nversion {version}, by {authors or 'unknown'}")

    modules = {str(m.get("uuid", "")).lower() for m in manifest.get("modules", [])}
    by_uuid = bool(modules & ANS_MODULE_UUIDS)
    by_signature = (RULES["author_word"] in authors.lower()
                    and os.path.isdir(os.path.join(pack, *RULES["signature_folder"].split("/"))))
    if not (by_uuid or by_signature):
        fail("this isn't Actions & Stuff. Choose the Actions & Stuff .mcpack from Oreville Studios.")

    def count(folder):
        n = 0
        for base in [pack] + glob.glob(os.path.join(pack, "subpacks", "*")):
            for _, _, files in os.walk(os.path.join(base, folder)):
                n += sum(f.endswith(".json") for f in files)
        return n
    for folder, least in MIN_FILES.items():
        if count(folder) < least:
            fail(f"this copy of Actions & Stuff is incomplete (too few files in '{folder}'). "
                 "Download the full pack again.")

    release = TESTED_VERSIONS.get(version)
    if release:
        print(f"pack-check: tested: Actions & Stuff {release} ({version})")
    else:
        tested = ", ".join(f"{r} ({v})" for v, r in TESTED_VERSIONS.items())
        print(f"pack-check: untested: Actions & Stuff {version}")
        print(f"warning: this port was tested with Actions & Stuff {tested}; your version {version} "
              "has not been tested, so some things may look wrong or be missing.")
    return version


IN_BROWSER = sys.platform == "emscripten"  # the web page runs this script in Pyodide


def fetch(url, sha1=None):
    if IN_BROWSER:
        # No sockets in the browser: a synchronous XHR (allowed in the page's web worker).
        from js import Uint8Array, XMLHttpRequest
        req = XMLHttpRequest.new()
        req.open("GET", url, False)
        req.responseType = "arraybuffer"
        req.send(None)
        if req.status != 200:
            fail(f"download from {url} failed (HTTP {req.status})")
        data = bytes(Uint8Array.new(req.response).to_py())
    else:
        with urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=120) as r:
            data = r.read()
    if sha1 and hashlib.sha1(data).hexdigest() != sha1:
        fail(f"download from {url} does not match its checksum")
    return data


def local_java_assets():
    """Item textures and sounds of a local Horizon install, newest first."""
    appdata = os.environ.get("APPDATA")
    if not appdata:
        return None, None
    base = os.path.join(appdata, "horizon-launcher", "versions", "*", ".local", "horizon-client", "*",
                        "assets", "minecraft")
    items = sorted(glob.glob(os.path.join(base, "textures", "item")), reverse=True)
    sounds = sorted(glob.glob(os.path.join(base, "sounds")), reverse=True)
    return (items[0] if items else None), (sounds[0] if sounds else None)


def mojang_java_assets(game):
    """Item textures (and item definitions) from the client jar, and the names of the game's
    sounds from its asset index as empty placeholder files: the sound bundler only needs
    to know which sounds exist."""
    out = os.path.join(WORK, "java", "assets", "minecraft")
    items_dir, sounds_dir = os.path.join(out, "textures", "item"), os.path.join(WORK, "java", "sounds")
    if (os.path.isdir(items_dir) and os.path.isdir(sounds_dir)
            and os.path.isfile(os.path.join(out, "textures", "entity", "trident", "trident.png"))):
        return items_dir, sounds_dir
    versions = json.loads(fetch(MANIFEST_URL))["versions"]
    entry = next((v for v in versions if v["id"] == game), None)
    if not entry:
        print(f"warning: Mojang has no game version '{game}'; building without Java item textures and sounds")
        return None, None
    meta = json.loads(fetch(entry["url"], entry.get("sha1")))
    client = meta["downloads"]["client"]
    print(f"downloading the {game} client from Mojang ({client['size'] / 1048576:.0f} MiB)", flush=True)
    jar = zipfile.ZipFile(io.BytesIO(fetch(client["url"], client["sha1"])))
    n = 0
    for name in jar.namelist():
        for prefix, ext in (("assets/minecraft/textures/item/", ".png"), ("assets/minecraft/items/", ".json"),
                            # What `lone_draws` in bundle_pack.py changes.
                            ("assets/minecraft/models/item/trident", ".json"),
                            ("assets/minecraft/models/item/pointed_dripstone", ".json"),
                            ("assets/minecraft/textures/entity/trident/", ".png"),
                            ("assets/minecraft/textures/entity/wither/", ".png")):
            rest = name[len(prefix):]
            if name.startswith(prefix) and name.endswith(ext) and "/" not in rest and rest:
                dst = os.path.join(out, *name[len("assets/minecraft/"):].split("/"))
                os.makedirs(os.path.dirname(dst), exist_ok=True)
                with open(dst, "wb") as f:
                    f.write(jar.read(name))
                n += 1
    idx = meta["assetIndex"]
    objects = json.loads(fetch(idx["url"], idx["sha1"]))["objects"]
    s = 0
    for key in objects:
        if key.startswith("minecraft/sounds/") and key.endswith(".ogg"):
            rel = key[len("minecraft/sounds/"):]
            if ".." in rel.split("/"):
                continue
            dst = os.path.join(sounds_dir, *rel.split("/"))
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            open(dst, "wb").close()
            s += 1
    print(f"{n} item files, {s} sound names")
    return items_dir, sounds_dir


def run(script, *args):
    print("$ python " + " ".join([script, *args]), flush=True)
    path = os.path.join(TOOLS, script)
    if IN_BROWSER:
        # No processes in the browser: run the script in this interpreter.
        import runpy
        saved, cwd = sys.argv, os.getcwd()
        sys.argv, code = [path, *args], 0
        os.chdir(ROOT)
        try:
            runpy.run_path(path, run_name="__main__")
        except SystemExit as e:
            code = e.code if isinstance(e.code, int) else (1 if e.code else 0)
        finally:
            sys.argv = saved
            os.chdir(cwd)
            sys.stdout.flush()
    else:
        code = subprocess.run([sys.executable, "-I", path, *args], cwd=ROOT).returncode
    if code:
        fail(f"{script} failed (exit code {code})")


def main():
    default_game = re.search(r'^game\s*=\s*"([^"]+)"',
                             open(os.path.join(ROOT, "horizon-mod", "horizon-mod.toml")).read(), re.M)
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("pack", help="your Actions & Stuff .mcpack (or a .zip of it, or an unpacked folder)")
    ap.add_argument("--subpack", default="", help="subpack folder, e.g. SP2; default: the pack's last one")
    ap.add_argument("--game", default=default_game.group(1) if default_game else "26.4.1",
                    help="Minecraft Java version for the item textures and sounds")
    ap.add_argument("--no-download", action="store_true", help="never download from Mojang")
    ap.add_argument("--check-only", action="store_true", help="only check that the pack is Actions & Stuff")
    a = ap.parse_args()
    if not os.path.exists(a.pack):
        fail(f"{a.pack} not found")
    os.makedirs(WORK, exist_ok=True)

    pack, manifest = find_resource_pack(unpack(os.path.abspath(a.pack)))
    if not pack:
        fail("no resource pack found in that file (no manifest.json with a 'resources' module)")
    version = check_pack(pack, manifest)
    if a.check_only:
        return

    subs = [s.get("folder_name") for s in manifest.get("subpacks", []) if s.get("folder_name")]
    subpack = a.subpack or (subs[-1] if subs else "")
    if subpack and not os.path.isdir(os.path.join(pack, "subpacks", subpack)):
        fail(f"subpack '{subpack}' is not in this pack; it has: {', '.join(subs) or 'none'}")
    names = {s.get("folder_name"): re.sub(r"§.", "", s.get("name", "")) for s in manifest.get("subpacks", [])}
    print(f"subpack: {subpack or 'none'}" + (f" ({names.get(subpack)})" if names.get(subpack) else ""))

    step("Getting Java item textures and sound names")
    items, sounds = local_java_assets()
    if items and sounds:
        print(f"using the local Horizon install: {os.path.dirname(os.path.dirname(items))}")
    elif not a.no_download:
        items, sounds = mojang_java_assets(a.game)

    step("Bundling models, animations and textures")
    run("bundle_pack.py", pack, subpack, os.path.join(ROOT, "horizon-mod"), pack, *([items] if items else []))
    step("Bundling sounds")
    run("bundle_sounds.py", pack, sounds or os.path.join(WORK, "no-java-sounds"))
    step("Packaging the mod")
    run("package_mod.py")

    hmods = glob.glob(os.path.join(ROOT, "dist", "*.hmod"))
    if not hmods:
        fail("packaging finished but no .hmod was written")
    print(f"\nDone: {hmods[0]}")
    out = os.environ.get("GITHUB_OUTPUT")
    if out:
        with open(out, "a") as f:
            f.write(f"hmod={hmods[0]}\nsubpack={subpack}\n")


if __name__ == "__main__":
    main()
