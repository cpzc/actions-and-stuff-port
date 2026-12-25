# Actions & Stuff — Java resource pack for Horizon (26.4.1)

A Java resource pack with the look of the Bedrock pack Actions & Stuff 1.13 (SP2): item icons, block textures, sky and other world textures, plus GUI/HUD.

## Build

The easy way is the build page: switch on **Java resource pack** before you click **Build**, and pick **Icons only** or **Icons and textures**.

On your own computer, with Python 3 and Pillow:

```sh
python -I tools/build_resource_pack.py "path/to/Actions-and-Stuff.mcpack" --mode all
```

- `--mode icons` makes item icons only. `--mode all` (the default) adds everything below.
- Java's own textures (for names, sizes and `.mcmeta` files) come from your Horizon install if there is one, otherwise from the game's client jar on Mojang's servers.
- The zip is written to `dist/`. Put it in your instance's `resourcepacks` folder and turn it on in game.
- The textures left vanilla are listed in `build-work/resource-pack-log.txt`.

## What it does

The counts below were measured on Minecraft 26.3. Java 26.4.1 has a few more textures (836 item and 1322 block files).

**Items:** 815 of Java's 831 item textures.
- Same-name files are copied as-is. Bedrock names are mapped to Java names (`beef_cooked`→`cooked_beef`, `gold_*`→`golden_*`, `record_*`→`music_disc_*`, `dye_powder_*`, spawn eggs, candles, harnesses, spears, nautilus armor, …).
- The dyeable TGAs (leather armor, horse armor, firework star, wolf armor) are split by alpha into Java's tinted and untinted layers.
- The compass, recovery compass and clock atlases are cut into the `_00…` frames.
- The log lists the 16 that stay vanilla: held-in-hand spear models, `spyglass_model`, and a few textures A&S doesn't have.

**Blocks:** 1237 of Java's 1300 block textures.
- Same-name files are copied. Bedrock names are mapped to Java names (`planks_oak`→`oak_planks`, `wool_colored_silver`→`light_gray_wool`, `stonebrick_mossy`, `door_*_lower/upper`, corals, crops, rails, command blocks, …), including A&S's own misspelt file names.
- Animated textures (water, lava, fire, portal, A&S's animated amethyst, stems, lanterns, …) get a `.mcmeta` built from A&S's `flipbook_textures.json` (frame time, blending, frame order).
- Special cases: grass side is split into Java's base + biome-tinted overlay, redstone dust is rotated into `line0`/`line1`, water uses Bedrock's grey (tintable) textures, and the pre-coloured lily pad is made grey so Java's tint doesn't darken it.
- The block-breaking crack stages come from A&S's `environment` folder.
- PBR maps (`_mer`, `_normal`) are left out: Java doesn't use them.
- A&S keeps its sandstone, red sandstone, rail and piston top in `*_normal` files. Those four are used; the other `_normal` files are real normal maps and stay out.
- Beds and signs are block models in 26.4.1. Each bed's per-face textures (top, sides, ends and legs) are cut from the Bedrock bed texture. Standing, wall and hanging signs are rebuilt from A&S's old sign layouts into Java's 32×32 sign layouts.
- Chains: A&S's two chain planes (`chain1`, `chain2`) are joined into Java's single chain texture, for iron and all copper stages.
- Left vanilla (listed in the log): the 1.21+ dried ghast, debug and test blocks, and a few textures A&S doesn't have (conduit, big dripleaf tip, shelf mushrooms, …).

**Random variants:** when A&S's `terrain_texture.json` gives a block several weighted textures (ores, bookshelves, stone bricks, sand, logs, flowers, …), each extra texture becomes `block/<name>_asv<n>` with a child model. The block's blockstate becomes a weighted list with the same weights. 179 extra textures across 88 blockstates. Rotations and multipart rules are kept.

**Block entities** (into `textures/entity/`):
- Chests: normal, trapped, ender and the four copper stages, single and double (`_left`/`_right`). The Bedrock textures use the pre-1.15 layout, so each box's faces are swapped and rotated into the modern layout. Double chests are split from Bedrock's one 128×64 texture.
- Shulker boxes (all colours), bell body, banner base and decorated pot base/side.

**Particles:** A&S's `particles.png` sheet is cut into Java's per-particle files (smoke, splash, bubble, flame, lava, notes, crit, hearts, drips, effect/spell/spark/glitter frames, enchanting glyphs, flash). Its strips give the campfire smoke, geyser and noxious gas frames. 128 files.

**Other world textures:** sun, the 8 moon phases (cut from Bedrock's 4×2 atlas), end sky, end flash, grass/foliage colormaps, 21 paintings, the pumpkin overlay and the map background.

**GUI:**
- **Containers and recipe book:** every container screen and container sprite is recoloured from Java's palette to A&S's. That gives the light grey panel, near-black outline, 1px bevel, dark 2px bottom edge and blue-grey slots. All layouts stay exact.
- **HUD:**
  - Hearts (including all status and hardcore variants), hunger, armor and air come straight from A&S.
  - The hotbar is built from A&S's 9 slot pieces plus caps. The selection frame is the green A&S slot.
  - The XP bar is 14 A&S segments. The jump bar and effect backgrounds also come from A&S.
- **Widgets:**
  - Buttons use A&S's button faces: dark normally and green on hover. Java draws button text in white, so the light A&S button would be unreadable.
  - Checkboxes, text fields, scrollers, slider and tabs also use A&S pieces.
  - The armor and shield slot icons come from A&S.

Java file names and sizes are kept. Nine-slice `.mcmeta` files are written to match the new borders.
