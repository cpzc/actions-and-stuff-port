"""Build the Java resource pack (Actions & Stuff's look for Java's own textures) from your own pack.

    python -I tools/build_resource_pack.py <pack.mcpack | pack.zip | pack folder>
        [--mode icons|all] [--subpack SP2] [--game 26.4.1] [--java DIR] [--out FILE.zip] [--keep DIR]

Modes:
  icons  item icons only
  all    item icons plus blocks, block entities, particles, sky and world textures,
         random block variants, and the GUI/HUD (the default)

This started as a port of an earlier PowerShell builder. It needs only Pillow, so the build page runs it in the browser
with Pyodide. Java's own textures, blockstates and models (for names, sizes, .mcmeta files
and the variant models) come from a local Horizon install if there is one, else from the
--game client jar on Mojang's servers, or from --java (an assets/minecraft folder).

The result is dist/Actions-and-Stuff-Java.zip (dist/Actions-and-Stuff-Java-icons.zip in
icons mode). The notes, and the Java textures left vanilla, go to build-work/resource-pack-log.txt.
"""
import argparse
import glob
import importlib.util
import io
import json
import os
import re
import struct
import sys
import zipfile
from array import array

from PIL import Image

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TOOLS = os.path.join(ROOT, "tools")
WORK = os.path.join(ROOT, "build-work")

# Pack handling, the Mojang download and the browser/desktop switch are shared with the mod build.
_spec = importlib.util.spec_from_file_location("build_from_mcpack", os.path.join(TOOLS, "build_from_mcpack.py"))
bfm = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bfm)
step, fail, fetch, IN_BROWSER = bfm.step, bfm.fail, bfm.fetch, bfm.IN_BROWSER


# ============================================================== images
# Pixels are kept as ints in the byte order of Pillow's "RGBA" raw data read as native
# uint32 (little-endian on every platform this runs on): R | G<<8 | B<<16 | A<<24.
# Every helper mirrors Img.cs pixel for pixel.

def rgba(r, g, b, a=255):
    return r | (g << 8) | (b << 16) | (a << 24)


def C(hexargb):
    v = int(hexargb, 16)
    return rgba((v >> 16) & 255, (v >> 8) & 255, v & 255, (v >> 24) & 255)


def A_(v):
    return v >> 24


TRANSPARENT = rgba(255, 255, 255, 0)   # System.Drawing's Color.Transparent
CLEAR = 0                              # Color.FromArgb(0, 0, 0, 0)


class Img:
    __slots__ = ("w", "h", "px")

    def __init__(self, w, h, px=None):
        self.w, self.h = w, h
        self.px = px if px is not None else [0] * (w * h)

    def get(self, x, y):
        return self.px[y * self.w + x]

    def set(self, x, y, v):
        self.px[y * self.w + x] = v


class Missing(Exception):
    """A source texture the step needs is not in the pack."""


def _pixels(raw):
    a = array("I")
    a.frombytes(raw)
    if sys.byteorder == "big":
        a.byteswap()
    return a.tolist()


def load(path):
    if path is None or not os.path.isfile(path):
        raise Missing(path)
    if path.lower().endswith(".tga"):
        return load_tga(path)
    with Image.open(path) as im:
        keyed = im.mode in ("L", "RGB") and "transparency" in im.info
        im = im.convert("RGBA")
        px = _pixels(im.tobytes())
        if keyed:   # System.Drawing reads colour-keyed pixels as 0,0,0,0
            px = [p if p >> 24 else 0 for p in px]
        return Img(im.width, im.height, px)


def load_tga(path):
    """Uncompressed or RLE true-colour TGA (24/32 bit), like Img.LoadTga."""
    with open(path, "rb") as f:
        d = f.read()
    id_len, typ = d[0], d[2]
    w, h = d[12] | (d[13] << 8), d[14] | (d[15] << 8)
    bpp = d[16] // 8
    top_down = (d[17] & 0x20) != 0
    p = 18 + id_len + (((d[5] | (d[6] << 8)) * (d[7] // 8)) if d[1] == 1 else 0)
    total = w * h
    px = [0] * total
    n = 0

    def read(p):
        a = d[p + 3] if bpp == 4 else 255
        return rgba(d[p + 2], d[p + 1], d[p], a)

    if typ == 2:
        while n < total:
            px[n] = read(p)
            p += bpp
            n += 1
    elif typ == 10:
        while n < total:
            hdr = d[p]
            p += 1
            cnt = (hdr & 0x7F) + 1
            if hdr & 0x80:
                c = read(p)
                p += bpp
                for _ in range(cnt):
                    px[n] = c
                    n += 1
            else:
                for _ in range(cnt):
                    px[n] = read(p)
                    p += bpp
                    n += 1
    else:
        raise Exception(f"Unsupported TGA type {typ}: {path}")
    if top_down:
        return Img(w, h, px)
    out = []
    for y in range(h - 1, -1, -1):
        out.extend(px[y * w:(y + 1) * w])
    return Img(w, h, out)


def png_bytes(b):
    a = array("I", b.px)
    if sys.byteorder == "big":
        a.byteswap()
    im = Image.frombytes("RGBA", (b.w, b.h), a.tobytes())
    buf = io.BytesIO()
    im.save(buf, "PNG")
    return buf.getvalue()


def blank(w, h):
    return Img(w, h)


def crop(s, x, y, w, h):
    b = blank(w, h)
    for j in range(h):
        sy = y + j
        if sy < 0 or sy >= s.h:
            continue
        for i in range(w):
            sx = x + i
            if 0 <= sx < s.w:
                b.px[j * w + i] = s.px[sy * s.w + sx]
    return b


def scale(s, w, h):
    """Nearest-neighbour resize."""
    b = blank(w, h)
    for j in range(h):
        row = (j * s.h // h) * s.w
        for i in range(w):
            b.px[j * w + i] = s.px[row + i * s.w // w]
    return b


def put(dst, src, x, y):
    """Overwrite (no blending) src onto dst at (x, y)."""
    for j in range(src.h):
        dy = y + j
        if dy < 0 or dy >= dst.h:
            continue
        for i in range(src.w):
            dx = x + i
            if 0 <= dx < dst.w:
                dst.px[dy * dst.w + dx] = src.px[j * src.w + i]


def fill(b, x, y, w, h, c):
    for j in range(y, y + h):
        for i in range(x, x + w):
            if 0 <= i < b.w and 0 <= j < b.h:
                b.px[j * b.w + i] = c


def clear(b, x, y, w, h):
    fill(b, x, y, w, h, CLEAR)


def nine(s, l, t, r, bt, w, h):
    """Stretch a nine-slice source to w x h; edges and centre are tiled."""
    b = blank(w, h)
    sw, sh = s.w, s.h
    cw, ch = sw - l - r, sh - t - bt

    def clamp(v, hi):
        return max(0, min(hi - 1, v))
    for y in range(h):
        if y < t:
            sy = y
        elif y >= h - bt:
            sy = sh - (h - y)
        else:
            sy = t + ((y - t) % ch if ch > 0 else 0)
        sy = clamp(sy, sh)
        for x in range(w):
            if x < l:
                sx = x
            elif x >= w - r:
                sx = sw - (w - x)
            else:
                sx = l + ((x - l) % cw if cw > 0 else 0)
            b.px[y * w + x] = s.px[sy * sw + clamp(sx, sw)]
    return b


def nine1(s, border, w, h):
    return nine(s, border, border, border, border, w, h)


def tint(s, c):
    cr, cg, cb = c & 255, (c >> 8) & 255, (c >> 16) & 255
    out = []
    for p in s.px:
        out.append(rgba((p & 255) * cr // 255, ((p >> 8) & 255) * cg // 255, ((p >> 16) & 255) * cb // 255, p >> 24))
    return Img(s.w, s.h, out)


def _f32(x):
    return struct.unpack("f", struct.pack("f", x))[0]


def bright(s, f):
    # C#: (int)(v * f) in float32, clamped to 0..255.
    f = _f32(f)
    k = [max(0, min(255, int(_f32(v * f)))) for v in range(256)]
    out = []
    for p in s.px:
        out.append(k[p & 255] | (k[(p >> 8) & 255] << 8) | (k[(p >> 16) & 255] << 16) | (p & 0xFF000000))
    return Img(s.w, s.h, out)


def gray(s):
    out = []
    for p in s.px:
        g = ((p & 255) * 30 + ((p >> 8) & 255) * 59 + ((p >> 16) & 255) * 11) // 100
        out.append(rgba(g, g, g, p >> 24))
    return Img(s.w, s.h, out)


def alpha_band(s, lo, hi):
    """Keep pixels whose alpha is in [lo, hi], made opaque."""
    out = []
    for p in s.px:
        out.append((p | 0xFF000000) if lo <= (p >> 24) <= hi else 0)
    return Img(s.w, s.h, out)


def rotate_cw(s):
    b = blank(s.h, s.w)
    for y in range(s.h):
        for x in range(s.w):
            b.px[x * b.w + (s.h - 1 - y)] = s.px[y * s.w + x]
    return b


def remap(s, pal):
    """Recolour a Java GUI texture to another palette and restyle panel bevels (Img.Remap).
    pal = outline, highlight, panel, right edge, shadow, slot, slot shadow, slot highlight."""
    w, h, px = s.w, s.h, s.px
    K, Wt, G5, G8, G3, GC = C("ff000000"), C("ffffffff"), C("ff555555"), C("ff8b8b8b"), C("ff373737"), C("ffc6c6c6")
    simple = {GC: pal[2], G8: pal[5], G3: pal[6], K: pal[0]}

    def at(x, y):
        return 0 if (x < 0 or y < 0 or x >= w or y >= h) else px[y * w + x]
    out = list(px)
    for i, p in enumerate(px):
        c = simple.get(p)
        if c is not None:
            out[i] = c
            continue
        if p == Wt:
            x, y = i % w, i // w
            if at(x - 1, y) == G8 or at(x, y - 1) == G8:
                out[i] = pal[7]
            elif (at(x, y - 1) == Wt and at(x, y - 2) == K) or (at(x - 1, y) == Wt and at(x - 2, y) == K):
                out[i] = pal[2]
            else:
                out[i] = pal[1]
        elif p == G5:
            x, y = i % w, i // w
            r1 = at(x + 1, y)
            d1 = at(x, y + 1)
            right = r1 == K or (r1 == G5 and at(x + 2, y) == K)
            bottom = d1 == K or (d1 == G5 and at(x, y + 2) == K)
            if right and not bottom:
                out[i] = pal[3] if r1 == K else pal[2]
            else:
                out[i] = pal[4]
    return Img(w, h, out)


# ---- block-entity layout conversions (rectangles in the source's base resolution, scaled by k)

def blit(dst, src, sx, sy, w, h, dx, dy, mode, k):
    """Copy a w*h rectangle. mode: 0 as is, 1 flipped top-bottom, 2 turned 180 degrees."""
    sx *= k; sy *= k; w *= k; h *= k; dx *= k; dy *= k
    for y in range(h):
        uy = y if mode == 0 else h - 1 - y
        if sy + uy >= src.h or dy + y >= dst.h:
            continue
        for x in range(w):
            ux = w - 1 - x if mode == 2 else x
            if sx + ux >= src.w or dx + x >= dst.w:
                continue
            dst.px[(dy + y) * dst.w + dx + x] = src.px[(sy + uy) * src.w + sx + ux]


def chest_box(dst, src, u, v, w, h, d, k):
    blit(dst, src, u + d + w, v, w, d, u + d, v, 1, k)
    blit(dst, src, u + d, v, w, d, u + d + w, v, 1, k)
    blit(dst, src, u, v + d, d, h, u, v + d, 2, k)
    blit(dst, src, u + d + w, v + d, d, h, u + d + w, v + d, 2, k)
    blit(dst, src, u + 2 * d + w, v + d, w, h, u + d, v + d, 2, k)
    blit(dst, src, u + d, v + d, w, h, u + 2 * d + w, v + d, 2, k)


def chest_single(old):
    k = old.w // 64
    o = blank(64 * k, 64 * k)
    chest_box(o, old, 0, 0, 14, 5, 14, k)
    chest_box(o, old, 0, 19, 14, 10, 14, k)
    chest_box(o, old, 0, 0, 2, 4, 1, k)
    return o


def chest_double(old, left):
    k = old.w // 128
    full = blank(128 * k, 64 * k)
    chest_box(full, old, 0, 0, 30, 5, 14, k)
    chest_box(full, old, 0, 19, 30, 10, 14, k)
    chest_box(full, old, 0, 0, 2, 4, 1, k)
    o = blank(64 * k, 64 * k)
    a, b = (0, 15) if left else (15, 0)
    for v, h in ((0, 5), (19, 10)):
        blit(o, full, 14 + a, v, 15, 14, 14, v, 0, k)
        blit(o, full, 44 + a, v, 15, 14, 29, v, 0, k)
        blit(o, full, 14 + a, v + 14, 15, h, 14, v + 14, 0, k)
        blit(o, full, 58 + b, v + 14, 15, h, 43, v + 14, 0, k)
        if left:
            blit(o, full, 0, v + 14, 14, h, 0, v + 14, 0, k)
        else:
            blit(o, full, 44, v + 14, 14, h, 29, v + 14, 0, k)
    la, lb = (0, 1) if left else (1, 0)
    blit(o, full, 1 + la, 0, 1, 1, 1, 0, 0, k)
    blit(o, full, 3 + la, 0, 1, 1, 2, 0, 0, k)
    blit(o, full, 0, 1, 1, 4, 0, 1, 0, k)
    blit(o, full, 1 + la, 1, 1, 4, 1, 1, 0, k)
    blit(o, full, 3, 1, 1, 4, 2, 1, 0, k)
    blit(o, full, 4 + lb, 1, 1, 4, 3, 1, 0, k)
    return o


def bed_face(old, face, mask):
    k = old.w // 64
    n = 16 * k
    o = blank(n, n)

    def at(x, y):
        return old.px[min(y, old.h - 1) * old.w + min(x, old.w - 1)]
    foot = face.startswith("foot")
    z0 = (22 if foot else 6) * k
    if face.endswith("_up"):
        blit(o, old, 6, 22 if foot else 6, 16, 16, 0, 0, 0, k)
        return o
    if face == "down":
        blit(o, old, 28, 6, 16, 16, 0, 0, 0, k)
        return o
    for j in range(6 * k):
        for x in range(n):
            if face.endswith("_east"):
                c = at(6 * k - 1 - j, z0 + n - 1 - x)
            elif face.endswith("_west"):
                c = at(22 * k + j, z0 + x)
            else:
                c = at((6 if face == "head_north" else 22) * k + x, 6 * k - 1 - j)
            o.px[(7 * k + j) * n + x] = c
    if mask is not None:
        for y in range(13 * k, n):
            for x in range(n):
                mx, my = x * mask.w // n, y * mask.h // n
                if mask.px[my * mask.w + mx] >> 24 == 0:
                    continue
                o.px[y * n + x] = at(x % (3 * k), 41 * k + (y - 13 * k) % (3 * k))
    return o


def sign(old):
    k = old.w // 64
    o = blank(32 * k, 32 * k)
    for r in ((2, 2, 24, 12, 0, 2), (28, 2, 24, 12, 0, 16), (26, 2, 2, 12, 24, 2), (0, 2, 2, 12, 24, 16),
              (2, 0, 24, 2, 0, 0), (26, 0, 24, 2, 0, 28), (2, 16, 2, 14, 28, 0), (4, 16, 2, 14, 30, 0),
              (6, 16, 2, 14, 28, 16), (0, 16, 2, 14, 30, 16), (4, 14, 2, 2, 28, 30)):
        blit(o, old, *r, 0, k)
    return o


def hanging_sign(old):
    k = old.w // 64
    o = blank(32 * k, 32 * k)
    for r in ((2, 14, 14, 10, 2, 16), (18, 14, 14, 10, 18, 16), (0, 14, 2, 10, 0, 16), (16, 14, 2, 10, 16, 16),
              (2, 12, 14, 2, 2, 14), (16, 12, 14, 2, 2, 26),
              (4, 0, 16, 4, 0, 0), (20, 0, 16, 4, 0, 9), (4, 4, 16, 2, 0, 4), (24, 4, 16, 2, 0, 7),
              (20, 4, 4, 2, 16, 4), (0, 4, 4, 2, 16, 7),
              (0, 6, 3, 6, 22, 7), (6, 7, 3, 4, 28, 8), (14, 6, 12, 6, 20, 0)):
        blit(o, old, *r, 0, k)
    return o


# ============================================================== inputs

def pround(x):
    """PowerShell's [int] cast: round half to even (Python's round does the same)."""
    return int(round(x))


def read_json(path):
    with open(path, "rb") as f:
        text = f.read().decode("utf-8-sig", errors="replace")
    try:
        return json.loads(text)
    except ValueError:
        return json.loads("\n".join(l for l in text.splitlines() if not l.lstrip().startswith("//")))


class Pack:
    """The pack's textures folder with the subpack's on top (as Bedrock layers them).
    Looked up without regard to case, like the Windows file system the PowerShell build ran on."""

    def __init__(self, pack, subpack):
        self.files = {}
        roots = [os.path.join(pack, "textures")]
        if subpack:
            roots.append(os.path.join(pack, "subpacks", subpack, "textures"))
        for r in roots:
            for dp, _, names in os.walk(r):
                for n in names:
                    full = os.path.join(dp, n)
                    self.files[os.path.relpath(full, r).replace(os.sep, "/").lower()] = full

    def path(self, rel):
        return self.files.get(rel.replace("\\", "/").lower())

    def exists(self, rel):
        return self.path(rel) is not None

    def load(self, rel):
        return load(self.path(rel))

    def maybe(self, rel):
        p = self.path(rel)
        return load(p) if p else None

    def listdir(self, folder, exts=(".png",), recursive=False):
        """(rel, full path) of the files in folder, by name."""
        pre = folder.lower().rstrip("/") + "/"
        out = []
        for rel, full in self.files.items():
            if not rel.startswith(pre) or not rel.endswith(exts):
                continue
            if not recursive and "/" in rel[len(pre):]:
                continue
            out.append((rel, full))
        out.sort(key=lambda t: t[0])
        return out


class Java:
    """Java's assets/minecraft folder."""

    def __init__(self, root):
        self.root = root
        self._size = {}
        self._dirs = {}   # folder -> names of its files (one listing per folder is much faster than a stat per file)

    def path(self, rel):
        return os.path.join(self.root, *rel.replace("\\", "/").split("/"))

    def exists(self, rel):
        folder, _, name = rel.replace("\\", "/").rpartition("/")
        names = self._dirs.get(folder)
        if names is None:
            d = self.path(folder) if folder else self.root
            try:
                names = {e.name for e in os.scandir(d) if e.is_file()}
            except OSError:
                names = set()
            self._dirs[folder] = names
        return name in names

    def size(self, rel):
        if rel not in self._size:
            with Image.open(self.path(rel)) as im:
                self._size[rel] = im.size
        return self._size[rel]

    def text(self, rel):
        with open(self.path(rel), encoding="utf-8") as f:
            return f.read()

    def listdir(self, folder, ext=".png", recursive=False):
        base = self.path(folder)
        out = []
        if recursive:
            for dp, _, names in os.walk(base):
                out += [os.path.relpath(os.path.join(dp, n), self.root).replace(os.sep, "/") for n in names if n.endswith(ext)]
        elif os.path.isdir(base):
            out = [f"{folder}/{n}" for n in os.listdir(base) if n.endswith(ext) and os.path.isfile(os.path.join(base, n))]
        return sorted(out)


def local_java_assets(mode):
    appdata = os.environ.get("APPDATA")
    if not appdata:
        return None
    base = os.path.join(appdata, "horizon-launcher", "versions", "*", ".local", "horizon-client", "*", "assets", "minecraft")
    for d in sorted(glob.glob(base), reverse=True):
        need = ["textures/item"] + (["textures/block", "textures/gui", "blockstates", "models"] if mode == "all" else [])
        if all(os.path.isdir(os.path.join(d, n)) for n in need):
            return d
    return None


def mojang_java_assets(game, mode):
    """Java's textures (and for the full pack its blockstates and models) from the client jar."""
    out = os.path.join(WORK, "java-rp", game, "assets", "minecraft")
    done = os.path.join(WORK, "java-rp", game, f".done-{mode}")
    if os.path.exists(done) or os.path.exists(os.path.join(WORK, "java-rp", game, ".done-all")):
        return out
    versions = json.loads(fetch(bfm.MANIFEST_URL))["versions"]
    entry = next((v for v in versions if v["id"] == game), None)
    if not entry:
        fail(f"Mojang has no game version '{game}'")
    meta = json.loads(fetch(entry["url"], entry.get("sha1")))
    client = meta["downloads"]["client"]
    print(f"downloading the {game} client from Mojang ({client['size'] / 1048576:.0f} MiB)", flush=True)
    jar = zipfile.ZipFile(io.BytesIO(fetch(client["url"], client["sha1"])))
    prefixes = (["textures/", "blockstates/", "models/"] if mode == "all" else ["textures/item/"])
    n = 0
    for name in jar.namelist():
        if not name.startswith("assets/minecraft/") or name.endswith("/"):
            continue
        rest = name[len("assets/minecraft/"):]
        if not any(rest.startswith(p) for p in prefixes) or ".." in rest.split("/"):
            continue
        dst = os.path.join(out, *rest.split("/"))
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        with open(dst, "wb") as f:
            f.write(jar.read(name))
        n += 1
    open(done, "w").close()
    print(f"{n} Java files")
    return out


# ============================================================== the build

COLORS = ["white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan",
          "purple", "blue", "brown", "green", "red", "black"]
TEX = "assets/minecraft/textures/"


def ps_sort_key(s):
    """Close to .NET's culture string order: '_' comes before digits and letters."""
    return s.lower().replace("_", "\x01")


class Build:
    def __init__(self, A, J, mode, release):
        self.A, self.J, self.mode, self.release = A, J, mode, release
        self.out = {}     # path in the pack -> bytes
        self.log = []

    # ---- output
    def save(self, b, rel):
        self.out[rel] = png_bytes(b)

    def write(self, rel, text):
        self.out[rel] = text.encode("utf-8")

    def copy_java(self, jrel, rel):
        with open(self.J.path(jrel), "rb") as f:
            self.out[rel] = f.read()

    # ---------------------------------------------------------- 1. items
    def items(self):
        A, J, log = self.A, self.J, self.log

        def put_item(src_rel, java):
            jrel = f"textures/item/{java}.png"
            if not J.exists(jrel):
                log.append(f"skip item (no Java texture): {java}"); return
            if not A.exists(src_rel):
                log.append(f"skip item (no A&S texture): {src_rel}"); return
            b = A.load(src_rel)
            if b.w != b.h:
                log.append(f"note: non-square {src_rel} -> {java}")
            self.save(b, f"{TEX}item/{java}.png")
            if J.exists(jrel + ".mcmeta"):
                self.copy_java(jrel + ".mcmeta", f"{TEX}item/{java}.png.mcmeta")

        # 1a. same name in both games
        for rel, _ in A.listdir("items"):
            name = rel.rsplit("/", 1)[1]
            if J.exists(f"textures/item/{name}"):
                put_item(rel, name[:-4])

        # 1b. renamed: Bedrock name -> Java name
        m = dict(
            apple_golden="golden_apple", beef_cooked="cooked_beef", beef_raw="beef",
            boat_acacia="acacia_boat", boat_birch="birch_boat", boat_darkoak="dark_oak_boat", boat_jungle="jungle_boat", boat_oak="oak_boat", boat_spruce="spruce_boat",
            book_enchanted="enchanted_book", book_normal="book", book_writable="writable_book", book_written="written_book",
            bow_standby="bow", broken_elytra="elytra_broken",
            bucket_axolotl="axolotl_bucket", bucket_cod="cod_bucket", bucket_empty="bucket", bucket_lava="lava_bucket", bucket_milk="milk_bucket",
            bucket_powder_snow="powder_snow_bucket", bucket_pufferfish="pufferfish_bucket", bucket_salmon="salmon_bucket", bucket_sulfur_cube="sulfur_cube_bucket",
            bucket_tadpole="tadpole_bucket", bucket_tropical="tropical_fish_bucket", bucket_water="water_bucket",
            carrot_golden="golden_carrot", chain="iron_chain", chicken_cooked="cooked_chicken", chicken_raw="chicken", chorus_fruit_popped="popped_chorus_fruit",
            door_acacia="acacia_door", door_birch="birch_door", door_dark_oak="dark_oak_door", door_iron="iron_door", door_jungle="jungle_door", door_spruce="spruce_door", door_wood="oak_door",
            dragons_breath="dragon_breath",
            dye_powder_black="ink_sac", dye_powder_black_new="black_dye", dye_powder_blue="lapis_lazuli", dye_powder_blue_new="blue_dye",
            dye_powder_brown="cocoa_beans", dye_powder_brown_new="brown_dye", dye_powder_cyan="cyan_dye", dye_powder_glow="glow_ink_sac",
            dye_powder_gray="gray_dye", dye_powder_green="green_dye", dye_powder_light_blue="light_blue_dye", dye_powder_lime="lime_dye",
            dye_powder_magenta="magenta_dye", dye_powder_orange="orange_dye", dye_powder_pink="pink_dye", dye_powder_purple="purple_dye",
            dye_powder_red="red_dye", dye_powder_silver="light_gray_dye", dye_powder_white="bone_meal", dye_powder_white_new="white_dye", dye_powder_yellow="yellow_dye",
            fireball="fire_charge", fireworks="firework_rocket",
            fish_clownfish_raw="tropical_fish", fish_cooked="cooked_cod", fish_pufferfish_raw="pufferfish", fish_raw="cod",
            fish_salmon_cooked="cooked_salmon", fish_salmon_raw="salmon", fishing_rod_uncast="fishing_rod",
            heartofthesea_closed="heart_of_the_sea",
            map_abandoned_campsite="abandoned_camp_map", map_ancient_city="buried_ancient_city_map", map_desert_pyramid="desert_pyramid_map",
            map_desert_village="desert_village_map", map_empty="map", map_filled="filled_map", map_jungle_temple="jungle_pyramid_map",
            map_mansion="woodland_mansion_map", map_mineshaft="buried_mineshaft_map", map_monument="ocean_monument_map", map_nautilus="buried_treasure_map",
            map_plains_village="plains_village_map", map_savanna_village="savanna_village_map", map_snowy_village="snowy_village_map",
            map_swamp_hut="swamp_hut_map", map_taiga_village="taiga_village_map", map_trial_chambers="buried_trial_chambers_map", map_warm_ocean_ruins="warm_ocean_ruins_map",
            melon="melon_slice", melon_speckled="glistering_melon_slice",
            minecart_chest="chest_minecart", minecart_command_block="command_block_minecart", minecart_furnace="furnace_minecart",
            minecart_hopper="hopper_minecart", minecart_normal="minecart", minecart_tnt="tnt_minecart",
            mutton_cooked="cooked_mutton", mutton_raw="mutton", nautilus="nautilus_shell", netherbrick="nether_brick",
            porkchop_cooked="cooked_porkchop", porkchop_raw="porkchop", potato_baked="baked_potato", potato_poisonous="poisonous_potato",
            potion_bottle_drinkable="potion", potion_bottle_empty="glass_bottle", potion_bottle_splash="splash_potion", potion_bottle_lingering="lingering_potion",
            rabbit_cooked="cooked_rabbit", rabbit_raw="rabbit", redstone_dust="redstone", reeds="sugar_cane",
            seeds_beetroot="beetroot_seeds", seeds_melon="melon_seeds", seeds_pumpkin="pumpkin_seeds", seeds_wheat="wheat_seeds",
            sign="oak_sign", sign_acacia="acacia_sign", sign_birch="birch_sign", sign_crimson="crimson_sign", sign_darkoak="dark_oak_sign",
            sign_jungle="jungle_sign", sign_spruce="spruce_sign", sign_warped="warped_sign",
            slimeball="slime_ball", spider_eye_fermented="fermented_spider_eye", totem="totem_of_undying", turtle_shell_piece="turtle_scute", villagebell="bell",
            wood_axe="wooden_axe", wood_hoe="wooden_hoe", wood_pickaxe="wooden_pickaxe", wood_shovel="wooden_shovel", wood_sword="wooden_sword",
        )
        for k in ("axe", "boots", "chestplate", "helmet", "hoe", "horse_armor", "leggings", "pickaxe", "shovel", "sword"):
            m[f"gold_{k}"] = f"golden_{k}"
        for d in ("11", "13", "5", "blocks", "cat", "chirp", "far", "mall", "mellohi", "otherside", "pigstep", "stal", "strad", "wait", "ward"):
            m[f"record_{d}"] = f"music_disc_{d}"
        for i in range(16):
            m[f"light_block_{i}"] = f"light_{i:02d}"
        for c in COLORS:
            m[f"bundle_{c}"] = f"{c}_bundle"
            m[f"bundle_{c}_open_back"] = f"{c}_bundle_open_back"
            m[f"bundle_{c}_open_front"] = f"{c}_bundle_open_front"
        for k, v in m.items():
            put_item(f"items/{k}.png", v)
        # A&S's cast rod is blank (its model is the attachable's); Bedrock's hotbar keeps the uncast one.
        put_item("items/fishing_rod_uncast.png", "fishing_rod_cast")

        # 1c. sub-folders
        for rel, _ in A.listdir("items/candles"):
            put_item(rel, base(rel))
        for rel, _ in A.listdir("items/harness"):
            put_item(rel, re.sub(r"^harness_", "", base(rel)) + "_harness")
        for rel, _ in A.listdir("items/nautilus_armor"):
            put_item(rel, re.sub(r"^gold_", "golden_", base(rel)))
        for rel, _ in A.listdir("items/spear"):
            put_item(rel, re.sub(r"^wood_", "wooden_", re.sub(r"^gold_", "golden_", base(rel))))
        for rel, _ in A.listdir("items/spawn_eggs"):
            mob = re.sub(r"^tropicalfish$", "tropical_fish", re.sub(r"^spawn_egg_", "", base(rel)))
            if mob != "agent":
                put_item(rel, f"{mob}_spawn_egg")

        # 1d. dyeable items: Bedrock TGA alpha 255 = dyed part, low alpha = undyed part.
        def split_dye(src, tinted, plain):
            try:
                b = A.load(src)
            except Missing:
                log.append(f"skip dye (no A&S texture): {src}"); return
            for name, band in ((tinted, (255, 255)), (plain, (1, 254))):
                if not name:
                    continue
                if not J.exists(f"textures/item/{name}.png"):
                    log.append(f"skip dye layer: {name}"); continue
                self.save(alpha_band(b, *band), f"{TEX}item/{name}.png")
        for p in ("helmet", "chestplate", "leggings", "boots", "horse_armor"):
            src = f"items/leather_{p}.tga" if A.exists(f"items/leather_{p}.tga") else f"items/leather_{p}.png"
            split_dye(src, f"leather_{p}", f"leather_{p}_overlay")
        split_dye("items/fireworks_charge.tga", "firework_star_overlay", "firework_star")
        split_dye("items/wolf_armor_dyed.tga", "wolf_armor_overlay", None)

        # 1e. animated atlases -> Java's per-frame textures
        def split_atlas(src, prefix, frames):
            b = A.maybe(src)
            if not b:
                log.append(f"skip atlas (no A&S texture): {src}"); return
            h = pround(b.h / frames)
            for i in range(frames):
                name = f"{prefix}_{i:02d}"
                if J.exists(f"textures/item/{name}.png"):
                    self.save(crop(b, 0, i * h, b.w, h), f"{TEX}item/{name}.png")
        split_atlas("items/compass_atlas.png", "compass", 32)
        split_atlas("items/recovery_compass_atlas.png", "recovery_compass", 32)
        split_atlas("items/watch_atlas.png", "clock", 64)

    # ---------------------------------------------------------- 1f. blocks (blocks.ps1)
    def blocks(self):
        A, J, log = self.A, self.J, self.log
        self.bdone, self.bsrc = {}, {}
        colour_normals = {"sandstone_normal", "red_sandstone_normal", "rail_normal", "piston_top_normal"}
        files = []
        for i, (rel, full) in enumerate(A.listdir("blocks", (".png", ".tga"), recursive=True)):
            b = base(rel)
            if re.search(r"_(mer|mers|normal|heightmap)$", b) and b not in colour_normals:
                continue
            files.append((rel.count("/"), 0 if rel.endswith(".tga") else 1, i, rel, full))
        files.sort()
        self.as_idx, self.as_rel = {}, {}
        for _, _, _, rel, full in files:
            n = base(rel)
            if n in self.as_idx:
                if os.path.dirname(self.as_idx[n]) == os.path.dirname(full):
                    log.append(f"block: both .tga and .png for {n}, using {os.path.basename(self.as_idx[n])}")
                continue
            self.as_idx[n] = full
            self.as_rel[n] = "textures/" + re.sub(r"\.(png|tga)$", "", rel)
        flip = {}
        if A.exists("flipbook_textures.json"):
            for e in read_json(A.path("flipbook_textures.json")):
                flip[str(e.get("flipbook_texture", "")).lower()] = e

        def anim_meta(as_name, count, jrel):
            e = flip.get(self.as_rel.get(as_name, "").lower())
            if e:
                t = pround(e["ticks_per_frame"]) if e.get("ticks_per_frame") else 1
                parts = [f'"frametime":{t}']
                if e.get("blend_frames") is not False:
                    parts.append('"interpolate":true')
                if e.get("frames"):
                    fr = [x for x in (pround(v) for v in e["frames"]) if x < count]
                    seq = len(fr) == count and all(fr[i] == i for i in range(count))
                    if not seq and fr:
                        parts.append('"frames":[' + ",".join(map(str, fr)) + "]")
                return '{"animation":{' + ",".join(parts) + "}}"
            if J.exists(jrel + ".mcmeta"):
                txt = J.text(jrel + ".mcmeta")
                if '"frames"' not in txt:
                    return txt
                jw, jh = J.size(jrel)
                if pround(jh / jw) == count:
                    return txt
            return '{"animation":{"frametime":2}}'

        def save_block(b, java, as_name, why):
            jrel = f"textures/block/{java}.png"
            op = f"{TEX}block/{java}.png"
            if b.h != b.w:
                if b.h % b.w != 0:
                    log.append(f"block: skip {as_name} -> {java} (size {b.w}x{b.h} is not a strip of squares)"); return
                self.write(op + ".mcmeta", anim_meta(as_name, b.h // b.w, jrel))
            elif J.exists(jrel + ".mcmeta") and '"animation"' not in J.text(jrel + ".mcmeta"):
                self.copy_java(jrel + ".mcmeta", op + ".mcmeta")
            self.save(b, op)
            self.bdone[java] = True
            self.bsrc[java] = f"{as_name} ({why})"
        self.save_block = save_block

        def put_block(as_name, java, why="map"):
            if self.bdone.get(java):
                return
            src = self.as_idx.get(as_name)
            if not src:
                return
            if not J.exists(f"textures/block/{java}.png"):
                log.append(f"block: skip {as_name} -> {java} (no Java texture)"); return
            save_block(load(src), java, as_name, why)

        idx = self.as_idx
        # 1. special cases
        if idx.get("grass_side") and idx.get("grass_side_carried"):
            save_block(load(idx["grass_side_carried"]), "grass_block_side", "grass_side_carried", "special")
            save_block(alpha_band(load(idx["grass_side"]), 255, 255), "grass_block_side_overlay", "grass_side", "special")
        if idx.get("redstone_dust_line"):
            l = load(idx["redstone_dust_line"])
            save_block(rotate_cw(l), "redstone_dust_line0", "redstone_dust_line", "special")
            save_block(l, "redstone_dust_line1", "redstone_dust_line", "special")
        if idx.get("waterlily"):
            save_block(bright(gray(load(idx["waterlily"])), 1.38), "lily_pad", "waterlily", "special")
        put_block("water_still_grey", "water_still", "special")
        put_block("water_flow_grey", "water_flow", "special")

        # 2. same name
        for n in list(idx):
            if J.exists(f"textures/block/{n}.png"):
                put_block(n, n, "same")

        # 3. renames
        bmap = dict(
            stone_andesite="andesite", stone_andesite_smooth="polished_andesite", stone_diorite="diorite", stone_diorite_smooth="polished_diorite",
            stone_granite="granite", stone_granite_smooth="polished_granite",
            stonebrick="stone_bricks", stonebrick_carved="chiseled_stone_bricks", stonebrick_cracked="cracked_stone_bricks", stonebrick_mossy="mossy_stone_bricks",
            cobblestone_mossy="mossy_cobblestone", brick="bricks", nether_brick="nether_bricks", red_nether_brick="red_nether_bricks", end_bricks="end_stone_bricks",
            prismarine_rough="prismarine", prismarine_dark="dark_prismarine",
            sandstone_carved="chiseled_sandstone", sandstone_smooth="cut_sandstone", red_sandstone_carved="chiseled_red_sandstone", red_sandstone_smooth="cut_red_sandstone",
            quartz_block_chiseled="chiseled_quartz_block", quartz_block_chiseled_top="chiseled_quartz_block_top",
            quartz_block_lines="quartz_pillar_side", quartz_block_lines_top="quartz_pillar_top", quartz_ore="nether_quartz_ore", purpur_pillar="purpur_pillar_side",
            stone_slab_top="smooth_stone", stone_slab_side="smooth_stone_slab_side",
            hardened_clay="terracotta", ice_packed="packed_ice", sponge_wet="wet_sponge", slime="slime_block", web="cobweb", mob_spawner="spawner",
            noteblock="note_block", redstone_lamp_off="redstone_lamp", redstone_torch_on="redstone_torch", torch_on="torch",
            trip_wire="tripwire", trip_wire_source="tripwire_hook", reeds="sugar_cane", waterlily="lily_pad", deadbush="dead_bush", tallgrass="short_grass",
            double_plant_grass_bottom="tall_grass_bottom", double_plant_grass_top="tall_grass_top",
            double_plant_fern_bottom="large_fern_bottom", double_plant_fern_top="large_fern_top",
            double_plant_syringa_bottom="lilac_bottom", double_plant_syringa_top="lilac_top",
            double_plant_paeonia_bottom="peony_bottom", double_plant_paeonia_top="peony_top",
            double_plant_rose_bottom="rose_bush_bottom", double_plant_rose_top="rose_bush_top",
            double_plant_sunflower_back="sunflower_back", double_plant_sunflower_bottom="sunflower_bottom",
            double_plant_sunflower_front="sunflower_front", double_plant_sunflower_top="sunflower_top",
            flower_allium="allium", flower_blue_orchid="blue_orchid", flower_cornflower="cornflower", flower_dandelion="dandelion",
            flower_houstonia="azure_bluet", flower_lily_of_the_valley="lily_of_the_valley", flower_oxeye_daisy="oxeye_daisy", flower_rose="poppy",
            flower_tulip_orange="orange_tulip", flower_tulip_pink="pink_tulip", flower_tulip_red="red_tulip", flower_tulip_white="white_tulip",
            flower_wither_rose="wither_rose",
            eyeblossom_blooming="open_eyeblossom", eyeblossom_dormant="closed_eyeblossom", eyeblossom_eyes_blooming="open_eyeblossom_emissive",
            mushroom_brown="brown_mushroom", mushroom_red="red_mushroom",
            mushroom_block_skin_brown="brown_mushroom_block", mushroom_block_skin_red="red_mushroom_block", mushroom_block_skin_stem="mushroom_stem",
            melon_stem_disconnected="melon_stem", melon_stem_connected="attached_melon_stem",
            pumpkin_stem_disconnected="pumpkin_stem", pumpkin_stem_connected="attached_pumpkin_stem",
            pumpkin_face_off="carved_pumpkin", pumpkin_face_on="jack_o_lantern",
            furnace_front_off="furnace_front", smoker_front_off="smoker_front", blast_furnace_front_off="blast_furnace_front",
            dispenser_front_horizontal="dispenser_front", dropper_front_horizontal="dropper_front",
            comparator_off="comparator", repeater_off="repeater", observer_back_lit="observer_back_on",
            rail_normal_turned="rail_corner", rail_golden="powered_rail", rail_golden_powered="powered_rail_on",
            rail_detector="detector_rail", rail_detector_powered="detector_rail_on", rail_activator="activator_rail", rail_activator_powered="activator_rail_on",
            endframe_eye="end_portal_frame_eye", endframe_side="end_portal_frame_side", endframe_top="end_portal_frame_top",
            farmland_dry="farmland", farmland_wet="farmland_moist", grass_path_side="dirt_path_side", grass_path_top="dirt_path_top",
            dirt_podzol_side="podzol_side", dirt_podzol_top="podzol_top", dirt_with_roots="rooted_dirt",
            crimson_nylium_top="crimson_nylium", warped_nylium_top="warped_nylium",
            grass_top="grass_block_top", grass_side_snowed="grass_block_snow",
            honey_bottom="honey_block_bottom", honey_side="honey_block_side", honey_top="honey_block_top", honeycomb="honeycomb_block", beehive_top="beehive_end",
            itemframe_background="item_frame", jigsaw_front="jigsaw_top", jigsaw_back="jigsaw_bottom",
            portal="nether_portal", campfire="campfire_fire", soul_campfire="soul_campfire_fire",
            cave_vines_head="cave_vines", cave_vines_head_berries="cave_vines_lit", cave_vines_body="cave_vines_plant", cave_vines_body_berries="cave_vines_plant_lit",
            twisting_vines_base="twisting_vines_plant", twisting_vines_bottom="twisting_vines",
            weeping_vines_base="weeping_vines_plant", weeping_vines_bottom="weeping_vines",
            kelp_top="kelp", kelp_a="kelp_plant", dried_kelp_side_a="dried_kelp_side",
            seagrass_doubletall_bottom_a="tall_seagrass_bottom", seagrass_doubletall_top_a="tall_seagrass_top",
            anvil_base="anvil", anvil_top_damaged_0="anvil_top", anvil_top_damaged_1="chipped_anvil_top", anvil_top_damaged_2="damaged_anvil_top",
            conduit_base="conduit", compost="composter_compost", compost_ready="composter_ready", turtle_egg_not_cracked="turtle_egg",
            bamboo_stem="bamboo_stalk", bamboo_leaf="bamboo_large_leaves", bamboo_small_leaf="bamboo_small_leaves", bamboo_sapling="bamboo_stage0",
            fletcher_table_side1="fletching_table_front", fletcher_table_side2="fletching_table_side", fletcher_table_top="fletching_table_top",
            stonecutter2_saw="stonecutter_saw", stonecutter2_bottom="stonecutter_bottom", stonecutter2_side="stonecutter_side", stonecutter2_top="stonecutter_top",
            big_dripleaf_side1="big_dripleaf_side", big_dripleaf_side2="big_dripleaf_tip",
            shelf_mushroom_small="shelf_mushroom_stage0", shelf_mushroom_large="shelf_mushroom_stage1",
            **{f"dried_ghast_state_{i + 1}_{a}": f"dried_ghast_hydration_{i}_{j}" for i in range(4) for a, j in (
                ("front", "north"), ("back", "south"), ("left", "west"), ("right", "east"),
                ("top", "top"), ("bottom", "bottom"), ("tentacles", "tentacles"))},
            pale_hanging_moss_middle="pale_hanging_moss",
            creaking_heart_side_inactive="creaking_heart", creaking_heart_side_active="creaking_heart_awake", creaking_heart_side_dormant="creaking_heart_dormant",
            creaking_heart_top_inactive="creaking_heart_top", creaking_heart_top_active="creaking_heart_top_awake",
            trial_spawner_side="trial_spawner_side_inactive", trial_spawner_top="trial_spawner_top_inactive", trial_spawner_top_open="trial_spawner_top_ejecting_reward",
            tril_spawner_side_inactive_ominous="trial_spawner_side_inactive_ominous", triner_top_ejecting_reward_ominous="trial_spawner_top_ejecting_reward_ominous",
            scuk_shrieker_can_summon_inner_top="sculk_shrieker_can_summon_inner_top", snifer_egg_slightly_cracked_bottom="sniffer_egg_slightly_cracked_bottom",
            command_block_front_mipmap="command_block_front", command_block_back_mipmap="command_block_back",
            command_block_side_mipmap="command_block_side", command_block_conditional_mipmap="command_block_conditional",
            chain_command_block_front_mipmap="chain_command_block_front", chain_command_block_back_mipmap="chain_command_block_back",
            chain_command_block_side_mipmap="chain_command_block_side", chaommand_block_conditional_mipmap="chain_command_block_conditional",
            repting_command_block_front_mipmap="repeating_command_block_front", repating_command_block_back_mipmap="repeating_command_block_back",
            repating_command_block_side_mipmap="repeating_command_block_side", repommand_block_conditional_mipmap="repeating_command_block_conditional",
            cherry_log_side="cherry_log", mangrove_log_side="mangrove_log", pale_oak_log_side="pale_oak_log", poplar_log_side="poplar_log",
            stripped_cherry_log_side="stripped_cherry_log", stripped_mangrove_log_side="stripped_mangrove_log",
            stripped_pale_oak_log_side="stripped_pale_oak_log", stripped_poplar_log_side="stripped_poplar_log",
            crimson_log_side="crimson_stem", crimson_log_top="crimson_stem_top", warped_stem_side="warped_stem",
            strd_crimson_stem_side="stripped_crimson_stem", stred_crimson_stem_top="stripped_crimson_stem_top",
            stred_warped_stem_side="stripped_warped_stem", strped_warped_stem_top="stripped_warped_stem_top",
            crimson_door_lower="crimson_door_bottom", warped_door_lower="warped_door_bottom",
            sandstone_normal="sandstone", red_sandstone_normal="red_sandstone", rail_normal="rail", piston_top_normal="piston_top",
            trapdoor="oak_trapdoor", azalea_leaves_flowers="flowering_azalea_leaves", pale_moss="pale_moss_carpet",
        )
        for b, j in (("oak", "oak"), ("spruce", "spruce"), ("birch", "birch"), ("jungle", "jungle"), ("acacia", "acacia"), ("big_oak", "dark_oak")):
            bmap[f"planks_{b}"] = f"{j}_planks"; bmap[f"log_{b}"] = f"{j}_log"; bmap[f"log_{b}_top"] = f"{j}_log_top"; bmap[f"leaves_{b}"] = f"{j}_leaves"
            bmap[f"sapling_{'roofed_oak' if b == 'big_oak' else b}"] = f"{j}_sapling"
        for k, v in (("wood", "oak"), ("spruce", "spruce"), ("birch", "birch"), ("jungle", "jungle"), ("acacia", "acacia"), ("dark_oak", "dark_oak"), ("iron", "iron")):
            bmap[f"door_{k}_lower"] = f"{v}_door_bottom"; bmap[f"door_{k}_upper"] = f"{v}_door_top"
        for c in COLORS:
            b = "silver" if c == "light_gray" else c
            bmap[f"wool_colored_{b}"] = f"{c}_wool"; bmap[f"concrete_{b}"] = f"{c}_concrete"; bmap[f"concrete_powder_{b}"] = f"{c}_concrete_powder"
            bmap[f"glass_{b}"] = f"{c}_stained_glass"; bmap[f"glass_pane_top_{b}"] = f"{c}_stained_glass_pane_top"
            bmap[f"hardened_clay_stained_{b}"] = f"{c}_terracotta"; bmap[f"glazed_terracotta_{b}"] = f"{c}_glazed_terracotta"
            bmap[f"shulker_top_{b}"] = f"{c}_shulker_box"
        bmap["shulker_top_undyed"] = "shulker_box"
        for b, j in (("blue", "tube"), ("pink", "brain"), ("purple", "bubble"), ("red", "fire"), ("yellow", "horn")):
            bmap[f"coral_{b}"] = f"{j}_coral_block"; bmap[f"coral_{b}_dead"] = f"dead_{j}_coral_block"
            bmap[f"coral_plant_{b}"] = f"{j}_coral"; bmap[f"coral_plant_{b}_dead"] = f"dead_{j}_coral"
            bmap[f"coral_fan_{b}"] = f"{j}_coral_fan"; bmap[f"coral_fan_{b}_dead"] = f"dead_{j}_coral_fan"
        for crop_ in ("wheat", "carrots", "potatoes", "beetroots", "nether_wart", "cocoa", "torchflower_crop"):
            for i in range(8):
                bmap[f"{crop_}_stage_{i}"] = f"{crop_}_stage{i}"
        for k, v in bmap.items():
            put_block(k, v, "map")

        # 4. break cracks live in Bedrock's environment folder
        for i in range(10):
            p = A.path(f"environment/destroy_stage_{i}.png")
            if p:
                save_block(load(p), f"destroy_stage_{i}", f"environment/destroy_stage_{i}", "env")

        # 5. other world textures with the same layout in both games
        self.world_n = 0

        def put_world(as_rel, java_rel, b=None):
            if not J.exists(java_rel):
                log.append(f"world: skip {as_rel} -> {java_rel} (no Java texture)"); return
            if b is None:
                if not A.exists(as_rel):
                    return
                b = A.load(as_rel)
            jw, jh = J.size(java_rel)
            exact = java_rel.startswith("textures/colormap/")
            if (exact and (b.w != jw or b.h != jh)) or b.w * jh != b.h * jw:
                log.append(f"world: skip {as_rel} -> {java_rel} ({b.w}x{b.h} vs Java {jw}x{jh})"); return
            self.save(b, "assets/minecraft/" + java_rel)
            if J.exists(java_rel + ".mcmeta"):
                self.copy_java(java_rel + ".mcmeta", "assets/minecraft/" + java_rel + ".mcmeta")
            self.world_n += 1
        for t in ("copper", "diamond", "gold", "iron", "netherite", "stone", "wood"):
            put_world(f"entity/spear/{t}_spear.png", f"textures/item/{dict(gold='golden', wood='wooden').get(t, t)}_spear_in_hand.png")
        put_world("entity/spyglass.png", "textures/item/spyglass_model.png")
        put_world("particle/shelf_mushroom_particle.png", "textures/block/shelf_mushroom_particle.png")
        put_world("environment/sun.png", "textures/environment/celestial/sun.png")
        put_world("environment/end_flash.png", "textures/environment/celestial/end_flash.png")
        put_world("environment/end_sky.png", "textures/environment/end_sky.png")
        moon = A.maybe("environment/moon_phases.png")
        if moon:
            cw, ch = pround(moon.w / 4), pround(moon.h / 2)
            phases = ["full_moon", "waning_gibbous", "third_quarter", "waning_crescent", "new_moon", "waxing_crescent", "first_quarter", "waxing_gibbous"]
            for i, ph in enumerate(phases):
                put_world(f"environment/moon_phases.png#{i}", f"textures/environment/celestial/moon/{ph}.png", crop(moon, (i % 4) * cw, (i // 4) * ch, cw, ch))
        for n in ("grass", "foliage", "dry_foliage"):
            put_world(f"colormap/{n}.png", f"textures/colormap/{n}.png")
        put_world("misc/pumpkinblur.png", "textures/misc/pumpkinblur.png")
        put_world("map/map_background.png", "textures/map/map_background.png")
        for rel, _ in A.listdir("painting"):
            name = rel.rsplit("/", 1)[1]
            if J.exists(f"textures/painting/{name}"):
                put_world(rel, f"textures/painting/{name}")

    # ---------------------------------------------------------- 1g. entities.ps1
    def entities(self):
        A, J, log, save_block = self.A, self.J, self.log, self.save_block
        self.ent_n = 0

        def save_ent(b, java_rel):
            if not J.exists(java_rel):
                log.append(f"entity: skip -> {java_rel} (no Java texture)"); return
            self.save(b, "assets/minecraft/" + java_rel)
            self.ent_n += 1

        def copy_ent(as_rel, java_rel):
            b = A.maybe(as_rel)
            if not b:
                return
            if not J.exists(java_rel):
                log.append(f"entity: skip {as_rel} -> {java_rel} (no Java texture)"); return
            jw, jh = J.size(java_rel)
            if b.w < 4 or b.w * jh != b.h * jw:
                log.append(f"entity: skip {as_rel} -> {java_rel} ({b.w}x{b.h} vs Java {jw}x{jh})"); return
            save_ent(b, java_rel)

        # chests: Bedrock keeps the pre-1.15 layout; doubles are one 128x64 texture, Java splits them in two
        for k, v in (("normal", "normal"), ("trapped", "trapped"), ("ender", "ender"), ("copper_default", "copper"),
                     ("copper_exposed", "copper_exposed"), ("copper_weathered", "copper_weathered"), ("copper_oxidized", "copper_oxidized")):
            s = A.maybe(f"entity/chest/{k}.png")
            if s:
                save_ent(chest_single(s), f"textures/entity/chest/{v}.png")
            d = A.maybe(f"entity/chest/{'double_normal' if k == 'normal' else k + '_double'}.png")
            if d and v != "ender":
                # Java's _left half carries the end face at slot 29 and _right at slot 0.
                save_ent(chest_double(d, False), f"textures/entity/chest/{v}_left.png")
                save_ent(chest_double(d, True), f"textures/entity/chest/{v}_right.png")

        for c in COLORS:
            copy_ent(f"entity/shulker/shulker_{'silver' if c == 'light_gray' else c}.png", f"textures/entity/shulker/shulker_{c}.png")
        copy_ent("entity/shulker/shulker_undyed.png", "textures/entity/shulker/shulker.png")
        copy_ent("entity/bell/bell.png", "textures/entity/bell/bell_body.png")
        copy_ent("entity/banner/banner_base.png", "textures/entity/banner/banner_base.png")
        # conduit: Bedrock keeps its parts with the blocks; the base is only the box's unfolded faces
        base_ = A.maybe("blocks/conduit_base.png")
        if base_ and J.exists("textures/entity/conduit/base.png"):
            jw, jh = J.size("textures/entity/conduit/base.png")
            if base_.w <= jw and base_.h <= jh:
                whole = blank(jw, jh)
                put(whole, base_, 0, 0)
                save_ent(whole, "textures/entity/conduit/base.png")
        for src, java in (("cage", "cage"), ("closed", "closed_eye"), ("open", "open_eye"), ("wind_horizontal", "wind"), ("wind_vertical", "wind_vertical")):
            java = f"textures/entity/conduit/{java}.png"
            copy_ent(f"blocks/conduit_{src}.png", java)
            if J.exists(java + ".mcmeta"):
                self.copy_java(java + ".mcmeta", f"assets/minecraft/{java}.mcmeta")
        copy_ent("blocks/decorated_pot_base.png", "textures/entity/decorated_pot/decorated_pot_base.png")
        copy_ent("blocks/decorated_pot_side.png", "textures/entity/decorated_pot/decorated_pot_side.png")

        # beds: Bedrock's bed entity texture -> Java's per-face block textures
        for c in COLORS:
            old = A.maybe(f"entity/bed/{'silver' if c == 'light_gray' else c}.png")
            if not old:
                continue
            for f in ("head_up", "head_east", "head_west", "foot_up", "foot_east", "foot_west", "foot_south"):
                java = f"{c}_bed_{f}"
                jrel = f"textures/block/{java}.png"
                if not J.exists(jrel):
                    log.append(f"bed: no Java texture {java}"); continue
                save_block(bed_face(old, f, load(J.path(jrel))), java, "bed", "bed")
        white = A.maybe("entity/bed/white.png")
        if white:
            if J.exists("textures/block/bed_head_north.png"):
                save_block(bed_face(white, "head_north", load(J.path("textures/block/bed_head_north.png"))), "bed_head_north", "bed/white", "bed")
            save_block(bed_face(white, "down", None), "bed_down", "bed/white", "bed")

        # signs and hanging signs
        for k, v in (("oak", "sign"), ("spruce", "sign_spruce"), ("birch", "sign_birch"), ("jungle", "sign_jungle"), ("acacia", "sign_acacia"),
                     ("dark_oak", "sign_darkoak"), ("crimson", "sign_crimson"), ("warped", "sign_warped"), ("bamboo", "bamboo_sign"),
                     ("cherry", "cherry_sign"), ("mangrove", "mangrove_sign"), ("pale_oak", "pale_oak_sign"), ("poplar", "poplar_sign")):
            old = A.maybe(f"entity/{v}.png")
            if old and old.w == 2 * old.h:
                save_block(sign(old), f"{k}_sign", v, "sign")
            h = A.maybe(f"entity/{k}_hanging_sign.png")
            if h and h.w == 2 * h.h:
                save_block(hanging_sign(h), f"{k}_hanging_sign", f"{k}_hanging_sign", "sign")

        # chains: Bedrock has one file per plane; Java puts plane 1 in columns 0-3 and plane 2 in columns 3-6
        for k, v in (("chain", "iron_chain"), ("copper_chain", "copper_chain"), ("exposed_copper_chain", "exposed_copper_chain"),
                     ("weathered_copper_chain", "weathered_copper_chain"), ("oxidized_copper_chain", "oxidized_copper_chain")):
            p1, p2 = self.as_idx.get(f"{k}1"), self.as_idx.get(f"{k}2")
            if not p1 or not p2:
                continue
            a, b2 = load(p1), load(p2)
            kk = pround(a.w / 16)
            o = blank(a.w, a.h)
            blit(o, a, 0, 0, 3, 16, 0, 0, 0, kk)
            blit(o, b2, 0, 0, 3, 16, 3, 0, 0, kk)
            save_block(o, v, f"{k}1+2", "chain")

        # particles: Bedrock's particles.png is the old Java 16x16-cell sheet; Java now has one file per particle
        self.part_n = 0
        sheet = A.maybe("particle/particles.png")
        if sheet:
            cell = pround(sheet.w / 16)
            cells = dict(bubble=32, flame=48, lava=49, soul_fire_flame=50, note=64, critical_hit=65, enchanted_hit=66,
                         heart=80, angry=81, glint=82, drip_hang=112, drip_fall=113, drip_land=114)
            for i in range(8):
                cells[f"generic_{i}"] = i; cells[f"effect_{i}"] = 128 + i; cells[f"spell_{i}"] = 144 + i
                cells[f"spark_{i}"] = 160 + i; cells[f"glitter_{i}"] = 176 + i
            for i in range(4):
                cells[f"splash_{i}"] = 19 + i
            for i, ch in enumerate("abcdefghijklmnopqrstuvwxyz"):
                cells[f"sga_{ch}"] = 224 + i
            for name, c in cells.items():
                if not J.exists(f"textures/particle/{name}.png"):
                    log.append(f"particle: no Java texture {name}"); continue
                self.save(crop(sheet, (c % 16) * cell, (c // 16) * cell, cell, cell), f"{TEX}particle/{name}.png")
                self.part_n += 1
            if J.exists("textures/particle/flash.png"):
                self.save(crop(sheet, 4 * cell, 2 * cell, 4 * cell, 4 * cell), f"{TEX}particle/flash.png")
                self.part_n += 1
        for src, fmt, off in (("campfire_smoke", "big_smoke_{}", 0), ("geyser_base", "geyser_base_{:02d}", 1), ("geyser_plume", "geyser_plume_{:02d}", 1),
                              ("geyser_poof", "geyser_poof_{:02d}", 1), ("noxious_gas", "noxious_gas_{:02d}", 1)):
            b = A.maybe(f"particle/{src}.png")
            if not b or b.w < 4:
                continue
            for i in range(pround(b.h / b.w)):
                name = fmt.format(i + off)
                if not J.exists(f"textures/particle/{name}.png"):
                    log.append(f"particle: no Java texture {name}"); continue
                self.save(crop(b, 0, i * b.w, b.w, b.w), f"{TEX}particle/{name}.png")
                self.part_n += 1

    # ---------------------------------------------------------- 1h. variants.ps1
    def variants(self):
        A, J, log, save_block = self.A, self.J, self.log, self.save_block
        self.variant_n = self.bs_n = 0
        skip_keys = {"waterlily", "waterlily_flower", "still_water_grey"}
        src_of, java_of = {}, {}
        for java, s in self.bsrc.items():
            n = s.split(" (")[0]
            src_of[java] = n
            java_of.setdefault(n, []).append(java)

        sets = {}
        if A.exists("terrain_texture.json"):
            tt = read_json(A.path("terrain_texture.json"))
            for key, val in tt.get("texture_data", {}).items():
                if key in skip_keys or not isinstance(val, dict):
                    continue
                t = val.get("textures")
                first = t[0] if isinstance(t, list) and t else t
                if not isinstance(first, dict) or not first.get("variations"):
                    continue
                lst = {}
                for v in first["variations"]:
                    n = str(v.get("path", "")).split("/")[-1]
                    if not self.as_idx.get(n):
                        continue
                    w = pround(v["weight"]) if v.get("weight") else 1
                    lst[n] = lst.get(n, 0) + w
                if len(lst) < 2:
                    continue
                javas = {}
                for n in lst:
                    for cand in (n, re.sub(r"_\d+$", "", n)):
                        for j in java_of.get(cand, []):
                            javas[j] = True
                for j in javas:
                    sets.setdefault(j, lst)

        def norm(r):
            return re.sub(r"^minecraft:", "", r)
        model_tex, used_by, bs_models = {}, {}, {}
        bs_files = J.listdir("blockstates", ".json")
        for f in bs_files:
            ms = []
            for mm in re.finditer(r'"model"\s*:\s*"([^"]+)"', J.text(f)):
                m = norm(mm.group(1))
                if m not in ms:
                    ms.append(m)
            bs_models[f] = ms
            for m in ms:
                if m in model_tex:
                    continue
                model_tex[m] = {}
                mrel = f"models/{m}.json"
                if not J.exists(mrel):
                    continue
                mj = json.loads(J.text(mrel))
                for tk, tv in (mj.get("textures") or {}).items():
                    if not isinstance(tv, str) or tv.startswith("#"):
                        continue
                    tv = norm(tv)
                    model_tex[m][tk] = tv
                    if tk == "particle":
                        continue
                    lst = used_by.setdefault(tv, [])
                    if m not in lst:
                        lst.append(m)

        model_variants = {}
        for j in sorted(sets, key=lambda s: (-len(sets[s]), ps_sort_key(s))):
            lst = sets[j]
            models = [m for m in used_by.get(f"block/{j}", []) if m and m not in model_variants]
            if not models:
                log.append(f"variants: {j} has {len(lst)} variants but no blockstate model uses it directly"); continue
            names = list(lst)
            base_name = src_of.get(j) if src_of.get(j) in names else names[0]
            if base_name != src_of.get(j):
                self.out.pop(f"{TEX}block/{j}.png.mcmeta", None)
                save_block(load(self.as_idx[base_name]), j, base_name, "variant")
            tex_of = {}
            for i, n in enumerate(names, 1):
                if n == base_name:
                    tex_of[n] = j; continue
                vt = f"{j}_asv{i}"
                save_block(load(self.as_idx[n]), vt, n, "variant")
                tex_of[n] = vt
                self.variant_n += 1
            for m in models:
                entries = []
                for n in names:
                    w = int(lst[n])
                    if tex_of[n] == j:
                        entries.append((m, w)); continue
                    child = f"{m}_asv" + re.sub(r"^.*_asv", "", tex_of[n])
                    tx = {k: f"minecraft:block/{tex_of[n]}" for k, v in model_tex[m].items() if v == f"block/{j}"}
                    self.write(f"assets/minecraft/models/{child}.json",
                               json.dumps({"parent": f"minecraft:{m}", "textures": tx}, separators=(",", ":")))
                    entries.append((child, w))
                model_variants[m] = entries

        def expand(e):
            out = []
            for x in (e if isinstance(e, list) else [e]):
                m = norm(str(x.get("model", "")))
                if m not in model_variants:
                    out.append(x); continue
                bw = int(x["weight"]) if "weight" in x else 1
                for mv, w in model_variants[m]:
                    c = dict(x)
                    c["model"] = f"minecraft:{mv}"
                    c["weight"] = bw * w
                    out.append(c)
            return out
        for f in bs_files:
            if not any(m in model_variants for m in bs_models[f]):
                continue
            js = json.loads(J.text(f))
            if "variants" in js:
                for k in list(js["variants"]):
                    js["variants"][k] = expand(js["variants"][k])
            if "multipart" in js:
                for part in js["multipart"]:
                    part["apply"] = expand(part["apply"])
            self.write("assets/minecraft/" + f, json.dumps(js, separators=(",", ":")))
            self.bs_n += 1

    # ---------------------------------------------------------- 2. GUI
    def gui(self):
        A, J, log = self.A, self.J, self.log
        OUT, HI, BG, EDGE, SH = C("ff1c1c1d"), C("ffe9eaeb"), C("ffcacbce"), C("ffdfdfe1"), C("ff4e4e50")
        SLOT, SLOTSH, WHITE = C("ff8e9098"), C("ff4b4d55"), C("ffffffff")
        GREEN_HI, GREEN_D = C("ff59c029"), C("ff378f1e")

        def out_gui(b, rel, mcmeta=None):
            jrel = f"textures/gui/{rel}"
            if not J.exists(jrel):
                log.append(f"skip gui (no Java file): {rel}"); return
            jw, jh = J.size(jrel)
            if b.w != jw or b.h != jh:
                log.append(f"skip gui (size {b.w}x{b.h} vs Java {jw}x{jh}): {rel}"); return
            op = f"{TEX}gui/{rel}"
            self.save(b, op)
            if mcmeta:
                self.write(op + ".mcmeta", mcmeta)
            elif J.exists(jrel + ".mcmeta"):
                self.copy_java(jrel + ".mcmeta", op + ".mcmeta")

        def As(n):
            return A.load(f"ui/{n}.png")

        def nine9(w, h, l, t, r, b):
            return f'{{"gui":{{"scaling":{{"type":"nine_slice","width":{w},"height":{h},"border":{{"left":{l},"top":{t},"right":{r},"bottom":{b}}}}}}}}}'

        def part(name, fn):
            try:
                fn()
            except Missing as e:
                log.append(f"gui: skip {name} (no A&S texture: {e})")

        # 2a. recolour every container / recipe-book texture from Java's palette to A&S's
        palette = [OUT, HI, BG, EDGE, SH, SLOT, SLOTSH, WHITE]
        targets = []
        for d in ("container", "sprites/container", "sprites/recipe_book", "sprites/gamemode_switcher"):
            targets += J.listdir(f"textures/gui/{d}", ".png", recursive=True)
        if J.exists("textures/gui/recipe_book.png"):
            targets.append("textures/gui/recipe_book.png")
        for i, t in enumerate(targets, 1):
            out_gui(remap(load(J.path(t)), palette), t[len("textures/gui/"):])
            if i % 50 == 0:
                print(f"  remapped {i} / {len(targets)}", flush=True)

        # 2b. armor/shield slot icons
        def slots():
            for p in ("helmet", "chestplate", "leggings", "boots", "shield"):
                b = As(f"empty_armor_slot_{p}")
                if b.w != 16:
                    b = scale(b, 16, 16)
                out_gui(b, f"sprites/container/slot/{p}.png")
            out_gui(scale(As("empty_horse_slot_saddle"), 16, 16), "sprites/container/slot/saddle.png")
            out_gui(scale(As("empty_horse_slot_armor"), 16, 16), "sprites/container/slot/horse_armor.png")
            out_gui(scale(As("empty_nautilus_slot_armor"), 16, 16), "sprites/container/slot/nautilus_armor.png")
        part("slot icons", slots)

        # 2c. slot hover: A&S green highlight frame around the 18x18 slot
        front = blank(24, 24)
        fill(front, 3, 3, 18, 18, GREEN_HI); clear(front, 4, 4, 16, 16)
        fill(front, 4, 4, 16, 16, GREEN_D); clear(front, 5, 5, 14, 14)
        back = blank(24, 24)
        fill(back, 4, 4, 16, 16, rgba(0x45, 0xAB, 0x1E, 0x60))
        out_gui(front, "sprites/container/slot_highlight_front.png")
        out_gui(back, "sprites/container/slot_highlight_back.png")
        out_gui(front, "sprites/container/bundle/slot_highlight_front.png")
        out_gui(back, "sprites/container/bundle/slot_highlight_back.png")

        # 2d. HUD
        hud = "sprites/hud"

        def hotbar():
            hb = blank(182, 22)
            put(hb, As("hotbar_start_cap"), 0, 0)
            for i in range(9):
                put(hb, As(f"hotbar_{i}"), 1 + 20 * i, 0)
            put(hb, As("hotbar_end_cap"), 181, 0)
            out_gui(hb, f"{hud}/hotbar.png")
        part("hotbar", hotbar)

        def selection():
            sel = As("selected_hotbar_slot")
            s2 = blank(24, 23)
            put(s2, crop(sel, 0, 0, 24, 11), 0, 0)
            put(s2, crop(sel, 0, 12, 24, 12), 0, 11)
            out_gui(s2, f"{hud}/hotbar_selection.png")
        part("hotbar selection", selection)

        def offhand():
            for side in ("left", "right"):
                o, slot = blank(29, 24), blank(22, 22)
                put(slot, As("hotbar_start_cap"), 0, 0); put(slot, As("hotbar_0"), 1, 0); put(slot, As("hotbar_end_cap"), 21, 0)
                put(o, slot, 0 if side == "left" else 7, 1)
                out_gui(o, f"{hud}/hotbar_offhand_{side}.png")
        part("offhand slot", offhand)

        def xp():
            for src, dst in (("experiencebarempty", "experience_bar_background"), ("experiencebarfull", "experience_bar_progress")):
                seg, bar = As(src), blank(182, 5)
                for i in range(14):
                    put(bar, seg, 13 * i, 0)
                out_gui(bar, f"{hud}/{dst}.png")
        part("experience bar", xp)

        def jump():
            out_gui(As("horse_jump_empty"), f"{hud}/jump_bar_background.png")
            out_gui(As("horse_jump_full"), f"{hud}/jump_bar_progress.png")
            out_gui(gray(As("horse_jump_full")), f"{hud}/jump_bar_cooldown.png")
        part("jump bar", jump)

        for j, a in (("armor_full", "armor_full"), ("armor_half", "armor_half"), ("armor_empty", "armor_empty"),
                     ("air", "bubble"), ("air_bursting", "bubble_pop"), ("air_empty", "bubble_empty"),
                     ("food_full", "hunger_full"), ("food_half", "hunger_half"), ("food_empty", "hunger_background"),
                     ("food_full_hunger", "hunger_effect_full"), ("food_half_hunger", "hunger_effect_half"),
                     ("food_empty_hunger", "hunger_effect_background")):
            part(j, lambda j=j, a=a: out_gui(As(a), f"{hud}/{j}.png"))

        def hearts(j, a):
            for hc in ("", "hardcore_"):
                d = "hardcore/" if hc else ""
                if not A.exists(f"ui/{d}{a}.png"):
                    d = ""
                out_gui(As(f"{d}{a}"), f"{hud}/heart/{j}{hc}full.png")
                out_gui(As(f"{d}{a}_half"), f"{hud}/heart/{j}{hc}half.png")
                fl = f"{d}{a}_flash" if A.exists(f"ui/{d}{a}_flash.png") else f"{d}{a}"
                flh = f"{d}{a}_flash_half" if A.exists(f"ui/{d}{a}_flash_half.png") else f"{d}{a}_half"
                bf, bh = As(fl), As(flh)
                if fl == f"{d}{a}":
                    bf, bh = bright(bf, 1.35), bright(bh, 1.35)
                out_gui(bf, f"{hud}/heart/{j}{hc}full_blinking.png")
                out_gui(bh, f"{hud}/heart/{j}{hc}half_blinking.png")
        for j, a in (("", "heart"), ("absorbing_", "absorption_heart"), ("frozen_", "freeze_heart"),
                     ("poisoned_", "poison_heart"), ("withered_", "wither_heart")):
            part(f"{a} hearts", lambda j=j, a=a: hearts(j, a))
        part("vehicle heart", lambda: (out_gui(As("horse_heart"), f"{hud}/heart/vehicle_full.png"),
                                       out_gui(As("horse_heart_half"), f"{hud}/heart/vehicle_half.png")))

        def container(shape, line):
            o = blank(shape.w, shape.h)
            inner = C("ff3f4041")
            for y in range(shape.h):
                for x in range(shape.w):
                    if shape.get(x, y) >> 24 == 0:
                        continue
                    edge = False
                    for dx, dy in ((-1, 0), (1, 0), (0, -1), (0, 1)):
                        nx, ny = x + dx, y + dy
                        if nx < 0 or ny < 0 or nx >= shape.w or ny >= shape.h or shape.get(nx, ny) >> 24 == 0:
                            edge = True
                    o.set(x, y, line if edge else inner)
            return o
        part("heart containers", lambda: (
            out_gui(container(As("heart"), OUT), f"{hud}/heart/container.png"),
            out_gui(container(As("heart"), WHITE), f"{hud}/heart/container_blinking.png"),
            out_gui(container(As("hardcore/heart"), OUT), f"{hud}/heart/container_hardcore.png"),
            out_gui(container(As("hardcore/heart"), WHITE), f"{hud}/heart/container_hardcore_blinking.png"),
            out_gui(container(As("horse_heart"), OUT), f"{hud}/heart/vehicle_container.png")))

        def effects():
            eff = nine1(As("hud_mob_effect_background"), 4, 24, 24)
            out_gui(eff, f"{hud}/effect_background.png")
            out_gui(tint(eff, C("ff9fe8ff")), f"{hud}/effect_background_ambient.png")
            inv = nine1(As("effect_background"), 4, 32, 32)
            out_gui(inv, "sprites/container/inventory/effect_background.png")
            out_gui(tint(inv, C("ff9fe8ff")), "sprites/container/inventory/effect_background_ambient.png")
        part("effect backgrounds", effects)

        # 2e. widgets
        w = "sprites/widget"

        def button(face, bw, bh):
            o = blank(bw, bh)
            fill(o, 0, 0, bw, bh, OUT)
            put(o, nine(As(face), 1, 1, 1, 3, bw - 2, bh - 2), 1, 1)
            for x, y in ((0, 0), (bw - 1, 0), (0, bh - 1), (bw - 1, bh - 1)):
                o.set(x, y, TRANSPARENT)
            return o

        def buttons():
            meta = nine9(200, 20, 2, 2, 2, 4)
            n, h, d = button("button_borderless_dark", 200, 20), button("button_borderless_lighthover", 200, 20), \
                bright(button("button_borderless_dark", 200, 20), 0.6)
            for pfx in ("button", "realms_button"):
                out_gui(n, f"{w}/{pfx}.png", meta)
                out_gui(h, f"{w}/{pfx}_highlighted.png", meta)
                out_gui(d, f"{w}/{pfx}_disabled.png", meta)
        part("buttons", buttons)

        def slider():
            meta = nine9(200, 20, 2, 2, 2, 3)
            out_gui(nine(As("toolbar_background"), 2, 2, 2, 3, 200, 20), f"{w}/slider.png", meta)
            hl = nine(As("toolbar_background"), 2, 2, 2, 3, 200, 20)
            for x in range(200):
                hl.set(x, 0, WHITE); hl.set(x, 19, WHITE)
            for y in range(20):
                hl.set(0, y, WHITE); hl.set(199, y, WHITE)
            out_gui(hl, f"{w}/slider_highlighted.png", meta)
            out_gui(button("button_borderless_light", 8, 20), f"{w}/slider_handle.png")
            out_gui(button("button_borderless_lighthover", 8, 20), f"{w}/slider_handle_highlighted.png")
        part("slider", slider)

        def checkbox():
            out_gui(scale(As("checkbox_space"), 20, 20), f"{w}/checkbox.png")
            out_gui(scale(As("checkbox_spaceHover"), 20, 20), f"{w}/checkbox_highlighted.png")
            out_gui(scale(As("checkbox_check"), 20, 20), f"{w}/checkbox_selected.png")
            out_gui(scale(As("checkbox_checkHover"), 20, 20), f"{w}/checkbox_selected_highlighted.png")
        part("checkbox", checkbox)

        def fields():
            meta = nine9(200, 20, 2, 2, 2, 2)
            out_gui(nine1(As("edit_box_indent"), 2, 200, 20), f"{w}/text_field.png", meta)
            out_gui(nine1(As("edit_box_indent_hover"), 2, 200, 20), f"{w}/text_field_highlighted.png", meta)
        part("text fields", fields)

        def scroller():
            meta = nine9(6, 32, 2, 2, 2, 2)
            out_gui(nine1(As("ScrollBox"), 2, 6, 32), f"{w}/scroller.png", meta)
            out_gui(nine1(As("ScrollGutterWithBG"), 2, 6, 32), f"{w}/scroller_background.png", meta)
        part("scroller", scroller)

        def tabs():
            meta = nine9(130, 24, 3, 3, 3, 0)
            for dst, src in (("tab", "TabTopBack"), ("tab_highlighted", "TabTopBackHover"), ("tab_selected", "TabTopFront"),
                             ("tab_selected_highlighted", "TabTopFrontHover")):
                out_gui(nine(As(src), 3, 3, 3, 0, 130, 24), f"{w}/{dst}.png", meta)
        part("tabs", tabs)

    # ---------------------------------------------------------- 3. pack.mcmeta + icon, report
    def finish(self):
        what = "items, blocks + GUI" if self.mode == "all" else "item icons"
        name = f"Actions & Stuff {self.release}" if self.release else "Actions & Stuff"
        meta = ('{\n  "pack": {\n    "description": "' + f"{name} look for Horizon ({what})" +
                '",\n    "min_format": 69,\n    "max_format": 999\n  }\n}')
        self.write("pack.mcmeta", meta)
        try:
            self.save(scale(self.A.load("items/diamond_sword.png"), 64, 64), "pack.png")
        except Missing:
            self.log.append("no pack.png (no A&S diamond_sword.png)")

    def report(self):
        out, J = self.out, self.J

        def pngs(prefix, recursive=False):
            return [p for p in out if p.startswith(prefix) and p.endswith(".png") and (recursive or "/" not in p[len(prefix):])]
        items = pngs(f"{TEX}item/")
        lines = [f"items: {len(items)}"]
        missing = [base(p) for p in J.listdir("textures/item") if f"assets/minecraft/{p}" not in out]
        summary = f"items: {len(items)}"
        b_missing = []
        if self.mode == "all":
            blocks = [p for p in pngs(f"{TEX}block/") if not re.search(r"_asv\d+$", base(p))]
            b_missing = [base(p) for p in J.listdir("textures/block") if f"assets/minecraft/{p}" not in out]
            gui = pngs(f"{TEX}gui/", True)
            lines += [f"blocks: {len(blocks)}", f"other world textures: {self.world_n}", f"entity textures: {self.ent_n}",
                      f"particles: {self.part_n}", f"random variants: {self.variant_n} extra textures, {self.bs_n} blockstates",
                      f"gui: {len(gui)}"]
            summary = (f"items: {len(items)}  blocks: {len(blocks)} (vanilla left: {len(b_missing)})  world: {self.world_n}  "
                       f"entity: {self.ent_n}  particles: {self.part_n}  variants: {self.variant_n} ({self.bs_n} blockstates)  "
                       f"gui: {len(gui)}")
        lines += ["", "# Java item textures left vanilla:"] + missing
        if self.mode == "all":
            lines += ["", "# Java block textures left vanilla:"] + b_missing
        lines += ["", "# notes:"] + self.log
        print(f"{summary}  (vanilla items left: {len(missing)})")
        return "\r\n".join(lines) + "\r\n"


def base(rel):
    return os.path.splitext(rel.rsplit("/", 1)[-1])[0]


def main():
    toml = os.path.join(ROOT, "horizon-mod", "horizon-mod.toml")
    default_game = None
    if os.path.exists(toml):
        with open(toml, encoding="utf-8") as f:
            default_game = re.search(r'^game\s*=\s*"([^"]+)"', f.read(), re.M)
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("pack", help="your Actions & Stuff .mcpack (or a .zip of it, or an unpacked folder)")
    ap.add_argument("--mode", choices=("icons", "all"), default="all", help="icons: item icons only; all: icons and textures")
    ap.add_argument("--subpack", default="", help="subpack folder, e.g. SP2; default: the pack's last one")
    ap.add_argument("--game", default=default_game.group(1) if default_game else "26.4.1",
                    help="Minecraft Java version whose textures are replaced")
    ap.add_argument("--java", default="", help="Java's assets/minecraft folder (default: a local Horizon install, else Mojang's)")
    ap.add_argument("--no-download", action="store_true", help="never download from Mojang")
    ap.add_argument("--out", default="", help="the zip to write")
    ap.add_argument("--keep", default="", help="also write the pack's files to this folder")
    a = ap.parse_args()
    if not os.path.exists(a.pack):
        fail(f"{a.pack} not found")
    os.makedirs(WORK, exist_ok=True)

    pack, manifest = bfm.find_resource_pack(bfm.unpack(os.path.abspath(a.pack)))
    if not pack:
        fail("no resource pack found in that file (no manifest.json with a 'resources' module)")
    version = bfm.check_pack(pack, manifest)
    subs = [s.get("folder_name") for s in manifest.get("subpacks", []) if s.get("folder_name")]
    subpack = a.subpack or (subs[-1] if subs else "")
    if subpack and not os.path.isdir(os.path.join(pack, "subpacks", subpack)):
        fail(f"subpack '{subpack}' is not in this pack; it has: {', '.join(subs) or 'none'}")
    print(f"subpack: {subpack or 'none'}; mode: {a.mode}")

    step("Getting Java's textures")
    java = a.java or local_java_assets(a.mode)
    if java:
        print(f"using {java}")
    elif a.no_download:
        fail("no local Java textures (and --no-download)")
    else:
        java = mojang_java_assets(a.game, a.mode)

    A = Pack(pack, subpack)
    if not A.listdir("items"):
        fail("this pack (with this subpack) has no item textures")
    b = Build(A, Java(java), a.mode, bfm.TESTED_VERSIONS.get(version))
    step("Converting item icons")
    b.items()
    if a.mode == "all":
        step("Converting block, entity, particle and world textures")
        b.blocks()
        b.entities()
        step("Adding random block variants")
        b.variants()
        step("Restyling the GUI")
        b.gui()
    b.finish()
    log_text = b.report()
    with open(os.path.join(WORK, "resource-pack-log.txt"), "w", encoding="utf-8", newline="") as f:
        f.write(log_text)

    step("Writing the zip")
    out = a.out or os.path.join(ROOT, "dist", "Actions-and-Stuff-Java" + ("-icons" if a.mode == "icons" else "") + ".zip")
    os.makedirs(os.path.dirname(os.path.abspath(out)), exist_ok=True)
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        for rel in sorted(b.out):
            z.writestr(rel, b.out[rel])
    if a.keep:
        for rel, data in b.out.items():
            dst = os.path.join(a.keep, *rel.split("/"))
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            with open(dst, "wb") as f:
                f.write(data)
    print(f"{len(b.out)} files\nDone: {out}")


if __name__ == "__main__":
    main()
