<div align="center">

<img src="docs/images/icon.png" alt="" width="96" height="96">

# Actions & Stuff → Horizon

**An unofficial native Horizon mod that brings the Actions & Stuff animation pack to Minecraft Java 26.4.1.**

[![build](https://github.com/cpzc/actions-and-stuff-port/actions/workflows/build.yml/badge.svg)](https://github.com/cpzc/actions-and-stuff-port/actions/workflows/build.yml)
![Rust](https://img.shields.io/badge/Rust-engine-b7410e?logo=rust&logoColor=white)
![Minecraft](https://img.shields.io/badge/Minecraft-26.4.1-62b47a)
![Horizon](https://img.shields.io/badge/Horizon-b7fad5b-4a6fa5)
![Unofficial](https://img.shields.io/badge/port-unofficial-555)

**[Build your mod →](https://cpzc.github.io/actions-and-stuff-port/)** · [Build guide](docs/BUILD_YOUR_OWN.md) · [Resource pack](docs/RESOURCE_PACK.md)

<img src="docs/images/sunset-valley.jpg" alt="First person above a river valley at sunset, holding a lantern in the off hand and a diamond sword in the main hand, with cherry trees along the ridge" width="100%">

</div>

A Rust runtime for Bedrock animations drives players, mobs and first-person items with the pack's own Molang, animations and controllers. The pack isn't included: you build the mod in your browser from your own copy.

> [!NOTE]
> Unofficial fan project, not affiliated with or endorsed by Oreville Studios, Mojang or Microsoft. Actions & Stuff belongs to Oreville Studios.

## Contents

- [Features](#features)
- [Get it](#get-it)
- [How it works](#how-it-works)
- [Working on the mod](#working-on-the-mod)
- [Status](#status)

## Features

- **Players**: A&S's 88-bone player replaces the vanilla model in third person, with your own skin and slim arms.
- **First person**: arms and held items follow A&S's first-person animations: swinging, eating, drinking, bows, crossbows, shields, spyglass, fishing rod, mace smash.
- **Mobs**: every living mob that A&S has a client entity for uses A&S's model and animations, including variants, colours, saddles, held items and hurt tint.
- **Movement**: sprinting, jumping, swimming, climbing and riding boats and horses use A&S's animation controllers.
- **Effects**: A&S's own particles (landing dust and shockwaves, walking dust, mob effects), glowing eyes, enchantment glint and glowing outlines.
- **Holsters**: your sword or tool hangs on your back or hip in third person.
- **Stances**: you hold swords, axes, maces, crossbows, spears and torches the way A&S poses them.
- **Things**: arrows, tridents, thrown items, fireballs, minecarts, XP orbs, end crystals and cushions use A&S's models.
- **World**: A&S's grass, leaf, water, sky and fog colours for each biome.
- **Settings**: the pack's own settings, in the game under **Options... → Mods... → Actions & Stuff → Config**.
- **Sounds**: sounds keyed in A&S's animations play in game, and mobs use A&S's voices.
- **Resource pack** (optional): A&S's item icons, or icons plus block, world and GUI textures, as a Java resource pack.

<img src="docs/images/animals.gif" alt="Animated: a player in diamond armour rides a horse across a cherry grove hilltop above a misty valley, a sheep and a cow walking behind, past a pig, a fox and a llama" width="100%">

<sub>Clip and screenshot taken in game with the mod, its Java resource pack and the Luminarch shader pack. Shaders are not included.</sub>

## Get it

1. Open the **[build page](https://cpzc.github.io/actions-and-stuff-port/)** and drop in your Actions & Stuff `.mcpack`. It's checked straight away: A&S 1.13 is tested, other A&S versions build with a warning, other packs are refused.
2. Pick the Horizon version (the tested one is preselected), the pack style, and whether you also want the Java resource pack. The build takes a few minutes.
3. In the Horizon launcher, install the same Horizon version. Put the `.hmod` in your instance's `horizon-native-mods` folder (not `horizon-mods`, where it is ignored), switch it on under the instance's installed mods, and allow native mods when the launcher asks. The launcher compiles it before the first start, which can take 15 minutes or more on a slower PC.

> [!TIP]
> Everything runs in your browser and your pack is never uploaded. Prefer GitHub or the command line? See [BUILD_YOUR_OWN.md](docs/BUILD_YOUR_OWN.md).

> [!IMPORTANT]
> Don't share the files you build: they contain Actions & Stuff. Anyone who wants the mod can build their own from their own copy of the pack.

## How it works

```mermaid
flowchart LR
    P[A&S pack<br/>.mcpack] -->|build_from_mcpack.py| X[pack files]
    X -->|bundle_pack.py| A[mod assets<br/>JSON bundles + 256px texture tiles]
    E[engine/<br/>actions_engine] -->|package_mod.py| M[horizon-mod]
    A --> M
    M --> H[.hmod]
    H -->|Horizon launcher compiles it| G[Minecraft 26.4.1]
```

The build page runs these Python tools in your browser with Pyodide. The `.hmod` holds the mod's Rust source and the bundled assets, and the Horizon launcher compiles it on your computer.

Each frame, the mod's hooks ask the engine to pose a model, then draw it through Horizon's stable mod API:

1. **Molang**: a compiler and evaluator for every expression in the pack (9,000+ strings, 0 parse errors), answered from live game state.
2. **Animations and controllers**: linear, step and Catmull-Rom keyframes, timelines, loop modes, and state machines with blending.
3. **Geometry**: Bedrock bones become push / translate / rotate / pop, and every cube becomes six textured quads, so per-cube rotations and per-face UVs are exact.
4. **Hooks**: `render_player_pre`, `render_living_pre` and `render_hand` cancel vanilla's model and draw A&S's instead. Things that aren't mobs have no such hook: a built-in resource pack empties their vanilla textures, and the mod draws A&S's models into the world.
5. **Effects**: a Bedrock particle engine, glints, outlines and the sky are drawn with the mod's own render pipelines.

The engine has no dependencies and its own JSON parser, because Horizon native mods can't use registry crates.

| Path | What it is |
| --- | --- |
| [`engine/`](engine) | `actions_engine`: Molang, animations, controllers, client entities, attachables, geometry, render controllers. `src/bin/` has offline checkers (`fpcheck`, `mobcheck`, `bench`, ...). |
| [`horizon-mod/`](horizon-mod) | The mod: `src/lib.rs` (player and first-person hooks), `mobs.rs` (mobs), `things.rs` (projectiles, minecarts and the like), `fx.rs` and `glow.rs` (particles, glint, outlines), `skies.rs` (biome colours and fog), `voices.rs` (sounds), `settings.rs` (settings menu). `src/engine/` is a synced copy; edit `engine/` instead. |
| [`tools/`](tools) | Pack checking and unpacking, asset bundling, packaging, the resource pack builder, and the in-game test script. |
| [`site/`](site) | The build page, published on GitHub Pages. It contains no pack content. |
| [`docs/`](docs) | The build guide and the resource pack notes. |

## Working on the mod

You need Rust (stable), Python 3 with Pillow, the Horizon launcher on build `b7fad5b4222906033b3a3621924169e9256b1eee` with native mods enabled, and your own copy of Actions & Stuff.

```sh
# 1. Engine tests
cd engine && cargo test --release && cd ..

# 2. Bundle the pack into the mod (only when pack data changes)
python -I tools/bundle_pack.py <pack> <subpack> horizon-mod <pack>

# 3. Package and build
python -I tools/package_mod.py
horizon-launcher native-build dist/actions_and_stuff --instance horizon
```

To test in game, run `sh tools/test_game.sh <shot.png> [world] [item]`. It starts a separate test instance through the launcher (the script's header has the one-time setup), takes screenshots and prints the mod's debug log.

> [!NOTE]
> The pack isn't in this repository. Unpack your copy with `tools/brarchive.py`, or let `tools/build_from_mcpack.py` do every step from the `.mcpack`.

## Status

Working:

- [x] Pack loading: 3,497 animations, 948 controllers, 116 entities, 1,700 attachables, 0 errors
- [x] First-person arms, held items and item-use animations
- [x] Third-person player, own skin, slim arms
- [x] Swimming, climbing, riding, sleeping
- [x] Moving enchantment glint, glowing outlines and glowing mob parts
- [x] A&S's particles: landing, walking and mob effects
- [x] Holstered items on the back or hip
- [x] Projectiles, minecarts, XP orbs, end crystals and cushions
- [x] Boats and rafts, with the player's own paddles, and armour stands with the pack's 3D armour
- [x] Biome sky, fog, grass, leaf and water colours
- [x] In-game settings menu with the pack's own settings
- [x] Mobs with variants, equipment and LOD, in singleplayer and LAN worlds you host
- [x] Mannequins, with their skin, armour and held items
- [x] Animation sounds
- [x] The pack's own effects in place of Java's particles (smoke, crits, hearts, portals and more)
- [x] Build page and Java resource pack

Not yet, or not possible with Horizon today:

- [ ] Other players on servers you don't host: built, but not tested with real players yet.
- [ ] Most animals and villagers on servers you don't host: the client isn't told their variant, profession or saddle, so they stay Java's. Mobs with one look (creepers, spiders, golems) and those told apart by their gear (zombies, skeletons, piglins, illagers) are A&S's there. That is checked in a world made to look like someone else's server (`ANS_REMOTE=1`), not on a real one; there, a skeleton doesn't aim before it shoots and a charged creeper looks like a plain one.
- Vibrant Visuals lighting, and the volumetric fog that A&S only shows with it, have no counterpart in Java.

> [!IMPORTANT]
> The mod changes a few of the game's own functions (`src/mixins/`), so it fits only the Horizon build in `horizon-mod.toml`. For any other build the build page leaves those changes out: Java's own particles stay, block bits are darker, your body vanishes when you die, and armour stands on servers you don't host keep their default pose.
