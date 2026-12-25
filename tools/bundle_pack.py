"""Turn the unpacked Actions & Stuff pack into the Horizon mod's assets.

    python -I tools/bundle_pack.py <pack-extracted> <subpack> <mod-folder> <original-pack>

JSON comes from <pack-extracted> (the .brarchive files unpacked); textures come from the
original pack folder, where the images are loose files.

Writes into <mod-folder>/assets/actions_and_stuff/:
  ans/bundle_NN.json   the pack's animations, controllers, client entities, attachables and
                       models: {"files": [[path, json], ...]}, base pack first, then the
                       subpack laid over it (the engine's Pack::add_bundle_json reads them in order).
  textures/entity/...  every PNG and TGA texture (TGA converted to PNG), so a draw call
                       names one as `actions_and_stuff:entity/<path without textures/>`.
  ans/textures.json    which original texture paths exist, and each one's size.

The mod is private: the pack is the user's own copy and nothing here is published.
"""

import json
import os
import re
import shutil
import sys

from PIL import Image

FOLDERS = ["animations", "animation_controllers", "entity", "attachables", "models", "render_controllers"]
BUNDLE_LIMIT = 12 * 1024 * 1024  # each content file must stay under 16 MiB
# The draw context resolves mod sprites up to 256 px (1024 px is refused, tested in game).
# Larger textures are cut into 256 px tiles `<name>__t<x>_<y>` at full resolution: A&S item
# models sample single texels of big atlases, so scaling down would pick the wrong pixels.
MAX_SIDE = 256
# The greys of Bedrock's armour-trim key, which each trim material's palette recolours.
TRIM_KEY = (0xE0, 0xC0, 0xA0, 0x80, 0x60, 0x40, 0x20, 0x00)


def save_tiles(im, path):
    """Saves `im` as `<path>.png`, or as `<path>__t<x>_<y>.png` tiles when it is over MAX_SIDE."""
    w, h = im.size
    if max(w, h) <= MAX_SIDE:
        im.save(path + ".png", optimize=True)
        return
    for ty in range(0, h, MAX_SIDE):
        for tx in range(0, w, MAX_SIDE):
            im.crop((tx, ty, min(tx + MAX_SIDE, w), min(ty + MAX_SIDE, h))).save(
                f"{path}__t{tx // MAX_SIDE}_{ty // MAX_SIDE}.png", optimize=True)


def trim_shades(im):
    """(shade index, white mask) for each shade of the trim key a trim pattern uses, so the mod
    can tint each with its palette colour."""
    from PIL import Image, ImageChops
    r, g, b, a = im.split()
    grey = ImageChops.lighter(ImageChops.difference(r, g), ImageChops.difference(r, b)).point(lambda v: 0 if v else 255)
    grey = ImageChops.darker(grey, a.point(lambda v: 255 if v == 255 else 0))
    for k, shade in enumerate(TRIM_KEY):
        m = ImageChops.darker(grey, r.point(lambda v: 255 if v == shade else 0))
        if m.getbbox():
            yield k, Image.merge("RGBA", (m, m, m, m))


def solid_bits(im):
    """The texels the mod's cut-out draw keeps (alpha 128 up), one bit each, row by row, 4 to a
    hex digit with the first in its high bit, rows padded to whole digits. None if all are."""
    a = im.getchannel("A")
    if a.getextrema()[0] >= 128:
        return None
    from PIL import Image
    w, h = im.size
    raw = a.point(lambda v: 255 if v >= 128 else 0).convert("1", dither=Image.Dither.NONE).tobytes()
    row = (w + 7) // 8
    return "".join(raw[y * row:(y + 1) * row].hex()[:(w + 3) // 4] for y in range(h))
NS = "actions_and_stuff"


def read_json(path):
    with open(path, "rb") as f:
        text = f.read().decode("utf-8-sig")
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        # Bedrock tolerates comments; strip whole-line // comments and retry.
        lines = [l for l in text.splitlines() if not l.lstrip().startswith("//")]
        return json.loads("\n".join(lines))


def json_files(root, folder):
    base = os.path.join(root, folder)
    out = []
    for dirpath, _, names in os.walk(base):
        for n in names:
            if n.lower().endswith(".json"):
                full = os.path.join(dirpath, n)
                out.append((os.path.relpath(full, root).replace("\\", "/"), full))
    out.sort()
    return out


# Bedrock's base entity materials by how they treat texture alpha.
BASE_KINDS = {
    "entity": "opaque", "entity_emissive": "opaque", "entity_change_color": "opaque",
    "entity_static": "opaque", "entity_nocull": "opaque", "entity_flat_color_line": "opaque",
    "entity_lead_base": "opaque", "entity_dissolve_layer0": "opaque", "player_animated": "opaque",
    "entity_alphablend": "blend", "entity_alphablend_nocolorentity": "blend", "entity_beam": "blend",
    "entity_beam_additive": "blend", "entity_glint": "blend", "entity_loyalty_rope": "blend",
    "entity_alphatest": "cutout", "entity_alphatest_one_sided": "cutout",
    "entity_emissive_alpha": "emissive_alpha", "entity_emissive_alpha_one_sided": "emissive_alpha",
}


# Bedrock's own materials that glow where the texture's alpha is just above 0 (their eyes).
VANILLA_GLOW = {
    "spider", "spider_invisible", "enderman", "enderman_invisible", "phantom", "phantom_invisible",
    "magma_cube", "ender_dragon", "ender_dragon_eyes",
}


def vanilla_kind(name):
    """Kind of a material A&S does not define (Bedrock's own `spider`, `piglin`, `husk`...).
    The glowing ones: cut out at alpha 0, the low-alpha texels drawn solid and again fully lit.
    The rest are plain alpha test (a piglin's faint texels are see-through clothing)."""
    return "cutout_glow" if name in VANILLA_GLOW else "cutout"


def material_kinds(roots):
    """Each material name (`yxbnkhe`) to opaque, cutout, blend or additive, following
    `name:parent`. Additive: a material (or one it inherits) blending with `blendDst: One`,
    a glow where black adds nothing (A&S's potion shine)."""
    parent = {}
    sfunc = {}  # name -> its own frontFace stencilFunc
    additive = set()
    hidden = set()  # stencil-only passes: `DisableColorWrite`, nothing reaches the screen
    for root in roots:
        mdir = os.path.join(root, "materials")
        if not os.path.isdir(mdir):
            continue
        for n in os.listdir(mdir):
            if n.endswith(".material"):
                try:
                    d = read_json(os.path.join(mdir, n)).get("materials", {})
                except Exception:
                    continue
                for key in d:
                    name, _, par = key.partition(":")
                    if name != "version":
                        parent[name] = par or None
                        v = d[key] if isinstance(d[key], dict) else {}
                        ff = v.get("frontFace")
                        if isinstance(ff, dict) and ff.get("stencilFunc"):
                            sfunc[name] = ff["stencilFunc"]
                        if v.get("blendDst") == "One":
                            additive.add(name)
                        if "DisableColorWrite" in (v.get("+states") or []) or "DisableColorWrite" in (v.get("states") or []):
                            hidden.add(name)
                        # Stencil `NotEqual` passes draw only outside what was drawn before (A&S's
                        # outline shells round the allay, vex, copper golem...); without a stencil
                        # they cover the whole mob, so they are not drawn.
                        # Only translucent passes: A&S's emissive base (otinlx) also tests NotEqual,
                        # and everything built on it (creeper, player and golem faces) must draw.
                        st = (v.get("+states") or []) + (v.get("states") or [])
                        if "NotEqual" in json.dumps(v) and "Blending" in st:
                            hidden.add(name)

    def kind(name, depth=0):
        if name in hidden:
            return "hidden"
        if name in additive:
            return "additive"
        if name == "entity_emissive":
            return "opaque_emissive"
        # Alpha is only the dye mask here (a sheep's face is alpha 0-3, its wool 255).
        if name == "entity_alphatest_change_color":
            return "cutout_dye"
        if name in BASE_KINDS:
            return BASE_KINDS[name]
        # Bedrock's emissive-alpha materials read alpha as glow strength and hide only alpha 0:
        # A&S's enchanted golden apple is all alpha 0 or 1.
        if "emissive_alpha" in name:
            return "emissive_alpha"
        if "alphatest" in name or depth > 32:
            return "cutout"
        if "alphablend" in name or "translucent" in name:
            return "blend"
        par = parent.get(name)
        return kind(par, depth + 1) if par else "cutout"

    def stencil(name, depth=0):
        """Nearest stencil test in the chain: "w" writes (Always), "n" tests NotEqual."""
        while name and depth < 64:
            f = sfunc.get(name)
            if f == "Always":
                return "w"
            if f == "NotEqual":
                return "n"
            if f:
                return None
            name, depth = parent.get(name), depth + 1
        return None

    STENCIL.clear()
    STENCIL.update({n: st for n in parent if (st := stencil(n))})
    return {n: kind(n) for n in set(parent) | set(BASE_KINDS)}


STENCIL = {}


def main():
    pack, subpack, mod, original = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
    assets = os.path.join(mod, "assets", NS)
    ans = os.path.join(assets, "ans")
    tex_out = os.path.join(assets, "textures", "entity")
    for d in (ans, tex_out):
        if os.path.isdir(d):
            shutil.rmtree(d)
        os.makedirs(d)

    # Vanilla Bedrock files A&S relies on but does not ship (the player's humanoid geometry).
    vanilla = os.path.join(os.path.dirname(os.path.abspath(__file__)), "vanilla")
    roots = [vanilla, pack] + ([os.path.join(pack, "subpacks", subpack)] if subpack else [])
    records, errors = [], []
    for root in roots:
        for folder in FOLDERS:
            for rel, full in json_files(root, folder):
                try:
                    records.append([rel, read_json(full)])
                except Exception as e:  # keep going; report at the end
                    errors.append(f"{full}: {e}")

    # The fishing rod's own string and hook (bone kljaf81 and everything under it, hook 3g3)
    # hang from the tip while the rod is idle; A&S only hides them while cast. Java draws its
    # own line when cast, so they are dropped from every rod geometry. The line guide
    # (kljaf86f5), reel (4j2fc) and rod body stay.
    stripped = 0
    for rel, d in records:
        if not rel.startswith("models/") or not isinstance(d, dict):
            continue
        for g in d.get("minecraft:geometry", []) or []:
            bones = g.get("bones", []) if isinstance(g, dict) else []
            names = {b.get("name") for b in bones}
            if not {"kljaf81", "3g3", "7ak9af8jg5"} <= names:
                continue
            drop = {"kljaf81"}
            grew = True
            while grew:
                grew = False
                for b in bones:
                    if b.get("parent") in drop and b.get("name") not in drop:
                        drop.add(b["name"])
                        grew = True
            for b in bones:
                if b.get("name") in drop and b.pop("cubes", None):
                    stripped += 1
    print(f"rod string/hook: stripped cubes from {stripped} bones")

    bundles, cur, size = [], [], 0
    for rec in records:
        n = len(json.dumps(rec, separators=(",", ":"), ensure_ascii=False).encode())
        if cur and size + n > BUNDLE_LIMIT:
            bundles.append(cur)
            cur, size = [], 0
        cur.append(rec)
        size += n
    if cur:
        bundles.append(cur)
    for i, b in enumerate(bundles):
        with open(os.path.join(ans, f"bundle_{i:02d}.json"), "w", encoding="utf-8") as f:
            json.dump({"files": b}, f, separators=(",", ":"), ensure_ascii=False)

    # Pack settings (1.13+: `q.is_pack_setting_selected` / `_enabled`): each setting's default,
    # as the options selected (a toggle that is on selects "on").
    # The port turns on every "3D ..." toggle (3D Tools, 3D Arrows), which A&S ships off.
    # Matched by English label, since the setting names are obfuscated per release.
    labels = {}
    try:
        with open(os.path.join(original, "texts", "en_US.lang"), encoding="utf-8") as f:
            for line in f:
                key, sep, text = line.partition("=")
                if sep:
                    labels[key.strip()] = text.split("\t")[0].strip()
    except OSError:
        pass
    settings = {}
    try:
        for st in read_json(os.path.join(original, "manifest.json")).get("settings", []):
            name, kind = st.get("name"), st.get("type")
            if not name:
                continue
            if kind == "toggle" and labels.get(st.get("text", ""), "").startswith("3D "):
                settings[name] = ["on"]
            elif kind == "toggle":
                settings[name] = ["on"] if st.get("default") else []
            elif kind == "multiselect":
                settings[name] = list(st.get("defaults", []))
            elif "default" in st:
                settings[name] = [st["default"]]
    except Exception as e:
        errors.append(f"manifest settings: {e}")
    with open(os.path.join(ans, "settings.json"), "w", encoding="utf-8") as f:
        json.dump(settings, f, separators=(",", ":"), sort_keys=True)
    print(f"{len(settings)} pack settings")

    # Material kinds. Bedrock's opaque entity materials ignore texture alpha (entity_emissive
    # uses it as a glow mask, entity_change_color as a tint mask), but Java cuts out
    # low-alpha pixels, so textures drawn with them ship with full alpha.
    kinds = material_kinds(roots)
    for n in VANILLA_GLOW:
        kinds.setdefault(n, "cutout_glow")
    with open(os.path.join(ans, "materials.json"), "w", encoding="utf-8") as f:
        json.dump(kinds, f, separators=(",", ":"), sort_keys=True)
    # Stencil: "w" materials write it, "n" ones draw only where it was not written (outline
    # shells round a glow squid's body); the mod skips "n" parts of a mob that also draws a "w".
    with open(os.path.join(ans, "stencil.json"), "w", encoding="utf-8") as f:
        json.dump(STENCIL, f, separators=(",", ":"), sort_keys=True)
    tex_use = {}  # texture path -> set of kinds it is drawn with
    glow_tex = set()
    mixed_tex = set()
    additive_tex = set()
    ealpha_tex = set()
    attachable_ids = set()
    for rel, d in records:
        if not (rel.startswith("attachables/") or rel.startswith("entity/")):
            continue
        desc = next((v for k, v in d.items() if k.startswith("minecraft:")), {}) if isinstance(d, dict) else {}
        desc = desc.get("description", {}) if isinstance(desc, dict) else {}
        mats = desc.get("materials", {}) if isinstance(desc.get("materials"), dict) else {}
        dm = mats.get("default", "entity_alphatest")
        kind = kinds.get(dm) or vanilla_kind(dm)
        texs = desc.get("textures", {})
        # Textures of mobs with a glowing-alpha part anywhere (the sheep's face is on a
        # secondary emissive-alpha material) keep their low-alpha texels.
        glows = any((kinds.get(m) or vanilla_kind(m)) in ("emissive_alpha", "cutout_glow") for m in mats.values() if isinstance(m, str))
        if isinstance(texs, dict):
            for t in texs.values():
                if isinstance(t, str):
                    tex_use.setdefault(t.lower(), set()).add(kind)
                    if glows:
                        glow_tex.add(t.lower())
                    if any(kinds.get(m) == "emissive_alpha" for m in mats.values() if isinstance(m, str)):
                        ealpha_tex.add(t.lower())
                    if any(kinds.get(m) == "additive" for m in mats.values() if isinstance(m, str)):
                        additive_tex.add(t.lower())
                    if any((kinds.get(m) or vanilla_kind(m)) not in ("opaque", "opaque_emissive") for m in mats.values() if isinstance(m, str)):
                        # Some part is cut out (a torch's flame on its opaque stick): keep alpha.
                        mixed_tex.add(t.lower())
        if rel.startswith("attachables/") and isinstance(desc.get("identifier"), str):
            attachable_ids.add(desc["identifier"])

    # Textures client entities name: their see-through texels go to mob_masks.json, so a flash
    # over a skeleton's ribs does not tint the gaps. The mod draws no flashes without that file.
    entity_tex = set()
    for rel, d in records:
        if rel.startswith("entity/"):
            entity_tex.update(t.lower() for t in re.findall(r'"(textures/[^"]+)"', json.dumps(d, ensure_ascii=False)))
    mob_masks = {}

    sizes = {}
    tex_roots = [original] + ([os.path.join(original, "subpacks", subpack)] if subpack else [])
    for root in tex_roots:
        tdir = os.path.join(root, "textures")
        for dirpath, _, names in os.walk(tdir):
            for n in sorted(names):
                stem, ext = os.path.splitext(n)
                if ext.lower() not in (".png", ".tga"):
                    continue
                src = os.path.join(dirpath, n)
                rel = os.path.relpath(os.path.join(dirpath, stem), tdir).replace("\\", "/").lower()
                dst = os.path.join(tex_out, rel + ".png")
                os.makedirs(os.path.dirname(dst), exist_ok=True)
                try:
                    with Image.open(src) as im:
                        im = im.convert("RGBA")
                        orig = im.copy()
                        # A soft glow drawn additively (a torch's halo): hundreds of faint texels,
                        # where eyes and faces have a few dozen. Only the `__a` copy (from the
                        # original alpha) draws additive bones, so the halo stays faint there; the
                        # texture's other texels still get the glow bump (the torch's flame is
                        # alpha 1 under emissive-alpha: solid and fully lit, not haze).
                        haze = ("textures/" + rel) in additive_tex and sum(
                            im.getchannel("A").point(lambda v: 1 if 0 < v < 30 else 0).histogram()[1:2]) > 1200
                        size = list(im.size)
                        use = tex_use.get("textures/" + rel, set())
                        was_emissive = "opaque_emissive" in use
                        # 0: as is; 1: alpha flattened (only opaque use); 2: an opaque copy
                        # `<name>__o` beside the cut-out one.
                        flag = 0
                        if "opaque_emissive" in use:
                            # Glow texels (alpha below 1 under `entity_emissive`) as their own
                            # sprite, drawn again fully lit.
                            a = im.getchannel("A")
                            if a.getextrema()[0] < 250 and max(im.size) <= MAX_SIDE:
                                g = im.copy()
                                g.putalpha(a.point(lambda v: 255 if v < 250 else 0))
                                if g.getchannel("A").getbbox():
                                    g.save(os.path.join(tex_out, rel + "__g.png"), optimize=True)
                                    sizes["textures/" + rel + "__g"] = size + [0]
                            use = (use - {"opaque_emissive"}) | {"opaque"}
                        if "cutout_dye" in use and max(im.size) <= MAX_SIDE:
                            # Undyed texels (`__n`) and dyed ones (`__w`), each solid, so each
                            # texel is drawn once, tinted or not.
                            a = im.getchannel("A")
                            for suffix, keep in (("__n", lambda v: 255 if v < 128 else 0), ("__w", lambda v: 255 if v >= 128 else 0)):
                                g = im.copy()
                                g.putalpha(a.point(keep))
                                g.save(os.path.join(tex_out, rel + suffix + ".png"), optimize=True)
                                sizes["textures/" + rel + suffix] = size + [0]
                        if ("textures/" + rel) in glow_tex and "blend" not in use and not was_emissive and max(im.size) <= MAX_SIDE:
                            # Bedrock's emissive-alpha materials (and its own `spider`, `husk`...)
                            # glow where alpha is just above 0 (eyes, a sheep's face) and keep
                            # those texels: solid here, and again fully lit from `__g`.
                            a = im.getchannel("A")
                            glow = a.point(lambda v: 255 if 0 < v < 30 else 0)
                            if glow.getbbox():
                                g = im.copy()
                                g.putalpha(glow)
                                g.save(os.path.join(tex_out, rel + "__g.png"), optimize=True)
                                sizes["textures/" + rel + "__g"] = size + [0]
                                im.putalpha(a.point(lambda v: 255 if 0 < v < 30 else v))
                        if ("textures/" + rel) in ealpha_tex and "blend" not in use:
                            # Emissive-alpha alpha is the glow amount, not coverage: a breeze's
                            # half-alpha eyes are drawn whole in Bedrock, but the cut-out draw
                            # drops texels under half alpha. Not for a texture that also has an
                            # additive halo (a torch): its faint texels are haze, not glow.
                            im.putalpha(im.getchannel("A").point(lambda v: 255 if v > 0 else 0))
                        if ("textures/" + rel) in additive_tex and max(im.size) <= MAX_SIDE:
                            # Additive glows as the texels that add much (colour times alpha),
                            # `__a`: black or faint ones (a torch's soft halo) add next to nothing.
                            px = orig.load()
                            w, h = im.size
                            aa = Image.new("L", im.size)
                            ap2 = aa.load()
                            for y in range(h):
                                for x in range(w):
                                    r, gg, bb, al = px[x, y]
                                    ap2[x, y] = 255 if max(r, gg, bb) * al >= 64 * 255 else 0
                            if aa.getbbox():
                                g = orig.copy()
                                g.putalpha(aa)
                                g.save(os.path.join(tex_out, rel + "__a.png"), optimize=True)
                                sizes["textures/" + rel + "__a"] = size + [0]
                        if (rel.startswith("oreville/") or rel.startswith("entity/")) and max(im.size) <= MAX_SIDE:
                            # Translucent texels (a slime's outer cube) as a checker, `__d`, for
                            # parts drawn with blending: the game draws mobs' quads cut out only.
                            a = im.getchannel("A")
                            lo, hi = a.getextrema()
                            mid = a.point(lambda v: 255 if 30 <= v < 250 else 0)
                            if mid.getbbox():
                                w, h = im.size
                                ap = a.load()
                                da = Image.new("L", im.size)
                                dp = da.load()
                                for y in range(h):
                                    for x in range(w):
                                        v = ap[x, y]
                                        dp[x, y] = 255 if v >= 250 or (v >= 30 and (x + y) % 2 == 0) else 0
                                g = im.copy()
                                g.putalpha(da)
                                g.save(os.path.join(tex_out, rel + "__d.png"), optimize=True)
                                sizes["textures/" + rel + "__d"] = size + [0]
                        if "opaque" in use:
                            # Small textures may be item sprites drawn as `texture_meshes`,
                            # which Bedrock cuts to their solid texels whatever the material
                            # (A&S 1.13's tools use plain `entity`): keep a cut-out copy.
                            small = max(size) <= 64
                            flag = 1 if use == {"opaque"} and not small and ("textures/" + rel) not in mixed_tex else 2
                        if "emissive_alpha" in use and not use & {"blend", "cutout"}:
                            # Any alpha above 0 is a solid texel (its glow is lost).
                            im.putalpha(im.getchannel("A").point(lambda a: 255 if a else 0))
                        opaque = im.copy()
                        opaque.putalpha(255)
                        if flag == 1:
                            im = opaque
                        key = "textures/" + rel
                        if key in ealpha_tex and max(im.size) <= MAX_SIDE and any(im.getchannel("A").histogram()[1:128]):
                            # Emissive-alpha parts draw any alpha above 0 solid; this texture kept
                            # its faint texels for another use (a potion's liquid), so those parts
                            # get their own solid copy, `__e`. Not the big atlases: their
                            # faint texels are soft halos, which must not turn solid.
                            e = orig.copy()
                            e.putalpha(orig.getchannel("A").point(lambda v: 255 if v else 0))
                            e.save(os.path.join(tex_out, rel + "__e.png"), optimize=True)
                            sizes[key + "__e"] = size + [0]
                        if rel.startswith("trims/") and "/" not in rel[len("trims/"):]:
                            for k, m in trim_shades(orig):
                                save_tiles(m, os.path.join(tex_out, f"{rel}__k{k}"))
                                sizes[f"{key}__k{k}"] = size + [0]
                        if key in entity_tex:
                            bits = solid_bits(im)
                            if bits is None:
                                mob_masks.pop(key, None)
                            else:
                                mob_masks[key] = size + [bits]
                        if max(im.size) > MAX_SIDE:
                            for ty in range(0, im.size[1], MAX_SIDE):
                                for tx in range(0, im.size[0], MAX_SIDE):
                                    tile = im.crop((tx, ty, min(tx + MAX_SIDE, im.size[0]), min(ty + MAX_SIDE, im.size[1])))
                                    tile.save(os.path.join(tex_out, f"{rel}__t{tx // MAX_SIDE}_{ty // MAX_SIDE}.png"), optimize=True)
                                    if flag == 2:
                                        tile = opaque.crop((tx, ty, min(tx + MAX_SIDE, im.size[0]), min(ty + MAX_SIDE, im.size[1])))
                                        tile.save(os.path.join(tex_out, f"{rel}__o__t{tx // MAX_SIDE}_{ty // MAX_SIDE}.png"), optimize=True)
                        else:
                            im.save(dst, optimize=True)
                            if flag == 2:
                                opaque.save(os.path.join(tex_out, rel + "__o.png"), optimize=True)
                        sizes["textures/" + rel] = size + [flag]
                except Exception as e:
                    errors.append(f"{src}: {e}")
    with open(os.path.join(ans, "textures.json"), "w", encoding="utf-8") as f:
        json.dump(sizes, f, separators=(",", ":"), sort_keys=True)
    with open(os.path.join(ans, "mob_masks.json"), "w", encoding="utf-8") as f:
        json.dump(mob_masks, f, separators=(",", ":"), sort_keys=True)
    print(f"{len(mob_masks)} mob masks, {sum('__k' in k for k in sizes)} trim shades, "
          f"{sum(k.endswith('__e') for k in sizes)} emissive copies")

    # Pixel masks for the item sprites A&S draws as `texture_meshes`, so the mod can give them
    # Java's 1-pixel thickness (side faces where a solid pixel borders an empty one). Vanilla
    # item textures come from the game's own assets (Bedrock's `gold_`/`wood_` names are
    # Java's `golden_`/`wooden_`); A&S's own small textures from the pack.
    import glob
    java_items = sys.argv[5] if len(sys.argv) > 5 else next(iter(sorted(glob.glob(os.path.join(
        os.environ.get("APPDATA", ""), "horizon-launcher", "versions", "nightly-*", ".local",
        "horizon-client", "*", "assets", "minecraft", "textures", "item")), reverse=True)), "")
    # Items A&S has no attachable for are drawn by the mod as flat sprites from Java's own
    # item texture (`textures/items/<id>`), so those get masks too.
    if java_items:
        items_dir = os.path.join(java_items, "..", "..", "items")
        for f in sorted(os.listdir(items_dir)) if os.path.isdir(items_dir) else []:
            item = f[:-5]
            # Armour too: A&S's armour attachables are its worn models (bound to the body), so a
            # held piece is drawn as its sprite.
            worn = item.endswith(("_helmet", "_chestplate", "_leggings", "_boots"))
            if ("minecraft:" + item not in attachable_ids or worn) and os.path.isfile(os.path.join(java_items, item + ".png")):
                tex_use.setdefault("textures/items/" + item, set()).add("cutout")
    masks = {}
    for t in sorted(tex_use):
        src = None
        # The pack's own texture first: it is what the mod draws (A&S reshapes most item
        # sprites, so Java's outline put the edge faces in the wrong places).
        if t in sizes and max(sizes[t][:2]) <= 64:
            for root in tex_roots:
                for ext in (".png", ".tga"):
                    cand = os.path.join(root, t + ext)
                    if os.path.isfile(cand):
                        src = cand
        if src:
            pass
        elif t.startswith("textures/items/") and java_items:
            name = t[len("textures/items/"):]
            head, _, tail = name.partition("_")
            name = {"gold": "golden_", "wood": "wooden_"}.get(head, head + "_") + tail if tail else name
            name = {"bow_standby": "bow"}.get(name, name)
            cand = os.path.join(java_items, name + ".png")
            src = cand if os.path.isfile(cand) else None
        elif t in sizes and max(sizes[t][:2]) <= 64:
            for root in tex_roots:
                cand = os.path.join(root, t + ".png")
                if os.path.isfile(cand):
                    src = cand
        if not src:
            continue
        try:
            with Image.open(src) as im:
                im = im.convert("RGBA")
                w, h = im.size
                a = im.getchannel("A").tobytes()
                masks[t] = [w, h, "".join("1" if v >= 128 else "0" for v in a)]
        except Exception as e:
            errors.append(f"{src}: {e}")
    with open(os.path.join(ans, "masks.json"), "w", encoding="utf-8") as f:
        json.dump(masks, f, separators=(",", ":"), sort_keys=True)
    print(f"{len(masks)} sprite masks" + ("" if java_items else " (no Java item textures found)"))

    total = sum(os.path.getsize(os.path.join(dp, n)) for dp, _, ns in os.walk(assets) for n in ns)
    files = sum(len(ns) for _, _, ns in os.walk(assets))
    print(f"{len(records)} pack files in {len(bundles)} bundles, {len(sizes)} textures")
    print(f"assets: {files} files, {total / 1048576:.1f} MiB")
    for e in errors[:20]:
        print("error:", e)
    print(f"{len(errors)} errors")


if __name__ == "__main__":
    main()
