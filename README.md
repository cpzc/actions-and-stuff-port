<div align="center">

<img src="docs/images/icon.png" alt="" width="96" height="96">

# Actions & Stuff → Horizon

**An unofficial native Horizon mod that brings the Actions & Stuff animation pack to Minecraft Java 26.4.1.**

[![build](https://github.com/cpzc/actions-and-stuff-port/actions/workflows/build.yml/badge.svg)](https://github.com/cpzc/actions-and-stuff-port/actions/workflows/build.yml)
![Rust](https://img.shields.io/badge/Rust-engine-b7410e?logo=rust&logoColor=white)
![Minecraft](https://img.shields.io/badge/Minecraft-26.4.1-62b47a)
![Horizon](https://img.shields.io/badge/Horizon-ee172b7-4a6fa5)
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
- **Sounds**: sounds keyed in A&S's animations play in game.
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
4. **Hooks**: `render_player_pre`, `render_living_pre` and `render_hand` cancel vanilla's model and draw A&S's instead.

The engine has no dependencies and its own JSON parser, because Horizon native mods can't use registry crates.

| Path | What it is |
| --- | --- |
| [`engine/`](engine) | `actions_engine`: Molang, animations, controllers, client entities, attachables, geometry, render controllers. `src/bin/` has offline checkers (`fpcheck`, `mobcheck`, `bench`, ...). |
| [`horizon-mod/`](horizon-mod) | The mod: `src/lib.rs` (player and first-person hooks), `src/mobs.rs` (mobs). `src/engine/` is a synced copy; edit `engine/` instead. |
| [`tools/`](tools) | Pack checking and unpacking, asset bundling, packaging, the resource pack builder, and the in-game test script. |
| [`site/`](site) | The build page, published on GitHub Pages. It contains no pack content. |
| [`docs/`](docs) | The build guide and the resource pack notes. |

## Working on the mod

You need Rust (stable), Python 3 with Pillow, the Horizon launcher on build `ee172b7b26ebc080a62d0914363e5e3c4de68c84` with native mods enabled, and your own copy of Actions & Stuff.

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
- [x] Enchantment glint, as a soft purple sheen
- [x] Mobs with variants, equipment and LOD, in singleplayer and LAN worlds you host
- [x] Animation sounds
- [x] Build page and Java resource pack

Not yet, or not possible with Horizon today:

- [ ] Emissive materials, and the scrolling glint texture (Horizon's `set_glint` shows nothing on atlas sprites)
- [ ] Projectiles, minecarts and XP orbs (Horizon has no hook for them)
- [ ] A&S's first-person full-body option
- Particles stay vanilla: Horizon can't draw A&S's particle effects.
- Other players stay vanilla: Horizon doesn't report their attacks or give their skins.
- Mobs on servers you don't host stay vanilla: those servers don't send the mod the mob data.
