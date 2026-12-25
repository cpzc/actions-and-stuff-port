"""Draws a contact sheet of the mobs mobcheck dumped (DUMP=<file.json>): each entity seen from
the front and from its left side, textured from the pack.

    python -I tools/mob_sheet.py <dump.json> <pack dir> <out.png> [columns]

Every quad is cut into its texels and each texel painted as a small polygon, far first, so
the sheet needs nothing but Pillow.
"""
import json
import math
import os
import sys

from PIL import Image, ImageDraw

CELL = 220


def find_texture(pack, path, cache):
    if path in cache:
        return cache[path]
    img = None
    for root in (os.path.join(pack, "subpacks", "SP2"), pack):
        for ext in (".png", ".tga"):
            p = os.path.join(root, path + ext)
            if os.path.exists(p) and os.path.getsize(p) > 0:
                try:
                    img = Image.open(p).convert("RGBA")
                except Exception:
                    img = None
                break
        if img:
            break
    cache[path] = img
    return img


def project(p, view):
    x, y, z = p
    if view == "front":
        # A&S models face -z; seen from the front, the model's +x is on the viewer's right.
        return (x, -y, z)
    if view == "side":
        return (-z, -y, -x)
    # three-quarter
    a = math.radians(35)
    rx = x * math.cos(a) - z * math.sin(a)
    rz = x * math.sin(a) + z * math.cos(a)
    return (rx, -y, rz)


def draw_entity(draws, pack, cache, view):
    polys = []
    for d in draws:
        tex = find_texture(pack, d["texture"], cache)
        gw, gh = d["size"]
        for corners, uv in d["quads"]:
            u0, v0, u1, v1 = uv
            if tex is not None:
                sx, sy = tex.width / gw, tex.height / gh
            else:
                sx = sy = 1
            # Texel grid across the quad: TL, BL, BR, TR.
            nu = max(1, min(32, int(round(abs(u1 - u0) * sx))))
            nv = max(1, min(32, int(round(abs(v1 - v0) * sy))))
            tl, bl, br, tr = corners

            def at(a, b):
                top = [tl[k] + (tr[k] - tl[k]) * a for k in range(3)]
                bot = [bl[k] + (br[k] - bl[k]) * a for k in range(3)]
                return [top[k] + (bot[k] - top[k]) * b for k in range(3)]

            for i in range(nu):
                for j in range(nv):
                    if tex is not None:
                        tu = (u0 + (u1 - u0) * (i + 0.5) / nu) * sx
                        tv = (v0 + (v1 - v0) * (j + 0.5) / nv) * sy
                        px = tex.getpixel((min(tex.width - 1, max(0, int(tu))), min(tex.height - 1, max(0, int(tv)))))
                        if px[3] < 128:
                            continue
                        col = px[:3]
                    else:
                        col = (255, 0, 255)
                    pts = [at(i / nu, j / nv), at((i + 1) / nu, j / nv), at((i + 1) / nu, (j + 1) / nv), at(i / nu, (j + 1) / nv)]
                    pr = [project(p, view) for p in pts]
                    depth = sum(p[2] for p in pr) / 4
                    polys.append((depth, [(p[0], p[1]) for p in pr], col))
    return polys


def main():
    dump, pack, out = sys.argv[1], sys.argv[2], sys.argv[3]
    cols = int(sys.argv[4]) if len(sys.argv) > 4 else 6
    data = json.load(open(dump, encoding="utf-8"))
    cache = {}
    names = sorted(data)
    rows = math.ceil(len(names) / cols)
    sheet = Image.new("RGB", (cols * CELL * 2, rows * (CELL + 16)), (60, 70, 80))
    dr = ImageDraw.Draw(sheet)
    for n, name in enumerate(names):
        ox = (n % cols) * CELL * 2
        oy = (n // cols) * (CELL + 16)
        dr.text((ox + 4, oy + 2), name.replace("minecraft:", ""), fill=(255, 255, 255))
        for k, view in enumerate(("front", "side")):
            polys = draw_entity(data[name], pack, cache, view)
            if not polys:
                continue
            xs = [p[0] for _, ps, _ in polys for p in ps]
            ys = [p[1] for _, ps, _ in polys for p in ps]
            span = max(max(xs) - min(xs), max(ys) - min(ys), 1)
            s = (CELL - 20) / span
            cx, cy = (max(xs) + min(xs)) / 2, (max(ys) + min(ys)) / 2
            polys.sort(key=lambda p: -p[0])
            bx, by = ox + k * CELL + CELL / 2, oy + 16 + CELL / 2
            for _, ps, col in polys:
                dr.polygon([(bx + (x - cx) * s, by + (y - cy) * s) for x, y in ps], fill=col)
    sheet.save(out)
    print(out, sheet.size)


if __name__ == "__main__":
    main()
