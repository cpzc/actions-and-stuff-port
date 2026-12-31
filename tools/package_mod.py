"""Assemble the installable mod from its parts and zip it.

    python -I tools/package_mod.py

horizon-mod/      the mod's own source (lib.rs, manifest, Cargo.toml) and the SDK for checking
engine/src/       the animation runtime, copied into the mod as src/engine/
horizon-mod/assets/  the bundled pack (tools/bundle_pack.py writes it)

Also writes horizon-mod/src/register.rs from the bundled ans/register.json: what the mod
registers at startup, before it can read its assets.

Writes dist/actions_and_stuff/ (the folder `horizon-launcher native-build` takes) and
dist/actions_and_stuff-<version>.hmod (the same, as one file).
"""
import os
import re
import shutil
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MOD = os.path.join(ROOT, "horizon-mod")
ENGINE = os.path.join(ROOT, "engine", "src")
OUT = os.path.join(ROOT, "dist", "actions_and_stuff")
ENGINE_FILES = ["anim.rs", "controller.rs", "geo.rs", "json.rs", "pack.rs", "particle.rs", "pose.rs", "render.rs", "runner.rs", "molang"]


def sync_engine(dst):
    if os.path.isdir(dst):
        shutil.rmtree(dst)
    os.makedirs(dst)
    for name in ENGINE_FILES:
        s = os.path.join(ENGINE, name)
        (shutil.copytree if os.path.isdir(s) else shutil.copy2)(s, os.path.join(dst, name))


def write_register():
    """The bundled register.json as a Rust constant (`crate::register::DATA`)."""
    src = os.path.join(MOD, "assets", "actions_and_stuff", "ans", "register.json")
    dst = os.path.join(MOD, "src", "register.rs")
    if not os.path.isfile(src):
        if not os.path.isfile(dst):
            raise SystemExit("error: no ans/register.json: run tools/bundle_pack.py first")
        return
    with open(src, encoding="utf-8", newline="") as f:
        data = f.read()
    if '"####' in data:
        raise SystemExit("error: ans/register.json can't be put in a Rust raw string")
    with open(dst, "w", encoding="utf-8", newline="") as f:
        f.write("// Written by tools/package_mod.py from the bundled pack.\n"
                f'pub const DATA: &str = r####"{data}"####;\n')


def main():
    write_register()
    # The mod project gets the engine too, so `cargo check` there sees what the launcher builds.
    sync_engine(os.path.join(MOD, "src", "engine"))
    if os.path.isdir(OUT):
        shutil.rmtree(OUT)
    os.makedirs(OUT)
    for f in ("horizon-mod.toml", "Cargo.toml"):
        shutil.copy2(os.path.join(MOD, f), OUT)
    shutil.copytree(os.path.join(MOD, "src"), os.path.join(OUT, "src"))
    if os.path.isdir(os.path.join(MOD, "assets")):
        shutil.copytree(os.path.join(MOD, "assets"), os.path.join(OUT, "assets"))
    version = re.search(r'^version\s*=\s*"([^"]+)"', open(os.path.join(MOD, "horizon-mod.toml")).read(), re.M).group(1)
    hmod = os.path.join(ROOT, "dist", f"actions_and_stuff-{version}.hmod")
    # Written under another name first: a failed run leaves the last .hmod as it was.
    part = hmod + ".part"
    n = 0
    with zipfile.ZipFile(part, "w", zipfile.ZIP_DEFLATED) as z:
        for dp, _, names in os.walk(OUT):
            for name in sorted(names):
                full = os.path.join(dp, name)
                z.write(full, os.path.relpath(full, OUT).replace("\\", "/"))
                n += 1
    os.replace(part, hmod)
    for old in os.listdir(os.path.join(ROOT, "dist")):
        if old.endswith(".hmod") and old != os.path.basename(hmod):
            os.remove(os.path.join(ROOT, "dist", old))
    print(f"{OUT}\n{hmod}: {n} files, {os.path.getsize(hmod) / 1048576:.1f} MiB")


if __name__ == "__main__":
    main()
