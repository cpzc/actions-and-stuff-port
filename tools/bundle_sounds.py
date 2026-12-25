"""Bundles A&S's sound events as the mod's own Java sounds.

usage: python tools/bundle_sounds.py [pack] [java-client-assets]

Writes into horizon-mod/assets/actions_and_stuff/:
  sounds.json          one Java sound event per A&S event (`oreville_ans:cuagqk_2d` becomes
                       `actions_and_stuff:oreville_ans.cuagqk_2d`), each sound with its pitch
                       and volume, attenuation from the event's max_distance.
  sounds/oreville/...  A&S's own .ogg files.
  ans/sounds.json      event -> Java mixer category (player, neutral, hostile, block...).
Sounds that name Bedrock's vanilla files (`sounds/step/stone1`) point at Java's own
(`minecraft:step/stone1`, `armor/` -> `item/armor/`); one Java doesn't have is dropped.
"""
import glob
import json
import os
import shutil
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PACK = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser("~/Downloads/Actions-And-Stuff-1.13")
OUT = os.path.join(ROOT, "horizon-mod", "assets", "actions_and_stuff")


def java_sounds():
    if len(sys.argv) > 2:
        roots = [sys.argv[2]]
    else:
        roots = sorted(glob.glob(os.path.join(os.environ["APPDATA"], "horizon-launcher", "versions", "*", ".local",
                                              "horizon-client", "*", "assets", "minecraft", "sounds")), reverse=True)
    for r in roots:
        if os.path.isdir(r):
            out = set()
            for d, _, fs in os.walk(r):
                for f in fs:
                    if f.endswith(".ogg"):
                        out.add(os.path.relpath(os.path.join(d, f), r).replace("\\", "/")[:-4])
            return out
    return set()


def event_name(e):
    return e.lower().replace(":", ".")


def main():
    with open(os.path.join(PACK, "sounds", "sound_definitions.json"), encoding="utf-8") as f:
        sd = json.load(f)
    defs = sd.get("sound_definitions", sd)
    java = java_sounds()
    by_base = {}
    for j in java:
        by_base.setdefault(j.rsplit("/", 1)[-1], []).append(j)

    def java_name(rel):
        for cand in (rel, "item/" + rel):
            if cand in java:
                return cand
        hits = by_base.get(rel.rsplit("/", 1)[-1], [])
        return hits[0] if len(hits) == 1 else None

    sdir = os.path.join(OUT, "sounds")
    if os.path.isdir(sdir):
        shutil.rmtree(sdir)
    events, cats, copied, dropped = {}, {}, set(), 0
    for e, v in defs.items():
        if not isinstance(v, dict) or not isinstance(v.get("sounds"), list):
            continue
        dist = v.get("max_distance")
        out = []
        for s in v["sounds"]:
            s = s if isinstance(s, dict) else {"name": s}
            n = s.get("name", "")
            rel = n[len("sounds/"):] if n.startswith("sounds/") else n
            src = os.path.join(PACK, n + ".ogg")
            if n and os.path.exists(src):
                name = "actions_and_stuff:" + rel.lower()
                if rel not in copied:
                    dst = os.path.join(sdir, rel.lower() + ".ogg")
                    os.makedirs(os.path.dirname(dst), exist_ok=True)
                    shutil.copy2(src, dst)
                    copied.add(rel)
            else:
                j = java_name(rel) if rel else None
                if not j:
                    dropped += 1
                    continue
                name = "minecraft:" + j
            entry = {"name": name}
            if "volume" in s:
                entry["volume"] = max(0.0, min(1.0, float(s["volume"])))
            if "pitch" in s:
                entry["pitch"] = float(s["pitch"])
            if dist:
                entry["attenuation_distance"] = int(dist)
            out.append(entry)
        if out:
            events[event_name(e)] = {"sounds": out}
            cats[e] = v.get("category") or "neutral"
    with open(os.path.join(OUT, "sounds.json"), "w", encoding="utf-8") as f:
        json.dump(events, f, separators=(",", ":"))
    os.makedirs(os.path.join(OUT, "ans"), exist_ok=True)
    with open(os.path.join(OUT, "ans", "sounds.json"), "w", encoding="utf-8") as f:
        json.dump(cats, f, separators=(",", ":"))
    print(f"{len(events)} sound events, {len(copied)} files copied, {dropped} sounds dropped "
          f"({len(java)} Java sounds found)")


if __name__ == "__main__":
    main()
