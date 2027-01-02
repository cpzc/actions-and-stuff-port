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
  textures/block/fx_NN.png  the particle textures packed into sheets, ans/fx.json saying where.
  ans/register.json    what the mod registers at startup: its settings and the sheet count.
  lang/en_us.json      the settings' names and descriptions, from the pack's own texts.

The mod is private: the pack is the user's own copy and nothing here is published.
"""

import glob
import json
import os
import re
import shutil
import sys

from PIL import Image, ImageChops

FOLDERS = ["animations", "animation_controllers", "entity", "attachables", "models", "render_controllers", "particles"]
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


def layer_textures(records, kinds):
    """The textures drawn with the flagged materials: {texture: set of "blend", "soft", "whole"},
    and those shown as a glint. Follows each entity's render controllers. "over": what an outline
    may not cover (Bedrock's stencil), laid again over it (`relay` in horizon-mod/src/glow.rs)."""
    controllers, layers, glints = {}, {}, set()
    for rel, d in records:
        if rel.startswith("render_controllers/") and isinstance(d, dict):
            controllers.update(d.get("render_controllers", {}))

    def refs(rc, field, kind):
        text = json.dumps([rc.get(field), rc.get("arrays", {}).get(field)])
        return {m.lower() for m in re.findall(r"(?i)\b" + kind + r"\.(\w+)", text)}

    for rel, d in records:
        if not rel.startswith(("attachables/", "entity/")) or not isinstance(d, dict):
            continue
        desc = next((v for k, v in d.items() if k.startswith("minecraft:")), {}).get("description", {})
        mats = {k.lower(): v for k, v in (desc.get("materials") or {}).items()}
        texs = {k.lower(): v.lower() for k, v in (desc.get("textures") or {}).items() if isinstance(v, str)}
        named = [controllers.get(c if isinstance(c, str) else next(iter(c))) for c in desc.get("render_controllers") or []]
        lined = any("o" in FLAGS.get(mats.get(m), "") for rc in named if rc for m in refs(rc, "materials", "material"))
        for rc in named:
            if not rc:
                continue
            used = [texs[t] for t in refs(rc, "textures", "texture") if t in texs]
            # A colour laid over it (`mix` in horizon-mod/src/things.rs) needs its shape in white.
            if desc.get("identifier") in MIXED and rc.get("overlay_color"):
                for t in used:
                    layers.setdefault(t, set()).add("mix")
            if lined and any(STENCIL.get(mats.get(m)) == "w" and "a" not in FLAGS.get(mats.get(m), "") and "q" not in FLAGS.get(mats.get(m), "")
                             for m in refs(rc, "materials", "material")):
                first = json.dumps((rc.get("textures") or [""])[0])
                for a, names in rc.get("arrays", {}).get("textures", {}).items():
                    if a.lower() in first.lower():
                        first += json.dumps(names)
                for t in re.findall(r"(?i)\btexture\.(\w+)", first):
                    if t.lower() in texs:
                        layers.setdefault(texs[t.lower()], set()).add("over")
            for m in refs(rc, "materials", "material"):
                f = FLAGS.get(mats.get(m), "")
                if "g" in f:
                    glints.update(used)
                if mats.get(m) == "entity_alphablend" and desc.get("identifier") == "minecraft:villager_v2":
                    continue  # its clothes: over a hundred textures, solid but for their edges
                how = "soft" if "s" in f else "whole" if "a" in f else "flat" if "o" in f else "blend" if "b" in f else None
                if how:
                    for t in used:
                        layers.setdefault(t, set()).add(how)
    return layers, glints


FX_SIDE = 1024  # a particle sheet's width and height
# The things that flash a colour.
MIXED = {"minecraft:" + n for n in ("xp_orb", "wither_skull", "wither_skull_dangerous", "dragon_fireball", "ender_pearl", "eye_of_ender_signal")}


def islands(alpha, reach=8):
    """Boxes round the solid parts of a mostly empty texture. Parts up to `reach` pixels apart
    share one, so a model's face lies in one box."""
    w, h = alpha.size
    cw, ch = -(-w // reach), -(-h // reach)
    on = {(x, y) for y in range(ch) for x in range(cw)
          if alpha.crop((x * reach, y * reach, min(w, (x + 1) * reach), min(h, (y + 1) * reach))).getbbox()}
    boxes = []
    while on:
        todo, cells = [on.pop()], []
        while todo:
            x, y = todo.pop()
            cells.append((x, y))
            for near in [(x + i, y + j) for i in (-1, 0, 1) for j in (-1, 0, 1)]:
                if near in on:
                    on.remove(near)
                    todo.append(near)
        xs, ys = [c[0] for c in cells], [c[1] for c in cells]
        boxes.append((min(xs) * reach, min(ys) * reach, min(w, (max(xs) + 1) * reach), min(h, (max(ys) + 1) * reach)))
    return sorted(boxes)


def fx_sheets(records, tex_roots, out_dir, layers):
    """Packs every texture a particle uses into FX_SIDE sheets `fx_NN.png`. Returns the count
    and {texture: [width, height, [[x, y, w, h, sheet, sheet x, sheet y], ...]]}. A long
    flipbook is cut between frames, so any one frame lies in one piece."""
    frames = {}  # texture -> [frame width, frame height] as fractions of the texture
    for rel, d in records:
        if not rel.startswith("particles/") or not isinstance(d, dict):
            continue
        p = d.get("particle_effect", {})
        tex = p.get("description", {}).get("basic_render_parameters", {}).get("texture")
        if not isinstance(tex, str):
            continue
        frac = frames.setdefault(tex.lower(), [0.0, 0.0])
        uv = p.get("components", {}).get("minecraft:particle_appearance_billboard", {}).get("uv", {})
        size = uv.get("flipbook", {}).get("size_UV") if isinstance(uv, dict) else None
        for i, k in enumerate(("texture_width", "texture_height")):
            if isinstance(size, list) and isinstance(size[i], (int, float)) and uv.get(k):
                frac[i] = max(frac[i], size[i] / uv[k])
    pieces, where = [], {}
    todo = [(tex, tex, None) for tex in sorted(frames)]
    # A stand's armour trims, each shade on its own (`relay` in horizon-mod/src/glow.rs).
    shaded = set()
    for root in reversed(tex_roots):
        for file in sorted(glob.glob(os.path.join(root, "textures", "trims", "*.png"))):
            name = "textures/trims/" + os.path.basename(file)[:-4].lower()
            if name in shaded:
                continue
            shaded.add(name)
            with Image.open(file) as src:
                im = src.convert("RGBA")
            for k, m in trim_shades(im):
                where[f"{name}__k{k}|2"] = list(m.size) + [[]]
                for box in islands(m.getchannel("A")):
                    pieces.append((f"{name}__k{k}|2", box[0], box[1], m.crop(box)))
    for tex, hows in sorted(layers.items()):
        if hows & {"blend", "soft", "flat"} and tex not in frames:
            todo.append((tex, tex, hows - {"over", "whole", "mix"}))
        if "over" in hows:
            todo.append((tex + "|2", tex, {"over"}))
        if "whole" in hows:
            todo.append((tex + "|1", tex, {"whole"}))
        if "mix" in hows:
            todo += [(tex + "|w", tex, {"white"}), (tex + "|v", tex, {"solid"})]
    seen = {}  # a picture already on the sheets -> its name
    for tex, file, hows in todo:
        im = open_texture(tex_roots, file)
        if im is None:
            continue
        if hows:
            if hows in ({"blend"}, {"white"}) and max(im.size) <= 4:
                # A few pixels stretched into a fade: Bedrock smooths these, the sheets don't.
                im = im.resize((im.width * 64, im.height * 64), Image.Resampling.BILINEAR)
            alpha = im.getchannel("A")
            if hows == {"blend"} and not any(alpha.histogram()[8:248]):
                continue  # nothing see-through: the cut-out draw shows the same
            if hows == {"over"}:
                # What the cut-out draw shows of it, solid.
                im.putalpha(alpha.point(lambda v: 255 if v >= 26 else 0))
            if hows == {"whole"}:
                im.putalpha(alpha.point(lambda v: 255 if v else 0))
            if hows in ({"white"}, {"solid"}):
                im = Image.new("RGBA", im.size, (255, 255, 255, 255))
                im.putalpha(alpha if hows == {"white"} else alpha.point(lambda v: 255 if v >= 26 else 0))
            same = seen.setdefault((im.size, im.tobytes()), tex)
            if same != tex:
                where[tex] = where[same]
                continue
            frames[tex] = [0.0, 0.0]
        if hows == {"over"} and max(im.size) > 64:
            where[tex] = list(im.size) + [[]]
            for box in islands(im.getchannel("A")):
                pieces.append((tex, box[0], box[1], im.crop(box)))
            continue
        step = []
        for side, frac in zip(im.size, frames[tex]):
            frame = max(1, round(side * frac)) if frac else side
            step.append(side if side <= FX_SIDE else max(1, FX_SIDE // frame) * frame if frame <= FX_SIDE else FX_SIDE)
        where[tex] = list(im.size) + [[]]
        for y in range(0, im.size[1], step[1]):
            for x in range(0, im.size[0], step[0]):
                box = (x, y, min(x + step[0], im.size[0]), min(y + step[1], im.size[1]))
                pieces.append((tex, x, y, im.crop(box)))
    # Shelves, tallest first.
    pieces.sort(key=lambda p: (-p[3].size[1], -p[3].size[0], p[0], p[1], p[2]))
    sheets, shelves = [], []  # a shelf: [sheet, y, height, x used]
    for tex, x, y, im in pieces:
        w, h = im.size
        shelf = next((s for s in shelves if s[2] >= h and s[3] + w <= FX_SIDE), None)
        if shelf is None:
            used = {}
            for s in shelves:
                used[s[0]] = max(used.get(s[0], 0), s[1] + s[2])
            sheet = next((i for i in range(len(sheets)) if used[i] + h <= FX_SIDE), len(sheets))
            if sheet == len(sheets):
                sheets.append(Image.new("RGBA", (FX_SIDE, FX_SIDE)))
            shelf = [sheet, used.get(sheet, 0), h, 0]
            shelves.append(shelf)
        sheets[shelf[0]].paste(im, (shelf[3], shelf[1]))
        where[tex][2].append([x, y, w, h, shelf[0], shelf[3], shelf[1]])
        shelf[3] += w
    os.makedirs(out_dir, exist_ok=True)
    for i, im in enumerate(sheets):
        im.save(os.path.join(out_dir, f"fx_{i:02d}.png"), optimize=True)
    return len(sheets), where


# The particles' shader: the sheet's texel times the particle's colour.
FX_SHADER = """fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    return pipeline_texture(input.uv) * input.color;
}
"""


# The enchantment glint: two bands crossing at a slant, as Bedrock lays its glint texture twice.
# The same sum as `glint_at` in horizon-mod/src/fx.rs.
GLINT_SHADER = """fn band(uv: vec2<f32>, turn: f32, speed: f32) -> f32 {
    let u = uv.x * cos(turn) - uv.y * sin(turn) + frame.time * speed;
    return 1.0 - abs(2.0 * fract(u) - 1.0);
}

fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    let k = 0.1 + 0.45 * (band(input.uv, -0.8727, 0.33) + band(input.uv, 0.1745, -0.21));
    // Bedrock adds the glint squared, as the screen has colours; these are linear, going in and out.
    // The colour comes halved, to fit.
    return vec4<f32>(input.color.rgb * input.color.rgb * pow(k, 4.4) * 21.1, 1.0);
}
"""

PANE_MODEL = {
    "textures": {"all": f"{NS}:block/fx_pane", "particle": f"{NS}:block/fx_pane"},
    "elements": [{"from": [0, 0, 0], "to": [16, 16, 0], "shade": False,
                  "faces": {"south": {"texture": "#all", "uv": [0, 0, 16, 16], "tintindex": 0}}}],
}


def open_texture(tex_roots, tex):
    for root in reversed(tex_roots):
        for ext in (".png", ".tga"):
            cand = os.path.join(root, tex + ext)
            if os.path.isfile(cand):
                with Image.open(cand) as src:
                    return src.convert("RGBA")
    return None


def slug(text):
    return re.sub(r"[^a-z0-9]+", "_", text.lower()).strip("_")[:31]


def settings_menu(manifest, labels):
    """The pack's settings for the game's own settings screen: a list for register.json and the
    English texts. Keys come from the labels, since the pack's own names change per release."""
    menu, lang = [], {}

    def text(key):
        parts = re.split(r"\\n|\n|\u00a7.", labels.get(key, key), maxsplit=1)
        rest = re.sub(r"\\n|\n|\u00a7.", " ", parts[1]) if len(parts) > 1 else ""
        return parts[0].strip(), re.sub(r"\s+", " ", rest).strip()

    for st in manifest.get("settings", []):
        name, kind = st.get("name"), st.get("type")
        if not name or kind not in ("toggle", "dropdown", "multiselect"):
            continue
        label, tip = text(st.get("text", ""))
        key = slug(label)
        base = f"{NS}.setting.{key}"
        entry = {"key": key, "name": name, "type": kind, "tip": bool(tip)}
        lang[base] = label
        if tip:
            lang[base + ".tip"] = tip
        if kind == "toggle":
            entry["default"] = bool(st.get("default"))
        else:
            entry["options"] = []
            for o in st.get("options", []):
                ol, ot = text(o.get("text", ""))
                ok = f"{key}.{slug(ol)}"
                lang[f"{NS}.setting.{ok}"] = f"{label}: {ol}" if kind == "multiselect" else ol
                if kind == "multiselect" and (ot or tip):
                    lang[f"{NS}.setting.{ok}.tip"] = ot or tip
                entry["options"].append([ok, o.get("name")])
            entry["default"] = list(st.get("defaults", [])) if kind == "multiselect" else st.get("default")
        menu.append(entry)
    return menu, lang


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
    "magma_cube", "ender_dragon", "ender_dragon_eyes", "drowned", "ghast",
}
# Those that are seen from the front only, and those whose texture `uv_anim` moves.
VANILLA_CULLED = set("""entity entity_static entity_alphatest_one_sided entity_emissive
entity_emissive_alpha_one_sided entity_custom entity_alphablend entity_alphablend_nocolorentity
entity_beam_additive entity_dissolve_layer0 entity_dissolve_layer1 axolotl_limbs bat bat_v2 cushion dolphin
ender_dragon llama polar_bear silverfish guardian_ghost player_spectator""".split())
VANILLA_MOVES = {"breeze_wind", "charged_creeper", "wither_boss_armor", "entity_beam", "player_animated", "player_spectator"}
# Its see-through ones: their kind and flags.
VANILLA_LAYERS = {"charged_creeper": ("additive", "a"), "wither_boss_armor": ("additive", "a"), "breeze_wind": ("blend", "b"),
                  "guardian_ghost": ("blend", "bc"), "player_spectator": ("blend", "bc")}


def clear_blank(im):
    """The villagers' profession sheets were saved with their empty part as white at alpha 1,
    which reads as a glow all over (a zombie villager with a job came out white). Real glow has
    its own colours. So where such white fills over half a sheet it goes to alpha 0."""
    r, g, b, a = im.split()
    white = ImageChops.multiply(ImageChops.multiply(r, g), b).point(lambda v: 255 if v == 255 else 0)
    faint = ImageChops.multiply(white, a.point(lambda v: 255 if 0 < v <= 3 else 0))
    blank = ImageChops.multiply(white, a.point(lambda v: 255 if v == 1 else 0))
    if max(im.size) > 1 and blank.histogram()[255] * 2 > im.size[0] * im.size[1]:
        im.putalpha(ImageChops.subtract(a, faint))
    return im


def vanilla_kind(name):
    """Kind of a material A&S does not define (Bedrock's own `spider`, `piglin`, `husk`...).
    The glowing ones: cut out at alpha 0, the low-alpha texels drawn solid and again fully lit.
    The rest are plain alpha test (a piglin's faint texels are see-through clothing)."""
    return "cutout_glow" if name in VANILLA_GLOW else "cutout"


def listed_pairs(desc, controllers):
    """The (texture path, material name) pairs an entity's render controllers pick by one index:
    `Array.a[v.x]` of its materials beside `Array.b[v.x]` of its textures (a player's morphs)."""
    def named(kind, name):
        v = (desc.get(kind) or {}).get(name.split(".", 1)[-1])
        return v if isinstance(v, str) else None

    def arrays(rc, kind):
        return {k.lower(): v for k, v in ((rc.get("arrays") or {}).get(kind) or {}).items() if isinstance(v, list)}

    out = []
    for c in desc.get("render_controllers") or []:
        rc = controllers.get(c if isinstance(c, str) else next(iter(c), None))
        if not isinstance(rc, dict):
            continue
        layers = [t for t in rc.get("textures") or [] if isinstance(t, str)][:1]
        mats, texs = arrays(rc, "materials"), arrays(rc, "textures")
        for m in rc.get("materials") or []:
            for expr in m.values() if isinstance(m, dict) else []:
                pick = re.fullmatch(r"\s*(array\.\w+)\[([^\[\]]+)\]\s*", str(expr), re.I)
                if not pick:
                    continue
                ms = mats.get(pick[1].lower(), [])
                for name, index in re.findall(r"(array\.\w+)\[([^\[\]]+)\]", layers[0] if layers else "", re.I):
                    if index.strip().lower() == pick[2].strip().lower():
                        for mat, tex in zip(ms, texs.get(name.lower(), [])):
                            mat, tex = named("materials", mat), named("textures", tex)
                            if mat and tex:
                                out.append((tex, mat))
    return out


def material_kinds(roots):
    """Each material name (`yxbnkhe`) to opaque, cutout, blend or additive, following
    `name:parent`. Additive: a material (or one it inherits) blending with `blendDst: One`,
    a glow where black adds nothing (A&S's potion shine)."""
    parent = {}
    own = {}  # name -> what it sets itself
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
                        own[name] = v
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
        up = kind(par, depth + 1) if par else "cutout"
        # One may add the alpha test its parent lacks (the tropical fish's).
        mine = own.get(name) or {}
        if up == "opaque" and "ALPHA_TEST" in (mine.get("+defines") or mine.get("defines") or []):
            return "cutout"
        # It mixes by alpha what the one it builds on adds (the glow over an experience orb).
        return "blend" if up == "additive" and (own.get(name) or {}).get("blendDst") else up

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
    kinds = {n: kind(n) for n in set(parent) | set(BASE_KINDS)}
    for n, (k, _) in VANILLA_LAYERS.items():
        kinds.setdefault(n, k)
    FLAGS.clear()
    FLAGS.update(material_flags(own, parent, kinds))
    return kinds


STENCIL = {}
FLAGS = {}


def material_flags(own, parent, kinds):
    """What the mod's own pipelines need of each material: "g" shows the glint texture over the
    first, "a" adds to the picture ("s": scaled by alpha), "b" mixes in by alpha, "o" is drawn
    only round what was drawn before, "c" is seen from the front only, "l" is not shaded by where
    it faces. "u" lets its texture move, "d" is seen from both sides. "q" draws nothing but marks a place, "p" shows only there (the armour's shimmer)."""
    out = {}
    for n in parent:
        chain, m = [], n
        while m in own and len(chain) < 64:
            chain.append(own[m])
            m = parent.get(m)

        def on(word, field, else_=False):
            for v in chain:
                if word in (v.get("-" + field) or []):
                    return False
                if word in (v.get("+" + field) or []) + (v.get(field) or []):
                    return True
            return else_

        src = next((v["blendSrc"] for v in chain if v.get("blendSrc")), None)
        dst = next((v["blendDst"] for v in chain if v.get("blendDst")), None)
        blending = on("Blending", "states") or m in ("entity_alphablend", "entity_beam_additive")
        colour = not on("DisableColorWrite", "states")
        equal = next((v["frontFace"]["stencilFunc"] for v in chain if (v.get("frontFace") or {}).get("stencilFunc")), None) == "Equal"
        f = "g" if on("GLINT", "defines") else ""
        if colour and blending and dst == "One":
            f += "a" + ("s" if src == "SourceAlpha" else "")
        elif kinds.get(n) == "blend":
            f += "b"
        if colour and blending and STENCIL.get(n) == "n":
            f += "o"
        ref = next((v["stencilRef"] for v in chain if "stencilRef" in v), None)
        if equal and "g" not in f:
            f = ""
            if not colour:
                f = "q" if ref == 16 else ""
            elif blending and dst != "One" and ref in (0, 16):
                f = "ob" + ("p" if ref else "")
        if f and not on("DisableCulling", "states", m not in VANILLA_CULLED) and "o" not in f:
            f += "c"
        if not on("FANCY", "defines") and any("FANCY" in (v.get("-defines") or []) for v in chain):
            f += "l"
        if on("USE_UV_ANIM", "defines", m in VANILLA_MOVES):
            f += "u"
        if on("DisableCulling", "states", m not in VANILLA_CULLED):
            f += "d"
        if f:
            out[n] = f
    # Bedrock's own, which the pack also names directly.
    out.setdefault("entity_beam_additive", "as")
    out.setdefault("entity_alphablend", "b")
    for n, (_, f) in VANILLA_LAYERS.items():
        out.setdefault(n, f)
    for n in {"entity_alphatest", "entity_nocull", "entity_emissive_alpha", "entity_change_color", "entity_alphatest_change_color", "horse_leather_armor", "drowned"} | VANILLA_MOVES:
        out[n] = out.get(n, "") + ("u" if n in VANILLA_MOVES else "") + ("" if n in VANILLA_CULLED else "d")
    return out


# Entities that are not mobs, drawn as models of the mod's own (horizon-mod/src/things.rs).
THINGS = """xp_orb arrow ender_crystal shulker_bullet wither_skull wither_skull_dangerous fireball
small_fireball dragon_fireball thrown_trident fireworks_rocket fishing_hook minecart
wind_charge_projectile cushion snowball egg ender_pearl eye_of_ender_signal splash_potion
lingering_potion xp_bottle armor_stand boat chest_boat""".split()

# Their materials are not shaded by where a side faces.
EVEN = "xp_orb xp_bottle egg snowball fireworks_rocket eye_of_ender_signal wind_charge_projectile".split()

# The game draws these itself and no mod can stop it, so their textures are emptied.
EMPTIED = """experience/experience_orb projectiles/arrow projectiles/arrow_spectral
projectiles/arrow_tipped projectiles/wind_charge end_crystal/end_crystal fishing/fishing_hook
minecart/minecart shulker/spark enderdragon/dragon_fireball armorstand/armorstand""".split()

# Java's flat armour, which the pack's own replaces on everyone (`draw_worn_piece` and things.rs in
# horizon-mod): the game's `equipment` files keep only what the mod doesn't draw. None may be empty.
EQUIPMENT = {tier: {"horse_body": [{"texture": f"minecraft:{tier}"}], "nautilus_body": [{"texture": f"minecraft:{tier}"}]}
             for tier in ("copper", "diamond", "gold", "iron", "netherite")}
EQUIPMENT["leather"] = {"horse_body": [{"dyeable": {"color_when_undyed": -6265536}, "texture": "minecraft:leather"},
                                       {"texture": "minecraft:leather_overlay"}]}
EQUIPMENT["chainmail"] = EQUIPMENT["turtle_scute"] = {"llama_body": [{"texture": "minecraft:trader_llama"}]}
WORN = [f"{tier}_{piece}" for tier in "leather chainmail copper iron golden diamond netherite".split()
        for piece in "helmet chestplate leggings boots".split()] + ["turtle_helmet"]

# Java's name of each wood and the pack's pictures of its boat and chest boat, in the order of
# `WOODS` in horizon-mod/src/things.rs.
BOATS = {
    "oak": ("boat_oak", "chest_boat_oak"), "spruce": ("boat_spruce", "chest_boat_spruce"),
    "birch": ("boat_birch", "chest_boat_birch"), "jungle": ("boat_jungle", "chest_boat_jungle"),
    "acacia": ("boat_acacia", "chest_boat_acacia"), "dark_oak": ("boat_darkoak", "chest_boat_darkoak"),
    "mangrove": ("mangrove_boat", "chest_boat_mangrove"), "bamboo": ("bamboo_raft", "chest_boat_bamboo"),
    "cherry": ("cherry_boat", "chest_boat_cherry"), "pale_oak": ("pale_oak_boat", "chest_boat_pale_oak"),
    "poplar": ("poplar_boat", "chest_boat_poplar"),
}


def boats(records):
    """The pack has only the boats' models and pictures: their entities are the game's own, which
    these stand in for."""
    has = {g["description"]["identifier"] for _, d in records if isinstance(d, dict) for g in d.get("minecraft:geometry") or []}
    for i, name in enumerate(("boat", "chest_boat")):
        if f"geometry.{name}" not in has:
            continue
        textures = {w: f"textures/entity/boat/{t[i]}" for w, t in BOATS.items()}
        controller = f"controller.render.ans.{name}"
        records.append([f"render_controllers/ans_{name}.json", {"format_version": "1.8.0", "render_controllers": {controller: {
            "arrays": {"textures": {"Array.wood": [f"Texture.{w}" for w in BOATS]}},
            "geometry": "Geometry.default", "textures": ["Array.wood[q.variant]"], "materials": [{"*": "Material.default"}],
            # Two boxes only the water sees.
            "part_visibility": [{"bottom_above": False}, {"bottom_below": False}]}}}])
        records.append([f"entity/ans_{name}.json", {"format_version": "1.8.0", "minecraft:client_entity": {"description": {
            "identifier": f"minecraft:{name}", "materials": {"default": "entity_alphatest"},
            "textures": {"default": textures["oak"], **textures}, "geometry": {"default": f"geometry.{name}"},
            "render_controllers": [controller]}}}])

# Items the game draws as flying things too.
THROWN = """snowball egg blue_egg brown_egg ender_pearl ender_eye splash_potion lingering_potion
experience_bottle fire_charge firework_rocket""".split()


def thing_pairs(desc, controllers, first=False):
    """The (geometry, texture) pairs an entity's render controllers can draw together. `first`:
    only each controller's first texture (the others are glints)."""
    geos = {k.lower(): v for k, v in (desc.get("geometry") or {}).items()}
    texs = {k.lower(): v.lower() for k, v in (desc.get("textures") or {}).items() if isinstance(v, str)}
    pairs = set()
    for c in desc.get("render_controllers") or []:
        rc = controllers.get(c if isinstance(c, str) else next(iter(c)))
        if not rc:
            continue
        arrays = {k.lower(): v for group in (rc.get("arrays") or {}).values() for k, v in group.items()}

        def choices(text, kind, names):
            out = [[names.get(m.lower())] for m in re.findall(r"(?i)\b" + kind + r"\.(\w+)", text)]
            for m in re.findall(r"(?i)\barray\.(\w+)", text):
                out.append([names.get(x.split(".")[-1].lower()) for x in arrays.get("array." + m.lower(), [])])
            return out

        gs = choices(json.dumps(rc.get("geometry")), "geometry", geos)
        for layer in (rc.get("textures") or [])[:1 if first else None]:
            ts = choices(layer if isinstance(layer, str) else json.dumps(layer), "texture", texs)
            if len(rc["textures"]) == 1 and "default" in texs:
                # As the engine does (`Runner::render`): a name the entity lacks is its default.
                ts = [[t or texs["default"] for t in group] for group in ts]
            many = {len(g) for g in gs if len(g) > 1} & {len(t) for t in ts}
            for g in gs:
                for t in ts:
                    # Two arrays of one length share their index; those have no other partner.
                    if len(g) == len(t):
                        pairs.update(zip(g, t))
                    elif len(g) not in many and len(t) not in many:
                        pairs.update((a, b) for a in g for b in t)
    return {(g, t) for g, t in pairs if g and t and not t.endswith("/bge")}


# The game's sky is a disc 16 blocks up that fades into its fog, which has the pack's colour
# already: the dome over it fades the same way. `uv.x` is where the sky's fog ends.
SKY_SHADER = """fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    let up = max(normalize(input.position).y, 0.0001);
    let clear = clamp(1.0 - 16.0 / up / input.uv.x, 0.0, 1.0);
    return vec4<f32>(input.color.rgb, input.color.a * clear);
}
"""

# Bedrock's name of the biome whose look a Java biome has, where they differ.
BIOMES = {
    "badlands": "mesa", "eroded_badlands": "mesa_bryce", "wooded_badlands": "mesa_plateau_stone",
    "dark_forest": "roofed_forest", "end_barrens": "the_end", "end_highlands": "the_end", "end_midlands": "the_end",
    "small_end_islands": "the_end", "ice_caves": "ice_plains_spikes", "ice_spikes": "ice_plains_spikes",
    "mushroom_fields": "mushroom_island", "nether_wastes": "hell", "old_growth_birch_forest": "birch_forest_mutated",
    "old_growth_pine_taiga": "mega_taiga", "old_growth_spruce_taiga": "redwood_taiga_mutated", "snowy_beach": "cold_beach",
    "snowy_plains": "ice_plains", "snowy_taiga": "cold_taiga", "soul_sand_valley": "soulsand_valley",
    "sparse_jungle": "jungle_edge", "stony_shore": "stone_beach", "swamp": "swampland",
    "windswept_forest": "extreme_hills_plus_trees", "windswept_gravelly_hills": "extreme_hills_mutated",
    "windswept_hills": "extreme_hills", "windswept_savanna": "savanna_mutated",
}


def write_biomes(original, subpack, ans):
    """Every biome's colours and fog, by Java's names (`ans/biomes.json`, read by horizon-mod/src/skies.rs)."""
    roots = [original] + ([os.path.join(original, "subpacks", subpack)] if subpack else [])
    fogs, looks = {}, {}
    for root in roots:
        for folder, key, into in (("fogs", "minecraft:fog_settings", fogs), ("biomes", "minecraft:client_biome", looks)):
            for path in glob.glob(os.path.join(glob.escape(root), folder, "**", "*.json"), recursive=True):
                try:
                    with open(path, encoding="utf-8-sig") as f:
                        d = json.loads(re.sub(r"(?m)^\s*//.*$", "", f.read()))[key]
                    into[d["description"]["identifier"]] = d
                except (ValueError, KeyError) as e:
                    print(f"biome look {path}: {e!r}")

    def rgb(v):
        return int(v.lstrip("#")[-6:], 16)

    out = {}
    for name, d in looks.items():
        c = {k.split(":")[-1]: v for k, v in d["components"].items()}
        look = {}
        for key, part, field in (("grass", "grass_appearance", "color"), ("foliage", "foliage_appearance", "color"),
                                 ("dry", "dry_foliage_color", "color"), ("water", "water_appearance", "surface_color"),
                                 ("sky", "sky_color", "sky_color")):
            v = c.get(part, {}).get(field)
            if isinstance(v, str):
                look[key] = rgb(v)
        fog = fogs.get(c.get("fog_appearance", {}).get("fog_identifier"), {}).get("distance", {})
        for key, part in (("air", "air"), ("sea", "water"), ("rain", "weather")):
            if part in fog:
                v = fog[part]
                look[key] = [v["fog_start"], v["fog_end"], int(v["render_distance_type"] == "render"), rgb(v["fog_color"])]
        out[name.split(":")[-1]] = look
    for java, bedrock in BIOMES.items():
        if bedrock in out:
            out[java] = out[bedrock]
    # Birch and spruce leaves have one colour in every biome, not the game's.
    for name in ("birch", "evergreen"):
        for root in reversed(roots):
            path = os.path.join(root, "textures", "colormap", name + ".png")
            if os.path.exists(path):
                im = Image.open(path).convert("RGB")
                r, g, b = im.getpixel((im.width // 2, im.height // 2))
                out["#" + name] = {"foliage": r << 16 | g << 8 | b}
                break
    with open(os.path.join(ans, "biomes.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(out, separators=(",", ":"), sort_keys=True))
    print(f"{len(out)} biome looks from {len(looks)} biomes and {len(fogs)} fogs")


def game_assets(assets):
    """`assets/minecraft` of the resource pack inside the mod that replaces the game's own files
    (a mod's plain assets may not): `add_pack_finders` in horizon-mod/src/lib.rs turns it on."""
    pack = os.path.join(assets, "resourcepacks", "look")
    os.makedirs(pack, exist_ok=True)
    with open(os.path.join(pack, "pack.mcmeta"), "w", encoding="utf-8") as f:
        json.dump({"pack": {"description": "Actions & Stuff", "min_format": 69, "max_format": 999}}, f)
    return os.path.join(pack, "assets", "minecraft")


def write_things(records, layered, sizes, tex_out, assets):
    """One model per bone, texture and variant, for the mod's loader, their index
    (`ans/things.json`), and what makes the game's own draws invisible. Returns the models' names, `m0000` on."""
    geometry, controllers, entities, worn = {}, {}, {}, {}
    for rel, d in records:
        if not isinstance(d, dict):
            continue
        for g in d.get("minecraft:geometry") or []:
            geometry[g["description"]["identifier"]] = g
        controllers.update(d.get("render_controllers") or {})
        if rel.startswith("entity/"):
            desc = (d.get("minecraft:client_entity") or {}).get("description") or {}
            entities[desc.get("identifier", "").split(":")[-1]] = desc
        elif rel.startswith("attachables/"):
            desc = (d.get("minecraft:attachable") or {}).get("description") or {}
            worn[desc.get("identifier", "").split(":")[-1]] = desc
    models, block = os.path.join(assets, "models", "thing"), os.path.join(assets, "textures", "block", "thing")
    for d in (models, block):
        if os.path.isdir(d):
            shutil.rmtree(d)
        os.makedirs(d)
    index, copied = {}, {}

    def sprite(file):
        """The bundled entity texture as a block one, which any model may use."""
        if file not in copied:
            src = os.path.join(tex_out, file + ".png")
            copied[file] = os.path.isfile(src) and f"t{len(copied):03d}"
            if copied[file]:
                # One side that is no multiple of 16 costs every block in the game its mipmaps.
                with Image.open(src) as im:
                    k = next(k for k in (1, 2, 4, 8, 16) if not (im.width * k % 16 or im.height * k % 16))
                    out = im.convert("RGBA").resize((im.width * k, im.height * k), Image.Resampling.NEAREST)
                    out.save(os.path.join(block, copied[file] + ".png"), optimize=True)
        return copied[file]

    def blank(tex):
        file = os.path.join(tex_out, tex[len("textures/"):] + ".png")
        if not os.path.isfile(file):
            return False
        with Image.open(file) as im:
            return im.convert("RGBA").getchannel("A").getextrema()[1] == 0

    for name in THINGS + WORN:
        desc = (worn if name in WORN else entities).get(name)
        if not desc:
            print("thing without an entity file:", name)
            continue
        pairs = thing_pairs(desc, controllers, name in WORN)
        if name in WORN:
            # No blank, and no shine or outline: the mod draws those itself.
            pairs = {(g, t) for g, t in pairs if t in sizes and t not in layered and not blank(t)}
        if name == "armor_stand":
            # Its file also describes the player's items: only the stand's own body is wanted.
            pairs = {(desc["geometry"]["default"], desc["textures"]["default"].lower())}
        for geo, tex in sorted(pairs):
            g = geometry.get(geo)
            if not g or tex not in sizes:
                print(f"thing {name}: no {geo if not g else tex}")
                continue
            w, h, flag = sizes[tex]
            variants = [""] + (["__o"] if flag == 2 else []) + (["__g"] if tex + "__g" in sizes else [])
            for bone in g["bones"]:
                if not bone.get("cubes") and not bone.get("texture_meshes") or bone["name"] in ("bottom_above", "bottom_below"):
                    continue
                alone = {k: v for k, v in bone.items() if k not in ("parent", "binding", "locators")}
                one = {"minecraft:geometry": [{"description": g["description"], "bones": [alone]}]}
                for v in variants:
                    key = f"{geo}|{bone['name'].lower()}|{tex}{v}"
                    if key in index:
                        continue
                    file = tex[len("textures/"):] + v
                    textures = {}
                    if max(w, h) > MAX_SIDE:
                        for ty in range(0, h, MAX_SIDE):
                            for tx in range(0, w, MAX_SIDE):
                                at = f"t{tx // MAX_SIDE}_{ty // MAX_SIDE}"
                                if s := sprite(f"{file}__{at}"):
                                    textures[at] = f"{NS}:block/thing/{s}"
                    elif s := sprite(file):
                        textures["t"] = f"{NS}:block/thing/{s}"
                    if not textures:
                        print("thing texture not bundled:", file)
                        continue
                    model = {"loader": f"{NS}:bone", "textures": textures, "size": [w, h], "geo": json.dumps(one, separators=(",", ":"))}
                    if bone.get("texture_meshes"):
                        with Image.open(os.path.join(tex_out, file + ".png")) as im:
                            a = im.convert("RGBA").getchannel("A")
                        model["solid"] = "".join("1" if p >= 128 else "0" for p in a.tobytes())
                    index[key] = f"m{len(index):04d}"
                    even = name in WORN + EVEN or v == "__g"
                    # What is as bright from every side has a model for each way up it can be drawn
                    # (`upward` in glow.rs).
                    for up in [""] + list(range(6)) * even:
                        # Numbered in one row: the mod registers them by their count alone (`models` in things.rs).
                        at = f"m{len(index):04d}" if up != "" else index[key]
                        if up != "":
                            index[f"{key}#{up}"] = at
                            model["up"] = up
                        with open(os.path.join(models, at + ".json"), "w", encoding="utf-8") as f:
                            f.write(json.dumps(model, separators=(",", ":")))
    with open(os.path.join(assets, "ans", "things.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(index, separators=(",", ":"), sort_keys=True))

    # In the game's own namespace, only what this function writes.
    game = game_assets(assets)
    if os.path.isdir(game):
        shutil.rmtree(game)
    empty = Image.new("RGBA", (16, 16), (0, 0, 0, 0))
    drawn = {key.split("#")[0].split("|")[2] for key in index}
    wooden = [f"{('boat', 'chest_boat')[i]}/{w}" for w, t in BOATS.items() for i in (0, 1) if f"textures/entity/boat/{t[i]}" in drawn]
    for t in EMPTIED + wooden + [f"cushion/{c}_cushion" for c in COLOURS]:
        p = os.path.join(game, "textures", "entity", t + ".png")
        os.makedirs(os.path.dirname(p), exist_ok=True)
        empty.save(p)
    # The fangs have no model in the pack, only a picture for Bedrock's, which is Java's too.
    p = os.path.join(game, "textures", "entity", "illager", "evoker_fangs.png")
    os.makedirs(os.path.dirname(p), exist_ok=True)
    if os.path.isfile(os.path.join(tex_out, "oreville", "ans", "cwx.png")):
        shutil.copy2(os.path.join(tex_out, "oreville", "ans", "cwx.png"), p)
    os.makedirs(os.path.join(game, "equipment"), exist_ok=True)
    for tier, layers in EQUIPMENT.items():
        with open(os.path.join(game, "equipment", tier + ".json"), "w", encoding="utf-8") as f:
            f.write(json.dumps({"layers": layers}))
    os.makedirs(os.path.join(game, "items"), exist_ok=True)
    for item in THROWN:
        node = {"type": "minecraft:model", "model": f"minecraft:item/{item}"}
        if item in ("splash_potion", "lingering_potion"):
            node["tints"] = [{"type": "minecraft:potion", "default": -13083194}]
        with open(os.path.join(game, "items", item + ".json"), "w", encoding="utf-8") as f:
            f.write(json.dumps({"model": {"type": f"{NS}:thrown", "models": {"item": node}}}))
    lone_draws(entities, index, models, assets)
    print(f"{len(index)} models for {len(THINGS)} things and {len(WORN)} pieces of armour, {sum(1 for c in copied.values() if c)} textures")
    return sorted(index.values())


COLOURS = """white orange magenta light_blue yellow lime pink gray light_gray cyan purple blue brown
green red black""".split()


def game_folder():
    """The game's own `assets/minecraft` (its item textures may be named), or None."""
    if len(sys.argv) > 5:
        return os.path.dirname(os.path.dirname(os.path.abspath(sys.argv[5])))
    return next(iter(sorted(glob.glob(os.path.join(
        os.environ.get("APPDATA", ""), "horizon-launcher", "versions", "nightly-*", ".local",
        "horizon-client", "*", "assets", "minecraft")), reverse=True)), None)


def lone_draws(entities, index, models, assets):
    """The wither's skull has its own patch of the wither's texture, which is cleared. So is a
    thrown trident's texture, and the one in a hand becomes the pack's."""
    java, game = game_folder(), game_assets(assets)

    def at(*rel):
        return os.path.join(java or "", *rel)

    def own(*rel):
        p = os.path.join(game, *rel)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        return p

    needs = [at("items", "trident.json"), at("textures", "entity", "wither", "wither.png"),
             at("models", "item", "trident_in_hand.json"), at("models", "item", "trident_throwing.json"),
             at("textures", "entity", "trident", "trident.png")]
    if not all(os.path.isfile(p) for p in needs):
        print("the game's own files are not here: thrown tridents and wither skulls are drawn twice")
        return
    for name in ("wither.png", "wither_invulnerable.png"):
        with Image.open(at("textures", "entity", "wither", name)) as im:
            im = im.convert("RGBA")
        k = im.width // 64
        im.paste((0, 0, 0, 0), (0, 35 * k, 32 * k, 51 * k))
        im.save(own("textures", "entity", "wither", name))

    desc = entities.get("thrown_trident") or {}
    geo, tex = (desc.get(k, {}).get("default", "") for k in ("geometry", "textures"))
    parts = [m for key, m in sorted(index.items()) if key.startswith(geo + "|") and key.endswith("|" + tex.lower())]
    if not parts:
        print("no trident to hold")
        return
    held = {}
    for pose in ("trident_in_hand", "trident_throwing"):
        with open(at("models", "item", pose + ".json"), encoding="utf-8") as f:
            display = json.load(f)["display"]
        held[f"minecraft:item/{pose}"] = []
        for i, part in enumerate(parts):
            with open(os.path.join(models, part + ".json"), encoding="utf-8") as f:
                model = json.load(f)
            model.update(held=1, display=display, gui_light="front")
            model["textures"]["particle"] = "minecraft:item/trident"
            with open(os.path.join(models, f"{pose}_{i}.json"), "w", encoding="utf-8") as f:
                f.write(json.dumps(model, separators=(",", ":")))
            held[f"minecraft:item/{pose}"].append({"type": "minecraft:model", "model": f"{NS}:thing/{pose}_{i}"})

    def swap(node):
        if isinstance(node, list):
            return [swap(n) for n in node]
        if not isinstance(node, dict):
            return node
        if node.get("type") == "minecraft:special":
            return {"type": "minecraft:composite", "models": held[node["base"]]}
        # The turn is in the model (`held`).
        return {k: swap(v) for k, v in node.items() if k != "transformation"}

    with open(at("items", "trident.json"), encoding="utf-8") as f:
        item = swap(json.load(f))
    with open(own("items", "trident.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(item))
    with Image.open(at("textures", "entity", "trident", "trident.png")) as im:
        Image.new("RGBA", im.size).save(own("textures", "entity", "trident", "trident.png"))


# The game's name of the item an inventory picture of the pack is for, where they differ.
CORALS = dict(blue="tube", pink="brain", purple="bubble", red="fire", yellow="horn")
CARRIED = dict(
    deadbush="dead_bush", dripstone="pointed_dripstone", eyeblossom_blooming="open_eyeblossom", eyeblossom_dormant="closed_eyeblossom",
    mushroom_brown="brown_mushroom", mushroom_red="red_mushroom", paeonia="peony", sapling_roofed_oak="dark_oak_sapling",
    trip_wire="tripwire_hook", web="cobweb", amethyst_bud_large="large_amethyst_bud", amethyst_bud_medium="medium_amethyst_bud",
    amethyst_bud_small="small_amethyst_bud",
    **{f"tulip_{c}": f"{c}_tulip" for c in ("orange", "pink", "red", "white")},
    **{f"sapling_{w}": f"{w}_sapling" for w in ("acacia", "birch", "jungle", "oak", "spruce")},
    **{f"coral_{a}_{c}{d}": f"{'dead_' if d else ''}{n}_coral{'_fan' if a == 'fan' else ''}"
       for c, n in CORALS.items() for a in ("fan", "plant") for d in ("", "_dead")})


def carried_icons(roots, assets):
    """The pack's own pictures of flowers, torches, rails and the like in a slot or a hand, where
    the game shows the block's texture."""
    java, game = game_folder(), game_assets(assets)
    textures, models = os.path.join(assets, "textures", "item", "carried"), os.path.join(assets, "models", "carried")
    for d in (textures, models):
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
    files = {os.path.basename(f)[:-len("_carried.png")]: f
             for root in roots for f in glob.glob(os.path.join(glob.escape(root), "textures", "blocks", "carried", "*_carried.png"))}
    done, skipped = 0, []
    for name, file in sorted(files.items()):
        item = CARRIED.get(name, name)
        ids = [i for i in (item, "waxed_" + item) if java and os.path.isfile(os.path.join(java, "items", i + ".json"))]
        with Image.open(file) as im:
            if not ids or im.width != im.height:
                skipped.append(name)
                continue
            im.convert("RGBA").save(os.path.join(textures, item + ".png"), optimize=True)
        model = {"parent": "minecraft:item/generated", "textures": {"layer0": f"{NS}:item/carried/{item}"}}
        original = os.path.join(java, "models", "item", item + ".json")
        if os.path.isfile(original):
            with open(original, encoding="utf-8") as f:
                display = json.load(f).get("display")
            if display:
                model["display"] = display
        with open(os.path.join(models, item + ".json"), "w", encoding="utf-8") as f:
            json.dump(model, f)
        os.makedirs(os.path.join(game, "items"), exist_ok=True)
        for i in ids:
            with open(os.path.join(game, "items", i + ".json"), "w", encoding="utf-8") as f:
                json.dump({"model": {"type": "minecraft:model", "model": f"{NS}:carried/{item}"}}, f)
        done += 1
    print(f"{done} item pictures, not used: {', '.join(skipped) or 'none'}")


def vanilla_particles(tex_roots, assets):
    """The game's own particles in the pack's look: its sprites, for the particles the pack
    changes. How they move and are tinted stays Java's."""
    game = game_assets(assets)
    out, lists = os.path.join(game, "textures", "particle"), os.path.join(game, "particles")
    for d in (out, lists):
        os.makedirs(d, exist_ok=True)

    def cut(tex, cols, rows, picks):
        im = open_texture(tex_roots, "textures/" + tex)
        if im is None:
            print("particle texture not in the pack:", tex)
            return []
        w, h = im.size[0] / cols, im.size[1] / rows
        return [im.crop((round(x * w), round(y * h), round((x + 1) * w), round((y + 1) * h))) for x, y in picks]

    def sheet(*picks):
        return cut("particle/particles", 16, 16, picks)

    def row(n, y=0):
        return [(x, y) for x in range(n)]

    def column(n):
        return [(0, y) for y in range(n)]

    # The pack draws a hit's and a splash's bits as plain squares.
    square = Image.new("RGBA", (8, 8))
    square.paste((255, 255, 255, 255), (3, 3, 5, 5))
    smoke = cut("particle/campfire_smoke", 1, 12, column(12))
    glowing = cut("particle/glowing", 1, 1, [(0, 0)])
    puffs = cut("particle/dust", 9, 2, row(9))
    letters = cut("particle/galactic_alphabet", 5, 5, [(i % 5, i // 5) for i in range(25)])
    green = cut("particle/glowing_green", 1, 1, [(0, 0)])
    # A particle's own list of sprites, where it shares the game's with others.
    for name, ims in {
        "crit": [square], "enchanted_hit": [square], "splash": [square], "fishing": [square],
        "rain": [Image.new("RGBA", (8, 8))],  # the mod draws the pack's (`fx::rain`)
        "happy_villager": green, "composter": green,
        "portal": glowing, "reverse_portal": glowing,
        "entity_effect": cut("particle/glowing_smol", 1, 1, [(0, 0)]),
        "effect": puffs, "instant_effect": puffs,
        "campfire_cosy_smoke": smoke, "campfire_signal_smoke": smoke,
        "heart": cut("particle/pop_heart", 17, 1, [(9, 0)]),
        "enchant": letters,
        "glow": cut("particle/glow_squid_sparkle", 1, 10, column(10)),
        "firefly": cut("oreville/ans/dge", 1, 1, [(0, 0)]),
        "flame": sheet((0, 3)), "small_flame": sheet((0, 3)), "soul_fire_flame": sheet((2, 3)),
        "copper_fire_flame": sheet((4, 7)), "lava": sheet((1, 3)), "angry_villager": sheet((1, 5)),
        "note": sheet((0, 4)), "bubble": sheet((0, 2)), "sulfur_bubbles": sheet((2, 2)),
        "electric_spark": sheet((2, 6)),
        "orange_poplar_leaves": cut("particle/orange_poplar_leaves_atlas", 4, 1, row(4)),
        "red_poplar_leaves": cut("particle/red_poplar_leaves_atlas", 4, 1, row(4)),
        "yellow_poplar_leaves": cut("particle/yellow_poplar_leaves_atlas", 4, 1, row(4)),
        "tinted_leaves": cut("particle/biome_tinted_leaves_atlas", 4, 3, [(i % 4, i // 4) for i in range(12)]),
        "pale_oak_leaves": cut("particle/pale_oak_leaves_atlas", 4, 3, [(i % 4, i // 4) for i in range(12)]),
        "geyser_base": cut("particle/geyser_base", 1, 8, column(8)),
        "geyser_plume": cut("particle/geyser_plume", 1, 8, column(8)),
        "geyser_poof": cut("particle/geyser_poof", 1, 8, column(8)),
        "noxious_gas": cut("particle/noxious_gas", 1, 8, column(8)),
    }.items():
        if not ims:
            continue
        for i, im in enumerate(ims):
            im.save(os.path.join(out, f"ans_{name}_{i}.png"))
        with open(os.path.join(lists, name + ".json"), "w", encoding="utf-8") as f:
            json.dump({"textures": [f"minecraft:ans_{name}_{i}" for i in range(len(ims))]}, f)


def main():
    pack, subpack, mod, original = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
    assets = os.path.join(mod, "assets", NS)
    ans = os.path.join(assets, "ans")
    tex_out = os.path.join(assets, "textures", "entity")
    lang_dir, fx_out = os.path.join(assets, "lang"), os.path.join(assets, "textures", "block")
    shader_dir = os.path.join(assets, "shaders", "pipeline")
    for d in (ans, tex_out, lang_dir, fx_out, shader_dir):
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
    boats(records)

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
            f.write(json.dumps({"files": b}, separators=(",", ":"), ensure_ascii=False))

    # Pack settings (1.13+: `q.is_pack_setting_selected` / `_enabled`): for the game's
    # settings screen (`settings_menu`).
    labels = {}
    try:
        with open(os.path.join(original, "texts", "en_US.lang"), encoding="utf-8") as f:
            for line in f:
                key, sep, text = line.partition("=")
                if sep:
                    labels[key.strip()] = text.split("\t")[0].strip()
    except OSError:
        pass
    menu, lang = [], {}
    try:
        menu, lang = settings_menu(read_json(os.path.join(original, "manifest.json")), labels)
    except Exception as e:
        errors.append(f"manifest settings: {e}")
    with open(os.path.join(lang_dir, "en_us.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(lang, ensure_ascii=False, indent=1))
    kinds = material_kinds(roots)
    originals = [original] + ([os.path.join(original, "subpacks", subpack)] if subpack else [])
    layers, glints = layer_textures(records, kinds)
    sheets, where = fx_sheets(records, originals, fx_out, layers)
    carried_icons(originals, assets)
    with open(os.path.join(ans, "fx.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(where, separators=(",", ":"), sort_keys=True))
    with open(os.path.join(shader_dir, "fx.wgsl"), "w", encoding="utf-8", newline="\n") as f:
        f.write(FX_SHADER)
    with open(os.path.join(shader_dir, "glint.wgsl"), "w", encoding="utf-8", newline="\n") as f:
        f.write(GLINT_SHADER)
    with open(os.path.join(shader_dir, "sky.wgsl"), "w", encoding="utf-8", newline="\n") as f:
        f.write(SKY_SHADER)
    # A see-through quad for the first-person hand, which the pipelines' quads lie behind.
    os.makedirs(os.path.join(assets, "models", "fx"), exist_ok=True)
    with open(os.path.join(assets, "models", "fx", "pane.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(PANE_MODEL))
    Image.new("RGBA", (16, 16), (255, 255, 255, 254)).save(os.path.join(fx_out, "fx_pane.png"))
    print(f"{len(where)} particle textures on {sheets} sheets")
    print(f"{len(menu)} pack settings")

    # Material kinds. Bedrock's opaque entity materials ignore texture alpha (entity_emissive
    # uses it as a glow mask, entity_change_color as a tint mask), but Java cuts out
    # low-alpha pixels, so textures drawn with them ship with full alpha.
    for n in VANILLA_GLOW:
        kinds.setdefault(n, "cutout_glow")
    # Beside them "@material" (`material_flags`) and "*texture", a glint's brightest colour.
    extra = {"@" + n: f for n, f in FLAGS.items()}
    for t in glints:
        im = open_texture(originals, t)
        if im:
            r, g, b = max(im.convert("RGB").resize((min(im.size[0], 128), min(im.size[1], 128))).getdata(), key=sum)
            if r + g + b > 12:
                extra["*" + t] = f"{r / 255:.3f},{g / 255:.3f},{b / 255:.3f}"
    with open(os.path.join(ans, "materials.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(kinds | extra, separators=(",", ":"), sort_keys=True))
    # Stencil: "w" materials write it, "n" ones draw only where it was not written (outline
    # shells round a glow squid's body); the mod skips "n" parts of a mob that also draws a "w".
    with open(os.path.join(ans, "stencil.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(STENCIL, separators=(",", ":"), sort_keys=True))
    tex_use = {}  # texture path -> set of kinds it is drawn with
    glow_tex = set()
    mixed_tex = set()
    additive_tex = set()
    ealpha_tex = set()
    dissolve_tex = set()
    attachable_ids = set()
    controllers = {}
    for rel, d in records:
        if isinstance(d, dict) and isinstance(d.get("render_controllers"), dict):
            controllers.update(d["render_controllers"])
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
        if isinstance(texs, dict) and isinstance(desc.get("materials"), dict):
            for t, m in listed_pairs(desc, controllers):
                if kinds.get(m) in ("opaque", "opaque_emissive"):
                    tex_use.setdefault(t.lower(), set()).add(kinds[m])
        if isinstance(texs, dict):
            # What a dying dragon breaks up by, under its name in both games' own packs.
            if any("dissolve_layer0" in m for m in mats.values() if isinstance(m, str)) and isinstance(texs.get("exploding"), str):
                dissolve_tex.add(texs["exploding"].lower())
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

    # Only textures the mod can draw: those a file names, items' and armour's. The rest (blocks,
    # screens, paintings...) is most of the pack, and every file makes building the mod slower.
    named = set()

    def find_named(v):
        if isinstance(v, str):
            if v.lower().startswith("textures/"):
                named.add(v.lower())
        elif isinstance(v, (list, dict)):
            for x in v.values() if isinstance(v, dict) else v:
                find_named(x)

    find_named([d for _, d in records])

    def drawn(rel):
        if "textures/" + rel in named:
            return True
        return rel.startswith(("items/", "trims/", "entity/")) and not rel.endswith(("_mers", "_normal", "_heightmap"))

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
                if not drawn(rel):
                    continue
                dst = os.path.join(tex_out, rel + ".png")
                os.makedirs(os.path.dirname(dst), exist_ok=True)
                try:
                    with Image.open(src) as im:
                        im = clear_blank(im.convert("RGBA"))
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
                        if "textures/" + rel in dissolve_tex and max(im.size) <= MAX_SIDE:
                            # The other way round, `__m`: Java's dissolve takes the high alphas first.
                            g = im.copy()
                            g.putalpha(im.getchannel("A").point(lambda v: 255 - v))
                            g.save(os.path.join(tex_out, rel + "__m.png"), optimize=True)
                            sizes["textures/" + rel + "__m"] = size + [0]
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
                        if key in ealpha_tex and any(im.getchannel("A").histogram()[1:128]):
                            # Emissive-alpha parts draw any alpha above 0 solid; this texture kept
                            # its faint texels for another use (a potion's liquid), so those parts
                            # get their own solid copy, `__e` (the lantern's panes, on an atlas).
                            e = orig.copy()
                            e.putalpha(orig.getchannel("A").point(lambda v: 255 if v else 0))
                            save_tiles(e, os.path.join(tex_out, rel + "__e"))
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
        f.write(json.dumps(sizes, separators=(",", ":"), sort_keys=True))
    with open(os.path.join(ans, "mob_masks.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(mob_masks, separators=(",", ":"), sort_keys=True))
    print(f"{len(mob_masks)} mob masks, {sum('__k' in k for k in sizes)} trim shades, "
          f"{sum(k.endswith('__e') for k in sizes)} emissive copies")
    things = write_things(records, {t for t, hows in layers.items() if hows & {"whole", "soft", "flat"}}, sizes, tex_out, assets)
    vanilla_particles(tex_roots, assets)
    write_biomes(original, subpack, ans)
    with open(os.path.join(ans, "register.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps({"sheets": sheets, "settings": menu, "things": len(things)}, separators=(",", ":")))

    # Pixel masks for the item sprites A&S draws as `texture_meshes`, so the mod can give them
    # Java's 1-pixel thickness (side faces where a solid pixel borders an empty one). Vanilla
    # item textures come from the game's own assets (Bedrock's `gold_`/`wood_` names are
    # Java's `golden_`/`wooden_`); A&S's own small textures from the pack.
    java_items = os.path.join(game_folder(), "textures", "item") if game_folder() else ""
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
        big = not src and "over" in layers.get(t, ())
        if big:
            src = next((c for root in reversed(originals) for ext in (".png", ".tga") if os.path.isfile(c := os.path.join(root, t + ext))), None)
        if not src:
            continue
        try:
            with Image.open(src) as im:
                im = im.convert("RGBA")
                w, h = im.size
                a = im.getchannel("A").tobytes()
                if big:
                    # Four pixels to a digit, each row filled up.
                    rows = (a[y * w:(y + 1) * w] for y in range(h))
                    masks[t] = [w, h, "x" + "".join("".join(f"{sum((v >= 26) << (3 - i) for i, v in enumerate(row[x:x + 4])):x}" for x in range(0, w, 4)) for row in rows)]
                    if w * h <= 384 * 256:
                        # Armour's sheets: the hand shows their glint and shine by these too.
                        rgb = im.convert("RGB").tobytes()
                        masks[t].append("".join(rgb[i * 3:i * 3 + 3].hex() for i, v in enumerate(a) if v >= 26))
                else:
                    masks[t] = [w, h, "".join("1" if v >= 128 else "0" for v in a)]
                    if 1 < w * h <= 1024:
                        # And the solid texels' colours, for the glint on what the hand holds.
                        rgb = im.convert("RGB").tobytes()
                        masks[t].append("".join(rgb[i * 3:i * 3 + 3].hex() for i, v in enumerate(a) if v >= 128))
        except Exception as e:
            errors.append(f"{src}: {e}")
    with open(os.path.join(ans, "masks.json"), "w", encoding="utf-8") as f:
        f.write(json.dumps(masks, separators=(",", ":"), sort_keys=True))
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
