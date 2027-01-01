"""Bundles A&S's sound events as the mod's own Java sounds.

usage: python tools/bundle_sounds.py [pack] [java-client-assets]

Writes into horizon-mod/assets/actions_and_stuff/:
  sounds.json          one Java sound event per A&S event (`oreville_ans:cuagqk_2d` becomes
                       `actions_and_stuff:oreville_ans.cuagqk_2d`), each sound with its pitch
                       and volume, attenuation from the event's max_distance.
  sounds/oreville/...  A&S's own .ogg files.
  ans/sounds.json      event -> Java mixer category (player, neutral, hostile, block...).
  ans/voices.json      the game's own mob sounds that the pack's sounds.json mutes or swaps
                       (read by src/voices.rs): {"entities": {mob: {"events", "key", "map"}},
                       "named": {Java event: ...}}, each event null (silence) or
                       [Java event, volume, lowest pitch, highest pitch].
Sounds that name Bedrock's vanilla files (`sounds/step/stone1`) point at Java's own
(`minecraft:step/stone1`, `armor/` -> `item/armor/`); one Java doesn't have is dropped.
"""
import glob
import importlib.util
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


# Bedrock's names for what Java calls otherwise. The voices part of this script was rebuilt
# from the voices.json of an earlier build: what it can't translate is left as the game has it
# and printed, never guessed.
EVENTS = {"mad": "angry", "fuse": "primed"}
MOBS = {"polarbear": "polar_bear"}
LAST = {"say": "ambient", "idle": "ambient", "hit": "hurt"}
VANILLA = {"mob.polarbear_baby.idle": "entity.polar_bear.ambient_baby"}
NAMED = {"ignite": "item.flintandsteel.use"}


def vanilla_event(sound):
    """Java's event for a sound of Bedrock's own (`mob.zombie.say`), or None."""
    if sound in VANILLA:
        return VANILLA[sound]
    parts = sound.split(".")
    if len(parts) != 3 or parts[0] != "mob":
        return None
    return f"entity.{MOBS.get(parts[1], parts[1])}.{LAST.get(parts[2], parts[2])}"


def pitches(p):
    return [p[0], p[-1]] if isinstance(p, list) and p else [p, p]


def voice_events(block, defs, volume, pitch, left):
    """A block's events as voices.rs reads them, by Java event name."""
    volume, pitch = block.get("volume", volume), block.get("pitch", pitch)
    out = {}
    for name, e in (block.get("events") or {}).items():
        e = e if isinstance(e, dict) else {"sound": e}
        sound = e.get("sound") or ""
        if not sound:
            out[EVENTS.get(name, name)] = None
            continue
        if sound in defs or sound.startswith("oreville_ans:"):
            to = "actions_and_stuff:" + event_name(sound)
        else:
            to = vanilla_event(sound)
            if not to:
                left.add(sound)
                continue
            to = "minecraft:" + to
        v = e.get("volume", volume)
        v = v[0] if isinstance(v, list) and v else v
        out[EVENTS.get(name, name)] = [to, float(v), *pitches(e.get("pitch", pitch))]
    return out


def write_voices(defs):
    path = os.path.join(PACK, "sounds.json")
    sounds = {}
    if os.path.isfile(path):
        # The pack's JSON may hold comments: read it as the other bundler does.
        spec = importlib.util.spec_from_file_location("bundle_pack", os.path.join(ROOT, "tools", "bundle_pack.py"))
        bundle_pack = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(bundle_pack)
        sounds = bundle_pack.read_json(path)
    else:
        print("warning: the pack has no sounds.json: mobs keep the game's own sounds")
    entities, named, left = {}, {}, set()
    for mob, block in ((sounds.get("entity_sounds") or {}).get("entities") or {}).items():
        mob = mob.removeprefix("minecraft:")
        volume, pitch = block.get("volume", 1.0), block.get("pitch", 1)
        events = voice_events(block, defs, volume, pitch, left)
        if mob == "parrot":
            # Java plays these as sounds of their own, not as the parrot's.
            for k in [k for k in events if k.startswith("imitate.")]:
                named["entity.parrot." + k] = events.pop(k)
        voice = {"events": events}
        variants = block.get("variants") or {}
        if variants.get("key") and variants.get("map"):
            voice["key"] = variants["key"]
            voice["map"] = {str(k): voice_events(b, defs, volume, pitch, left) for k, b in variants["map"].items()}
        if events or "map" in voice:
            entities[mob] = voice
    for name, e in voice_events(sounds.get("individual_event_sounds") or {}, defs, 1.0, 1, left).items():
        java = NAMED.get(name, name)
        if java.startswith("item.") and e and e[0].startswith("actions_and_stuff:"):
            named[java] = e
    with open(os.path.join(OUT, "ans", "voices.json"), "w", encoding="utf-8") as f:
        json.dump({"entities": entities, "named": named}, f, separators=(",", ":"))
    print(f"{len(entities)} mobs' own sounds, {len(named)} other sounds"
          + (f"; left as the game has them: {', '.join(sorted(left))}" if left else ""))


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
    events, cats, copied, dropped, silent = {}, {}, set(), 0, {}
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
        elif v["sounds"]:
            silent[e] = sorted({s.get("name", "") if isinstance(s, dict) else s for s in v["sounds"]})
    with open(os.path.join(OUT, "sounds.json"), "w", encoding="utf-8") as f:
        json.dump(events, f, separators=(",", ":"))
    os.makedirs(os.path.join(OUT, "ans"), exist_ok=True)
    with open(os.path.join(OUT, "ans", "sounds.json"), "w", encoding="utf-8") as f:
        json.dump(cats, f, separators=(",", ":"))
    write_voices(defs)
    print(f"{len(events)} sound events, {len(copied)} files copied, {dropped} sounds dropped "
          f"({len(java)} Java sounds found)")
    # The mod plays the game's own sound in the place of these.
    for e, names in silent.items():
        print(f"no Java sound for {e}: {', '.join(names)}")


if __name__ == "__main__":
    main()
