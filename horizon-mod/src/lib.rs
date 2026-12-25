//! Actions & Stuff for Horizon (unofficial port).
//!
//! The Bedrock animation runtime (`engine/`, shared with the `actions_engine` crate) runs inside
//! the game. The pack's animations, controllers, entities, attachables and models ship in the
//! mod's assets as `ans/bundle_NN.json`, and its textures as `actions_and_stuff:entity/...`.
//!
//! This file draws the player, first and third person, and the held items; `mobs.rs` draws the
//! mobs. Both write progress to
//! `%TEMP%\actions_and_stuff-debug.log` (mods have no logger of their own).

// The engine's modules sit at the crate root so their `crate::` paths resolve as in its own crate.
#[allow(dead_code, unused_imports)]
#[path = "engine/anim.rs"]
mod anim;
#[allow(dead_code, unused_imports)]
#[path = "engine/controller.rs"]
mod controller;
#[allow(dead_code, unused_imports)]
#[path = "engine/geo.rs"]
mod geo;
#[allow(dead_code, unused_imports)]
#[path = "engine/json.rs"]
mod json;
#[allow(dead_code, unused_imports)]
#[path = "engine/molang/mod.rs"]
mod molang;
#[allow(dead_code, unused_imports)]
#[path = "engine/pack.rs"]
mod pack;
#[allow(dead_code, unused_imports)]
#[path = "engine/pose.rs"]
mod pose;
#[allow(dead_code, unused_imports)]
#[path = "engine/render.rs"]
mod render;
#[allow(dead_code, unused_imports)]
#[path = "engine/runner.rs"]
mod runner;
/// A&S's mobs (zombies, villagers...): see `mobs.rs`.
mod mobs;

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;




use mod_api::{
    self, ClientHost, ClientTickPostEvent, DrawContext, Flow, Hand, Hooks, Identifier, KeyConflictContext,
    KeyRegistration, PackType, Registrar, RegistrationContext, RenderHandEvent, RenderPlayerPreEvent,
    InteractionKeyMappingTriggeredEvent,
    CommandEvent, RegisterClientCommandsEvent, ScreenKeyPressedPreEvent,
    ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent, ScreenMouseDraggedPreEvent,
    ScreenRenderPostEvent, ScreenView,
};

#[allow(unused_imports)]
use mod_api::prelude::*;

use crate::molang::Value;
use crate::pack::Pack;
use crate::runner::Runner;

const NS: &str = "actions_and_stuff";

/// A&S's pack settings (1.13+), each as the options selected: the defaults from its manifest.
static SETTINGS: std::sync::OnceLock<std::collections::HashMap<String, Vec<String>>> = std::sync::OnceLock::new();

fn setting(name: &str) -> &'static [String] {
    SETTINGS.get().and_then(|m| m.get(name)).map(|v| v.as_slice()).unwrap_or(&[])
}

fn debug_path() -> std::path::PathBuf {
    std::env::temp_dir().join("actions_and_stuff-debug.log")
}

/// Starts a new debug log when the last ones have grown past 1 MiB; one old log is kept.
fn rotate_debug_log() {
    let path = debug_path();
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::rename(&path, path.with_extension("old.log"));
    }
}

fn debug(line: &str) {
    let path = debug_path();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

/// What the engine asks the game. For now a stand-in: first person, standing still.
/// Bedrock item tags A&S asks about (`oreville:is_mace`, `minecraft:is_sword`, ...). Its
/// behaviour pack defines the `oreville:` ones; here both come from the Java item id.
fn item_has_tag(item: &str, tag: &str) -> bool {
    if item.is_empty() {
        return false;
    }
    let id = item.rsplit(':').next().unwrap_or(item);
    let t = tag.rsplit(':').next().unwrap_or(tag);
    let any = |names: &[&str]| names.iter().any(|n| id == *n);
    let ends = |suffix: &str| id.ends_with(suffix);
    match t {
        // Worn armor pieces (Bedrock's `minecraft:is_armor`); A&S then holds them with the
        // player's own armor model (`v.apeeop`).
        "is_armor" => ends("_helmet") || ends("_chestplate") || ends("_leggings") || ends("_boots"),
        "is_shield" => id == "shield",
        "is_mace" => id == "mace",
        "is_crossbow" => id == "crossbow",
        "is_bow" => id == "bow",
        "is_spear" => ends("_spear") || id == "spear",
        "is_trident" => id == "trident",
        "is_sword" => ends("_sword"),
        "is_axe" => ends("_axe") && !ends("_pickaxe"),
        "is_pickaxe" => ends("_pickaxe"),
        "is_shovel" => ends("_shovel"),
        "is_hoe" => ends("_hoe"),
        "is_tool" => ends("_sword") || ends("_axe") || ends("_shovel") || ends("_hoe") || ends("_pickaxe") || ends("_spear"),
        "is_shears" => id == "shears",
        "is_flint_and_steel" => id == "flint_and_steel",
        "is_on_a_stick" => ends("_on_a_stick"),
        "is_fishing_rod" => id == "fishing_rod",
        "is_rod" => any(&["fishing_rod", "carrot_on_a_stick", "warped_fungus_on_a_stick", "stick", "blaze_rod", "breeze_rod", "end_rod"]),
        "is_throwable" => any(&["snowball", "egg", "blue_egg", "brown_egg", "ender_pearl", "ender_eye", "splash_potion", "lingering_potion", "experience_bottle", "wind_charge"]),
        "is_potion" => ends("potion"),
        "is_drink" => ends("potion") || any(&["milk_bucket", "honey_bottle", "ominous_bottle"]),
        "is_milk" => id == "milk_bucket",
        "is_soup" => ends("_stew") || ends("_soup"),
        "is_readable" => any(&["book", "writable_book", "written_book", "enchanted_book", "knowledge_book"]),
        "is_torch" => ends("torch"),
        "is_seeds" => ends("_seeds") || any(&["pitcher_pod", "torchflower_seeds"]),
        "is_petals" => ends("petals") || id == "wildflowers",
        "is_brush" => id == "brush",
        "is_horn" => id == "goat_horn",
        "is_spyglass" => id == "spyglass",
        "is_food" => any(&["apple", "golden_apple", "enchanted_golden_apple", "bread", "cookie", "carrot", "potato", "baked_potato", "beetroot", "melon_slice", "sweet_berries", "glow_berries", "chorus_fruit", "dried_kelp", "pumpkin_pie", "cake", "honey_bottle", "golden_carrot"]) || id.starts_with("cooked_") || ends("_stew") || ends("_soup") || any(&["beef", "porkchop", "chicken", "mutton", "rabbit", "cod", "salmon", "tropical_fish", "pufferfish", "rotten_flesh", "spider_eye", "poisonous_potato"]),
        "music_disc" => id.starts_with("music_disc"),
        "sign" => ends("_sign") && !ends("_hanging_sign"),
        "hanging_sign" => ends("_hanging_sign"),
        "harness" => ends("_harness"),
        "nautilus_armor" => ends("nautilus_armor"),
        "trim_materials" => any(&["iron_ingot", "copper_ingot", "gold_ingot", "lapis_lazuli", "emerald", "diamond", "netherite_ingot", "redstone", "quartz", "amethyst_shard", "resin_brick"]),
        _ => match t.strip_suffix("_tier") {
            Some(tier) => id.starts_with(&format!("{tier}_")),
            None => false,
        },
    }
}

/// Which pixels of a sprite are solid (alpha at least half), row by row.
struct Mask {
    w: usize,
    h: usize,
    bits: Vec<bool>,
}

impl Mask {
    fn solid(&self, x: i64, y: i64) -> bool {
        x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h && self.bits[y as usize * self.w + x as usize]
    }
}

struct GameState {
    /// The main hand's item id (`minecraft:diamond_sword`), empty for none.
    held: String,
    /// The off hand's item id, empty for none.
    off: String,
    /// The slot of the attachable being evaluated (`c.item_slot`): `main_hand` or `off_hand`.
    slot: &'static str,
    /// The local player's movement and state, read from the game each frame.
    mv: Moves,
    /// An attachable (held item) is running: `q.is_attached` is true only then. The player's
    /// own scripts gate their per-frame state (hurt, fall height, position) on `!q.is_attached`.
    attached: bool,
    /// Bedrock's `c.player_mainhand_arm_height` / `_offhand_`: 1 with the arm raised, falling
    /// towards 0 while an item is swapped in (Java's equip progress, inverted).
    arm_height: [f64; 2],
    /// The player geometry's default bone pivots (model px), for `q.bone_origin`.
    /// Built once per pack (`player_pivots`) and shared.
    pivots: Arc<std::collections::HashMap<String, [f64; 3]>>,
    /// First person (the view-space arms) or third person (the whole body in the world).
    first_person: bool,
    /// Third person's head pitch (down positive) and turn from the body, in degrees.
    head: [f64; 2],
    /// The player entity's variables while its held items run, for their
    /// `c.owning_entity -> v.x` reads (empty while the player itself runs).
    owner: crate::molang::Vars,
    /// Whether the main/off hand item is a loaded crossbow.
    charged: [bool; 2],
    /// The player's name, for `q.is_name_any` / `q.get_name`.
    name: String,
    /// The vehicle's entity id (`minecraft:boat`), empty when not riding.
    vehicle: String,
    /// Third person's body yaw and hurt flash ticks (first person: the player's yaw, 0).
    body_yaw: f64,
    hurt_time: f64,
    /// `q.time_stamp` (game ticks) and `q.frame_alpha` (the partial tick, 0..1). A&S times its
    /// death fall, hurt flash, elytra ramp and shakes with them. Default: 20 Hz from `t`.
    ticks: f64,
    partial: f64,
    /// Java's `walkAnimationPos` (`q.modified_distance_moved`) when the renderer gives it.
    walk_pos: Option<f64>,
    /// Per hand: a held potion's (or splash/lingering potion's) Bedrock potion aux, which A&S
    /// picks the liquid texture by (`v.ggcegi`). None for other items.
    potion: [Option<f64>; 2],
}

/// The player geometry's bone pivots, which feed `q.bone_origin` (the item bone's z alignment
/// in A&S's first-person hold animation). Built on the first call for a pack, then shared.
fn player_pivots(pack: &Pack) -> Arc<std::collections::HashMap<String, [f64; 3]>> {
    static CACHE: Mutex<Option<(usize, Arc<std::collections::HashMap<String, [f64; 3]>>)>> = Mutex::new(None);
    let key = pack as *const Pack as usize;
    let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((k, p)) = cache.as_ref() {
        if *k == key {
            return p.clone();
        }
    }
    let mut pivots = std::collections::HashMap::new();
    for g in ["geometry.humanoid.custom", "geometry.humanoid"] {
        if let Some(geo) = pack.geometries.get(g) {
            for b in &geo.bones {
                pivots.entry(b.key.clone()).or_insert(b.pivot.map(|n| n as f64));
            }
        }
    }
    let pivots = Arc::new(pivots);
    *cache = Some((key, pivots.clone()));
    pivots
}

impl GameState {
    /// `q.distance_from_camera`: 0 in first person, else feet to camera.
    fn camera_distance(&self) -> f64 {
        if self.first_person {
            return 0.0;
        }
        match self.mv.camera {
            Some(c) => {
                let p = self.mv.position;
                ((c[0] - p[0]).powi(2) + (c[1] - p[1]).powi(2) + (c[2] - p[2]).powi(2)).sqrt()
            }
            None => 4.0,
        }
    }

    fn new(t: f64, ids: &[String; 2], mv: Moves, arm_height: [f64; 2], first_person: bool, head: [f64; 2], pack: &Pack) -> GameState {
        let pivots = player_pivots(pack);
        GameState {
            held: ids[0].clone(),
            off: ids[1].clone(),
            slot: "main_hand",
            mv,
            attached: false,
            arm_height,
            pivots,
            first_person,
            head,
            owner: Default::default(),
            charged: [false; 2],
            name: String::new(),
            vehicle: String::new(),
            body_yaw: mv.rotation[0],
            hurt_time: 0.0,
            ticks: (t * 20.0).floor(),
            partial: (t * 20.0).fract(),
            walk_pos: None,
            potion: [None; 2],
        }
    }
}

/// The local player's state as Bedrock's queries see it.
#[derive(Clone, Copy, Default)]
struct Moves {
    /// A fishing bobber is out (Bedrock's cast rod answers `get_animation_frame` 1).
    rod_cast: bool,
    /// Bedrock's `q.hurt_direction`: A&S replays its hurt animation each time the sign flips,
    /// so it flips on every hit (a drop in health; the client can't read hurt ticks).
    hurt_dir: f64,
    /// Hurt ticks left (10 on a hit, as Java), for the local player.
    hurt_ticks: f64,
    on_ground: bool,
    in_water: bool,
    /// Touching water at all (feet in a puddle counts): Java's fluid height above 0.
    wet: bool,
    in_lava: bool,
    /// On a ladder, vine or scaffolding (Java's `onClimbable`): Bedrock's wall climbing.
    climbing: bool,
    /// The vehicle's body yaw, degrees (Bedrock `q.ride_body_y_rotation`); 0 when not riding.
    ride_yaw: f64,
    /// How fast the player turns, degrees a second (`q.yaw_speed`).
    yaw_speed: f64,
    /// This frame's camera position in the world, blocks (Java's camera, at the eye).
    camera: Option<[f64; 3]>,
    /// The skin has a cape showing (`q.has_cape`).
    has_cape: bool,
    /// Fully frozen in powder snow: Java shakes the model then (`q.is_shaking`).
    shaking: bool,
    /// Java's `minecraft:scale` attribute (`q.model_scale`); 0 when unread, which answers 1.
    scale: f64,
    /// Ticks since dying, 0 alive (`q.death_ticks`).
    death_ticks: f64,
    /// Java's damage cooldown: 20 after a hit, counting down (`q.invulnerable_ticks`).
    invulnerable: f64,
    /// The main hand item's cooldown: seconds left and its whole length (0 with none).
    cooldown: [f64; 2],
    /// Per armour slot (0 head .. 3 feet): the dye colour as 0..1 rgb, none for an undyed piece.
    armor_color: [Option<[f64; 3]>; 4],
    /// Per armour slot: the durability used.
    armor_damage: [f64; 4],
    /// Per armour slot: the piece shows the enchantment glint.
    armor_glint: [bool; 4],
    /// Per armour slot: its trim, as indices into `TRIM_PATTERNS` and `TRIM_PALETTES`.
    armor_trim: [Option<(u8, u8)>; 4],
    swimming: bool,
    gliding: bool,
    riding: bool,
    sneaking: bool,
    sprinting: bool,
    sleeping: bool,
    /// Asleep in a bed: the yaw from its foot to its head, in degrees.
    bed_yaw: Option<f32>,
    blocking: bool,
    /// A Riptide launch (Java's `SPIN_ATTACK` pose).
    spinning: bool,
    spectator: bool,
    health: f64,
    max_health: f64,
    /// Java's limb-swing amount (0 standing, ~0.86 walking, 1 sprinting), which is what
    /// Bedrock's `q.modified_move_speed` measures.
    move_speed: f64,
    /// Horizontal and vertical speed in blocks per second, from the position change.
    ground_speed: f64,
    vertical_speed: f64,
    /// Horizontal distance walked, in blocks.
    walk_distance: f64,
    /// Seconds the main/off hand item has been in use, 0 when not using.
    use_main: f64,
    use_off: f64,
    /// Feet position in blocks.
    position: [f64; 3],
    /// Yaw and pitch in degrees (Java's: yaw 0 south, pitch down positive).
    rotation: [f64; 2],
    on_fire: bool,
    jumping: bool,
    invisible: bool,
    /// Rain falls on it (Java `isInRain`).
    in_rain: bool,
    /// Eyes under water.
    under_water: bool,
    /// 0 full moon .. 7.
    moon_phase: f64,
    /// Java's crawl: the swimming pose out of water.
    crawling: bool,
    /// Armour pieces worn (`q.equipment_count`).
    armor: u8,
    /// Per Bedrock armour slot (0 head .. 3 feet): a number standing for the worn item, 0 for
    /// none (`q.has_armor_slot`, and `q.armor_texture_slot`, which A&S only compares to see a
    /// piece change).
    armor_ids: [f64; 4],
    /// The horizontal direction moved in, a unit vector in world x and z (0 when still).
    move_dir: [f64; 2],
    /// Bedrock's `q.time_of_day`: 0 midnight, 0.25 sunrise, 0.5 noon, 0.75 sunset.
    time_of_day: f64,
}

/// A used item's maximum use time in Bedrock ticks (an hour, as for the bow and crossbow).
const USE_MAX: f64 = 72000.0;

/// `q.*_item_use_duration` after `secs` of use: the ticks left of [`USE_MAX`], at least 1 while
/// in use (A&S tests it against 0).
fn use_left(secs: f64) -> f64 {
    if secs > 0.0 {
        (USE_MAX - secs * 20.0).max(1.0)
    } else {
        0.0
    }
}

impl molang::Host for GameState {
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        // A slot by name (`slot.weapon.mainhand`, `main_hand`, `slot.weapon.offhand`,
        // `off_hand`) or index (0 main, 1 off); no slot means the main hand.
        let slot_item = |slot: Option<&Value>| -> &str {
            match slot {
                None => &self.held,
                Some(Value::Str(s)) if s.contains("mainhand") || s.contains("main_hand") => &self.held,
                Some(Value::Str(s)) if s.contains("offhand") || s.contains("off_hand") => &self.off,
                Some(Value::Num(n)) if *n == 0.0 => &self.held,
                Some(Value::Num(n)) if *n == 1.0 => &self.off,
                _ => "",
            }
        };
        Some(match name {
            "is_first_person" => Value::bool(self.first_person),
            "is_attached" => Value::bool(self.attached),
            "time_stamp" => Value::Num(self.ticks),
            "frame_alpha" => Value::Num(self.partial),
            "is_local_player" => Value::Num(1.0),
            "is_alive" => Value::bool(self.mv.health > 0.0),
            "health" => Value::Num(self.mv.health),
            "max_health" => Value::Num(self.mv.max_health),
            "is_on_ground" => Value::bool(self.mv.on_ground),
            "is_in_water" => Value::bool(self.mv.in_water),
            "is_in_water_or_rain" => Value::bool(self.mv.in_water || self.mv.in_rain),
            "is_swimming" => Value::bool(self.mv.swimming),
            "is_in_contact_with_water" => Value::bool(self.mv.wet),
            "is_in_lava" => Value::bool(self.mv.in_lava),
            "is_wall_climbing" => Value::bool(self.mv.climbing),
            "ride_body_y_rotation" => Value::Num(if self.mv.riding { self.mv.ride_yaw } else { 0.0 }),
            "yaw_speed" => Value::Num(self.mv.yaw_speed),
            "is_moving" => Value::bool(self.mv.ground_speed > 0.05 || self.mv.vertical_speed.abs() > 0.05),
            "is_gliding" => Value::bool(self.mv.gliding),
            "is_riding" => Value::bool(self.mv.riding),
            "is_sneaking" => Value::bool(self.mv.sneaking),
            "is_sprinting" => Value::bool(self.mv.sprinting),
            "is_sleeping" => Value::bool(self.mv.sleeping),
            "blocking" => Value::bool(self.mv.blocking),
            "is_spectator" => Value::bool(self.mv.spectator),
            "is_in_ui" | "is_emoting" | "is_sitting" | "is_baby" => Value::Num(0.0),
            "modified_move_speed" => Value::Num(self.mv.move_speed),
            "ground_speed" => Value::Num(self.mv.ground_speed),
            "vertical_speed" => Value::Num(self.mv.vertical_speed),
            "walk_distance" => Value::Num(self.mv.walk_distance),
            "modified_distance_moved" => Value::Num(self.walk_pos.unwrap_or(self.mv.walk_distance)),
            // Bedrock counts the use time down, in ticks, from the item's maximum: vanilla's
            // crossbow takes `max - use` as the time drawn, and A&S switches to its loaded
            // pose once `max - use >= 25`.
            "main_hand_item_use_duration" => Value::Num(use_left(self.mv.use_main)),
            "main_hand_item_max_duration" => Value::Num(if self.mv.use_main > 0.0 { USE_MAX } else { 0.0 }),
            // The held item's texture frame: the crossbow's standby 0, pulling 1-3 (over its
            // 25-tick draw), loaded 4.
            "get_animation_frame" => Value::Num(if self.held == "minecraft:fishing_rod" {
                if self.mv.rod_cast { 1.0 } else { 0.0 }
            } else if self.held != "minecraft:crossbow" {
                0.0
            } else if self.charged[0] {
                4.0
            } else if self.mv.use_main > 0.0 {
                1.0 + (self.mv.use_main * 20.0 / (25.0 / 3.0)).floor().min(2.0)
            } else {
                0.0
            }),
            "is_using_item" => Value::bool(self.mv.use_main > 0.0 || self.mv.use_off > 0.0),
            "equipped_item_any_tag" => {
                let item = slot_item(args.first());
                Value::bool(args.iter().skip(1).any(|a| matches!(a, Value::Str(t) if item_has_tag(item, t))))
            }
            "equipped_item_all_tags" => {
                let item = slot_item(args.first());
                Value::bool(!item.is_empty() && args.iter().skip(1).all(|a| matches!(a, Value::Str(t) if item_has_tag(item, t))))
            }
            // First person is drawn in view space: the body must not look around, so the
            // camera angles answer as 0 (the arm's own animations carry all the pose). In third
            // person they are the head's pitch and its turn from the body.
            "target_x_rotation" | "head_x_rotation" => Value::Num(if self.first_person { 0.0 } else { self.head[0] }),
            // The head's turn from the body, Java's as is (tp1 shots: negated, the face turned
            // the other way from the look). ANS_HEAD_YAW=<factor> overrides, for testing.
            "target_y_rotation" => Value::Num(if self.first_person { 0.0 } else { head_yaw_factor() * self.head[1] }),
            // Bedrock's `head_y_rotation(n)` is the head's world yaw (A&S subtracts the body's
            // and the mount's yaw from it, and takes its sine for a direction), not its turn.
            "head_y_rotation" => Value::Num(if self.first_person { 0.0 } else { self.body_yaw + head_yaw_factor() * self.head[1] }),
            // A bone's default pivot, in model pixels. Bedrock's bone_origin returns the
            // bone's current posed origin; A&S only reads it in the same frame for
            // differences that come out 0 either way, so the default pivot is enough here.
            "bone_origin" => {
                let bone = args.first().and_then(|a| a.as_str()).unwrap_or("").to_ascii_lowercase();
                Value::Vec3(self.pivots.get(&bone).copied().unwrap_or([0.0; 3]))
            }
            "get_default_bone_pivot" => {
                let bone = args.first().and_then(|a| a.as_str()).unwrap_or("").to_ascii_lowercase();
                let axis = args.get(1).map(|a| a.num()).unwrap_or(0.0);
                let p = self.pivots.get(&bone).copied().unwrap_or([0.0; 3]);
                Value::Num(p[axis.clamp(0.0, 2.0) as usize])
            }
            "is_item_name_any" => {
                let held = slot_item(args.first());
                Value::bool(args.iter().skip(1).any(|a| matches!(a, Value::Str(s) if &**s == held)))
            }
            "get_equipped_item_name" => {
                let held = slot_item(args.first());
                Value::Str(held.rsplit(':').next().unwrap_or("").into())
            }
            "is_item_equipped" => Value::bool(!slot_item(args.first()).is_empty()),
            // A&S's items take their player branch (reading the player's animation state
            // through `c.owning_entity`) only when the owner is a player or an armor stand.
            "is_owner_identifier_any" => Value::bool(args.iter().any(|a| matches!(a, Value::Str(s) if &**s == "minecraft:player"))),
            // Java has no vibrant visuals: Bedrock's `fancy` is its look.
            "graphics_mode_is_any" => Value::bool(args.iter().any(|a| matches!(a, Value::Str(s) if &**s == "fancy"))),
            "is_name_any" => Value::bool(args.iter().any(|a| matches!(a, Value::Str(s) if **s == *self.name))),
            "get_name" => Value::Str(self.name.as_str().into()),
            "position" => {
                let axis = args.first().map(|a| a.num()).unwrap_or(0.0).clamp(0.0, 2.0) as usize;
                Value::Num(self.mv.position[axis])
            }
            "body_y_rotation" => Value::Num(self.body_yaw),
            // Bedrock's last tick's move, in blocks: the speed over 20 ticks a second.
            "position_delta" | "movement_direction" => {
                let axis = args.first().map(|a| a.num()).unwrap_or(0.0).clamp(0.0, 2.0) as usize;
                let delta = name == "position_delta";
                let (h, v) = if delta { (self.mv.ground_speed / 20.0, self.mv.vertical_speed / 20.0) } else { (1.0, 0.0) };
                Value::Num(match axis {
                    0 => self.mv.move_dir[0] * h,
                    1 => v,
                    _ => self.mv.move_dir[1] * h,
                })
            }
            "has_armor_slot" | "armor_texture_slot" => {
                let i = args.first().map(|a| a.num()).unwrap_or(0.0).clamp(0.0, 3.0) as usize;
                // armor_ids: -2 empty, else the slot's texture type (-1 for a worn non-armor item).
                let id = self.mv.armor_ids[i];
                Value::Num(if name == "has_armor_slot" { (id != -2.0) as u8 as f64 } else { id.max(-1.0) })
            }
            // Bedrock's camera angles: [pitch, yaw].
            "camera_rotation" => {
                let axis = args.first().map(|a| a.num()).unwrap_or(0.0);
                Value::Num(if axis >= 1.0 { self.mv.rotation[0] } else { self.mv.rotation[1] })
            }
            // First person is the camera (A&S's first-person scripts were checked against 0).
            // In third person: the distance from the feet to Java's camera (4 blocks back
            // when it can't be read).
            "distance_from_camera" => Value::Num(self.camera_distance()),
            // 0 at or nearer than the nearer distance, 1 at or past the farther one.
            "camera_distance_range_lerp" => {
                let a = args.first().map(|a| a.num()).unwrap_or(0.0);
                let b = args.get(1).map(|a| a.num()).unwrap_or(0.0);
                let (lo, hi) = (a.min(b), a.max(b));
                let d = self.camera_distance();
                Value::Num(if hi > lo { ((d - lo) / (hi - lo)).clamp(0.0, 1.0) } else if d >= hi { 1.0 } else { 0.0 })
            }
            // The pitch (0, down positive) or yaw (1, Java's: 0 faces +z) that aims from the
            // feet at the camera. In first person the camera is straight above: looking up,
            // turned with the body.
            "rotation_to_camera" => {
                let axis = args.first().map(|a| a.num()).unwrap_or(0.0);
                let (pitch, yaw) = match self.mv.camera.filter(|_| !self.first_person) {
                    Some(c) => {
                        let p = self.mv.position;
                        let d = [c[0] - p[0], c[1] - p[1], c[2] - p[2]];
                        let flat = (d[0] * d[0] + d[2] * d[2]).sqrt();
                        (-d[1].atan2(flat).to_degrees(), (-d[0]).atan2(d[2]).to_degrees())
                    }
                    None => (-90.0, self.body_yaw),
                };
                Value::Num(if axis >= 1.0 { yaw } else { pitch })
            }
            // Bedrock's `armor_offset.*` locators move armor on models whose head or neck sit
            // elsewhere; the player has none, which Bedrock answers as 0.
            "get_root_locator_offset" => Value::Num(0.0),
            "time_of_day" => Value::Num(self.mv.time_of_day),
            "is_on_fire" => Value::bool(self.mv.on_fire),
            "is_crawling" => Value::bool(self.mv.crawling),
            "is_pack_setting_selected" => {
                let name = args.first().and_then(|a| a.as_str()).unwrap_or("");
                let opt = args.get(1).and_then(|a| a.as_str()).unwrap_or("");
                Value::bool(setting(name).iter().any(|o| o == opt))
            }
            "is_pack_setting_enabled" => Value::bool(!setting(args.first().and_then(|a| a.as_str()).unwrap_or("")).is_empty()),
            "is_jumping" => Value::bool(self.mv.jumping),
            "is_invisible" => Value::bool(self.mv.invisible),

            // Spears (1.21.11): long past any hit until the mod tracks kinetic hits.
            "ticks_since_last_kinetic_weapon_hit" => Value::Num(1000.0),
            "head_is_in_water" => Value::bool(self.mv.under_water),
            "moon_phase" => Value::Num(self.mv.moon_phase),
            // Java's swing is 6 ticks at any speed (A&S divides one by the other).
            "base_swing_duration" | "modified_swing_duration" => Value::Num(6.0),
            // Bedrock's block tag checks: an offset from the entity's feet (`relative_`) or a
            // world position, read from the block snapshot round the local player.
            "relative_block_has_any_tag" | "relative_block_has_all_tags" | "block_has_any_tag" | "block_has_all_tags" => {
                let off = |i: usize| args.get(i).map(|a| a.num()).unwrap_or(0.0);
                let rel = name.starts_with("relative_");
                let base = if rel { self.mv.position } else { [0.0; 3] };
                let pos = [(base[0] + off(0)).floor() as i32, (base[1] + off(1)).floor() as i32, (base[2] + off(2)).floor() as i32];
                Value::bool(tags_match(blocks_at(pos).unwrap_or(0), &args[args.len().min(3)..], name.ends_with("all_tags")))
            }
            "fuse_time" | "is_croaking" | "is_leashed" => Value::Num(0.0),
            "equipment_count" => Value::Num(self.mv.armor as f64),
            "is_persona_or_premium_skin" => Value::Num(0.0),
            "hurt_time" => Value::Num(self.hurt_time.max(self.mv.hurt_ticks)),
            "hurt_direction" => Value::Num(self.mv.hurt_dir),
            "item_is_charged" => {
                Value::bool(self.charged[if self.slot == "off_hand" { 1 } else { 0 }])
            }
            "in_range" => {
                let v = args.first().map(|a| a.num()).unwrap_or(0.0);
                let lo = args.get(1).map(|a| a.num()).unwrap_or(0.0);
                let hi = args.get(2).map(|a| a.num()).unwrap_or(0.0);
                Value::bool(v >= lo && v <= hi)
            }
            // Java splits boats by wood (`minecraft:oak_boat`, `bamboo_chest_raft`); Bedrock has
            // `minecraft:boat` and `minecraft:chest_boat`.
            "is_riding_any_entity_of_type" => {
                let v = self.vehicle.as_str();
                let bedrock = if v.ends_with("_chest_boat") || v.ends_with("_chest_raft") {
                    "minecraft:chest_boat"
                } else if v.ends_with("_boat") || v.ends_with("_raft") {
                    "minecraft:boat"
                } else {
                    v
                };
                Value::bool(!v.is_empty() && args.iter().any(|a| matches!(a, Value::Str(s) if **s == *v || **s == *bedrock)))
            }
            // Bedrock biome ids and tags, as `biome_at` maps Java's; A&S's own tags never match.
            "entity_biome_has_any_identifier" | "entity_biome_has_any_tags" | "entity_biome_has_all_tags" => {
                Value::bool(BIOME.lock().unwrap().as_ref().is_some_and(|b| b.query(name, args)))
            }
            // The held item's cooldown in seconds: what is left, and its whole length.
            "cooldown_time_remaining" => Value::Num(self.mv.cooldown[0]),
            "cooldown_time" => Value::Num(self.mv.cooldown[1]),
            "invulnerable_ticks" => Value::Num(self.mv.invulnerable),
            "has_cape" => Value::bool(self.mv.has_cape),
            "death_ticks" => Value::Num(self.mv.death_ticks),
            "is_shaking" => Value::bool(self.mv.shaking),
            "model_scale" => Value::Num(if self.mv.scale > 0.0 { self.mv.scale } else { 1.0 }),
            "has_head_gear" => Value::bool(self.mv.armor_ids[0] != -2.0),
            // Bedrock slots 0 head .. 3 feet (4, the body slot, is for horses and wolves);
            // channel 0..3 is r, g, b, a. An undyed or non-leather piece answers 0.
            "armor_color_slot" => {
                let slot = args.first().map(|a| a.num()).unwrap_or(0.0) as usize;
                let ch = args.get(1).map(|a| a.num()).unwrap_or(0.0) as usize;
                Value::Num(match self.mv.armor_color.get(slot).copied().flatten() {
                    Some(c) => if ch < 3 { c[ch] } else { 1.0 },
                    None => 0.0,
                })
            }
            "armor_damage_slot" => {
                let slot = args.first().map(|a| a.num()).unwrap_or(0.0) as usize;
                Value::Num(self.mv.armor_damage.get(slot).copied().unwrap_or(0.0))
            }
            // Always drawn when asked: the renderer only runs the player on screen.
            "is_on_screen" => Value::Num(1.0),
            // What Bedrock answers for the player: no variants, no tilt, no riders, no
            // properties or skin ids, no target.
            "variant" | "mark_variant" | "body_x_rotation" | "structural_integrity" | "has_player_rider"
            | "has_property" | "property" | "skin_id" | "has_target" | "has_rider" => Value::Num(0.0),
            "item_slot_to_bone_name" => {
                let off = matches!(args.first(), Some(Value::Str(s)) if s.contains("off"));
                Value::Str(if off { "leftitem" } else { "rightitem" }.into())
            }
            _ => return None,
        })
    }
    fn context(&mut self, name: &str) -> Option<Value> {
        match name {
            "is_first_person" => Some(Value::bool(self.first_person)),
            "item_slot" => Some(Value::Str(self.slot.into())),
            // The held items' owner: the player whose variables `owner` holds.
            "owning_entity" => Some(Value::Entity(1)),
            "player_mainhand_arm_height" => Some(Value::Num(self.arm_height[0])),
            "player_offhand_arm_height" => Some(Value::Num(self.arm_height[1])),
            _ => None,
        }
    }
    fn foreign_variable(&mut self, entity: u64, path: &str) -> Option<Value> {
        if entity == 1 { self.owner.get(path).cloned() } else { None }
    }
    fn foreign_query(&mut self, entity: u64, name: &str, args: &[Value]) -> Option<Value> {
        if entity != 1 {
            return None;
        }
        // The owner is the player this state describes: ask as the player, not as the item.
        let attached = std::mem::replace(&mut self.attached, false);
        let r = self.query(name, args);
        self.attached = attached;
        r
    }
    fn random(&mut self) -> f64 {
        // xorshift64*, seeded once from the clock.
        static STATE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut x = STATE.load(Ordering::Relaxed);
        if x == 0 {
            x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0x9E37_79B9_7F4A_7C15, |d| d.as_nanos() as u64) | 1;
        }
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        STATE.store(x, Ordering::Relaxed);
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

struct Loaded {
    pack: Arc<Pack>,
    /// Texture paths the mod ships (`textures/oreville/ans/...`), lowercase.
    own_textures: std::collections::HashMap<String, [f32; 3]>,
    /// Solid pixels of the sprites drawn as `texture_meshes`, by Bedrock texture path.
    masks: std::collections::HashMap<String, Mask>,
    /// Material name to `opaque`, `cutout` or `blend`.
    materials: std::collections::HashMap<String, String>,
    /// A&S's `minecraft:player` and held items in first person (the arms) and third person
    /// (the whole body). Each keeps its own animation state.
    fp: View,
    tp: View,
    /// When the local player's latest arm swing began (seconds since start), for third
    /// person's `v.attack_time`; first person gets the game's own swing progress.
    swing_start: Option<f64>,
    /// Queries A&S asked that the mod doesn't answer (read as 0), with how often.
    unknown: std::collections::BTreeMap<String, u64>,
    /// Movement tracking between frames.
    last_pos: Option<[f64; 3]>,
    /// When the position last changed, and the speed of that step [horizontal, vertical].
    last_step: f64,
    step_speed: [f64; 2],
    /// The last step's horizontal direction (unit x, z).
    step_dir: [f64; 2],
    walk: f64,
    move_speed: f64,
    ground_speed: f64,
    vertical_speed: f64,
    /// The off hand's equip progress from its own `render_hand` call (0 raised, 1 lowered).
    off_equip: f32,
    /// When each hand's item use began (seconds since start), if in use.
    use_start: [Option<f64>; 2],
    start: Instant,
    frames: u64,
}

/// One view's runners: A&S's player entity and each hand's attachable.
struct View {
    player: Option<Runner>,
    /// Each hand's attachable and its runner: [main, off].
    items: [Option<(String, Runner)>; 2],
    /// The worn elytra's attachable (`minecraft:elytra`), while one is worn in third person.
    elytra: Option<Runner>,
    /// Off-hand armour: a second run of the player holding that piece in its main hand, whose
    /// held-armour draw (A&S gives the off hand none) is drawn reflected into the left hand.
    mirror: Option<Runner>,
    /// Worn armour (head, chest, legs, feet): A&S's worn model for each piece (its
    /// `minecraft:<piece>.player` attachable) and its runner.
    armor: [Option<(String, Runner)>; 4],
    /// The view's previous frame, for its animation time step.
    last: Instant,
}

impl View {
    fn new() -> View {
        View { player: None, items: [None, None], elytra: None, mirror: None, armor: [None, None, None, None], last: Instant::now() }
    }
}

/// Java's arm swing lasts 6 ticks.
pub(crate) const SWING_SECS: f64 = 0.3;

/// The local player's swing: faster with Haste or Conduit Power, slower with Mining Fatigue.
fn swing_secs(host: &dyn ClientHost) -> f64 {
    let Some(me) = host.local_player() else { return SWING_SECS };
    let (mut fast, mut slow) = (None, None);
    for f in mod_api::LivingRef::new(me.entity()).effects(host).unwrap_or_default() {
        match f.id.id(host).to_string().trim_start_matches("minecraft:") {
            "haste" | "conduit_power" => fast = fast.max(Some(f.amplifier)),
            "mining_fatigue" => slow = Some(f.amplifier),
            _ => {}
        }
    }
    let ticks = match (fast, slow) {
        (Some(a), _) => 6 - (1 + a),
        (None, Some(a)) => 6 + (1 + a) * 2,
        _ => 6,
    };
    ticks.max(1) as f64 / 20.0
}

static LOAD_STARTED: AtomicBool = AtomicBool::new(false);
static LOADED: Mutex<Option<Loaded>> = Mutex::new(None);
static HAND_CALLS: AtomicU64 = AtomicU64::new(0);
static TP_CALLS: AtomicU64 = AtomicU64::new(0);

/// Reads the bundles on the game thread (the host is only reachable there), then parses them on
/// a thread of their own so the game doesn't stall.
fn start_loading(host: &dyn ClientHost) {
    rotate_debug_log();
    let started = Instant::now();
    let mut texts = Vec::new();
    for i in 0..64 {
        let Ok(id) = Identifier::from_parts(NS, &format!("ans/bundle_{i:02}.json")) else { break };
        match host.resource(PackType::ClientResources, &id) {
            Some(bytes) => texts.push(String::from_utf8_lossy(&bytes).into_owned()),
            None => break,
        }
    }
    let textures = Identifier::from_parts(NS, "ans/textures.json")
        .ok()
        .and_then(|id| host.resource(PackType::ClientResources, &id))
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let masks_json = Identifier::from_parts(NS, "ans/masks.json")
        .ok()
        .and_then(|id| host.resource(PackType::ClientResources, &id))
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    if let Some(b) = Identifier::from_parts(NS, "ans/sounds.json").ok().and_then(|id| host.resource(PackType::ClientResources, &id)) {
        let text = String::from_utf8_lossy(&b).into_owned();
        let map: std::collections::HashMap<String, String> = json::from_str(&text)
            .ok()
            .and_then(|j| j.as_object().map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()))
            .unwrap_or_default();
        let _ = SOUND_CATS.set(map);
    }
    if let Some(b) = Identifier::from_parts(NS, "ans/settings.json").ok().and_then(|id| host.resource(PackType::ClientResources, &id)) {
        let text = String::from_utf8_lossy(&b).into_owned();
        let map: std::collections::HashMap<String, Vec<String>> = json::from_str(&text)
            .ok()
            .and_then(|j| {
                j.as_object().map(|m| {
                    m.iter()
                        .map(|(k, v)| (k.clone(), v.as_array().map(|a| a.iter().filter_map(|o| o.as_str().map(String::from)).collect()).unwrap_or_default()))
                        .collect()
                })
            })
            .unwrap_or_default();
        debug(&format!("{} pack settings", map.len()));
        let _ = SETTINGS.set(map);
    }
    let materials_json = Identifier::from_parts(NS, "ans/materials.json")
        .ok()
        .and_then(|id| host.resource(PackType::ClientResources, &id))
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let stencil_json = Identifier::from_parts(NS, "ans/stencil.json")
        .ok()
        .and_then(|id| host.resource(PackType::ClientResources, &id))
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    debug(&format!("read {} bundles ({} bytes) in {:?}", texts.len(), texts.iter().map(String::len).sum::<usize>(), started.elapsed()));
    std::thread::spawn(move || {
        let t = Instant::now();
        let mut pack = Pack::default();
        for text in &texts {
            pack.add_bundle_json(text);
        }
        debug(&format!(
            "parsed in {:?}: {} animations, {} controllers, {} entities, {} attachables, {} geometries, {} file errors, {} molang errors",
            t.elapsed(),
            pack.animations.len(),
            pack.controllers.len(),
            pack.entities.len(),
            pack.attachables.len(),
            pack.geometries.len(),
            pack.file_errors.len(),
            pack.compiler.errors().len()
        ));
        let pack = Arc::new(pack);
        let own_textures = json::from_str(&textures)
            .ok()
            .and_then(|j| {
                j.as_object().map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| {
                            let a = v.as_array()?;
                            Some((k.clone(), [a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32, a.get(2).and_then(|f| f.as_f64()).unwrap_or(0.0) as f32]))
                        })
                        .collect()
                })
            })
            .unwrap_or_default();
        let masks: std::collections::HashMap<String, Mask> = json::from_str(&masks_json)
            .ok()
            .and_then(|j| {
                j.as_object().map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| {
                            let a = v.as_array()?;
                            let (w, h) = (a.first()?.as_f64()? as usize, a.get(1)?.as_f64()? as usize);
                            let bits: Vec<bool> = a.get(2)?.as_str()?.bytes().map(|b| b == b'1').collect();
                            (bits.len() == w * h).then(|| (k.clone(), Mask { w, h, bits }))
                        })
                        .collect()
                })
            })
            .unwrap_or_default();
        debug(&format!("{} sprite masks", masks.len()));
        let mut materials: std::collections::HashMap<String, String> = json::from_str(&materials_json)
            .ok()
            .and_then(|j| j.as_object().map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()))
            .unwrap_or_default();
        // Stencil use by material, as `#name` -> "w" (writes) or "n" (draws where not written).
        if let Some(m) = json::from_str(&stencil_json).ok().and_then(|j| j.as_object().cloned()) {
            for (k, v) in m.iter() {
                if let Some(v) = v.as_str() {
                    materials.insert(format!("#{k}"), v.to_string());
                }
            }
        }
        *LOADED.lock().unwrap() = Some(Loaded { pack, own_textures, masks, materials, fp: View::new(), tp: View::new(), swing_start: None, unknown: Default::default(), last_pos: None, last_step: 0.0, step_speed: [0.0, 0.0], step_dir: [0.0, 0.0], walk: 0.0, move_speed: 0.0, ground_speed: 0.0, vertical_speed: 0.0, use_start: [None, None], off_equip: 0.0, start: Instant::now(), frames: 0 });
    });
}

/// Where a Bedrock texture path draws from: the mod's copy (with its real pixel size) when it
/// ships one, otherwise vanilla's texture by its Java name (`textures/items/x` is `item/x`).
struct Tex {
    sprite: String,
    /// Real size in pixels, for the mod's own textures.
    size: Option<[f32; 2]>,
}

/// `opaque` is whether the material ignores texture alpha (then a shipped opaque copy is used).
fn tex_for(texture: &str, own: &std::collections::HashMap<String, [f32; 3]>, opaque: bool) -> Tex {
    let key = texture.to_ascii_lowercase();
    if let Some(&[w, h, flag]) = own.get(&key) {
        let variant = if opaque && flag == 2.0 { "__o" } else { "" };
        return Tex { sprite: format!("{NS}:entity/{}{variant}", key.trim_start_matches("textures/")), size: Some([w, h]) };
    }
    let rest = key.trim_start_matches("textures/");
    // Steve/Alex here; `draw_face` swaps in the player's own skin (`SKIN`) through
    // `model_part`, the only draw that takes `local_player_arm_skin`'s sprite.
    let sprite = if rest == "entity/steve" {
        "entity/player/wide/steve".to_string()
    } else if rest == "entity/alex" {
        "entity/player/slim/alex".to_string()
    } else if rest == "entity/shield" {
        "entity/shield/shield_base_nopattern".to_string()
    } else if rest == "entity/trident" {
        "entity/trident/trident".to_string()
    } else if let Some(r) = rest.strip_prefix("items/") {
        // Bedrock's tool textures keep the old names (`gold_sword`, `wood_axe`); Java renamed
        // them `golden_` / `wooden_`.
        let r = match r.split_once('_') {
            Some(("gold", tool)) => format!("golden_{tool}"),
            Some(("wood", tool)) => format!("wooden_{tool}"),
            _ => r.to_string(),
        };
        // The bow's idle texture is `bow` in Java.
        let r = if r == "bow_standby" { "bow".to_string() } else { r };
        format!("item/{r}")
    } else if let Some(r) = rest.strip_prefix("blocks/") {
        format!("block/{r}")
    } else {
        rest.to_string()
    };
    Tex { sprite, size: None }
}

/// The tint of a flat item's 1-texel edge faces (about 60%).
const EDGE_TINT: u32 = 0x9A9A9A;

/// `uv_anim`: uv * scale + offset (whole textures), wrapped back into the texture.
pub(crate) fn uv_anim(draw: &runner::Draw, geo_size: [f32; 2]) -> impl Fn([f32; 4]) -> [f32; 4] + use<> {
    let anim = draw.uv_anim.filter(|a| *a != [0.0, 0.0, 1.0, 1.0]);
    move |uv: [f32; 4]| -> [f32; 4] {
        let Some([ou, ov, su, sv]) = anim else { return uv };
        let mut u = [uv[0] * su + ou * geo_size[0], uv[1] * sv + ov * geo_size[1], uv[2] * su + ou * geo_size[0], uv[3] * sv + ov * geo_size[1]];
        for (i, size) in [(0, geo_size[0]), (1, geo_size[1])] {
            if size > 0.0 {
                let shift = (u[i].min(u[i + 2]) / size).floor() * size;
                u[i] -= shift;
                u[i + 2] -= shift;
            }
        }
        u
    }
}

/// Mod textures over this many pixels a side are shipped as tiles (see tools/bundle_pack.py).
const TILE: f32 = 256.0;

/// A face's `uv` (geometry texture units) in real texture pixels.
fn scale_uv(uv: [f32; 4], size: [f32; 2], geo_size: [f32; 2]) -> [f32; 4] {
    [uv[0] * size[0] / geo_size[0], uv[1] * size[1] / geo_size[1], uv[2] * size[0] / geo_size[0], uv[3] * size[1] / geo_size[1]]
}

/// The sprite and draw-context UV (16 texels across the sprite) for a face whose `uv` is in the
/// geometry's texture units (`geo_size`).
fn face_uv(tex: &Tex, uv: [f32; 4], geo_size: [f32; 2]) -> (std::borrow::Cow<'_, str>, [f32; 4]) {
    let Some(size) = tex.size else {
        let [w, h] = geo_size;
        return (tex.sprite.as_str().into(), [uv[0] * 16.0 / w, uv[1] * 16.0 / h, uv[2] * 16.0 / w, uv[3] * 16.0 / h]);
    };
    face_uv_px(tex, scale_uv(uv, size, geo_size), size)
}

/// A face whose `px` are real texture pixels and that lies inside one tile.
fn face_uv_px(tex: &Tex, px: [f32; 4], size: [f32; 2]) -> (std::borrow::Cow<'_, str>, [f32; 4]) {
    if size[0] <= TILE && size[1] <= TILE {
        return (tex.sprite.as_str().into(), [px[0] * 16.0 / size[0], px[1] * 16.0 / size[1], px[2] * 16.0 / size[0], px[3] * 16.0 / size[1]]);
    }
    // The tile holding the face's top-left-most texel.
    let tiles = [(size[0] / TILE).ceil(), (size[1] / TILE).ceil()];
    let tx = (px[0].min(px[2]) / TILE).floor().clamp(0.0, tiles[0] - 1.0);
    let ty = (px[1].min(px[3]) / TILE).floor().clamp(0.0, tiles[1] - 1.0);
    let tw = (size[0] - tx * TILE).min(TILE);
    let th = (size[1] - ty * TILE).min(TILE);
    let (ox, oy) = (tx * TILE, ty * TILE);
    (
        format!("{}__t{}_{}", tex.sprite, tx as u32, ty as u32).into(),
        [(px[0] - ox) * 16.0 / tw, (px[1] - oy) * 16.0 / th, (px[2] - ox) * 16.0 / tw, (px[3] - oy) * 16.0 / th],
    )
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Cuts a quad that crosses the 256-px tile grid into one quad per tile, so every piece samples
/// inside its sprite. `uv` is in real texture pixels; corners are TL, BL, BR, TR and
/// `(uv[0], uv[1])` maps to TL, `(uv[2], uv[3])` to BR. A&S atlas faces straddle tile edges
/// (the mace head runs x 254..262 on a 1024 atlas), and without this the part past the edge
/// samples outside the sprite and draws black.
fn split_at_tiles(corners: [[f32; 3]; 4], uv: [f32; 4], out: &mut Vec<([[f32; 3]; 4], [f32; 4])>) {
    split_at_tiles_depth(corners, uv, out, 0)
}

fn split_at_tiles_depth(corners: [[f32; 3]; 4], uv: [f32; 4], out: &mut Vec<([[f32; 3]; 4], [f32; 4])>, depth: u32) {
    // `uv` is `[u0, v0, u1, v1]` in real texture pixels, the same layout `face_uv_px` takes.
    let (u0, v0, u1, v1) = (uv[0], uv[1], uv[2], uv[3]);
    let (ulo, uhi) = (u0.min(u1), u0.max(u1));
    let (vlo, vhi) = (v0.min(v1), v0.max(v1));
    // Four tiles a side is all a 1024 atlas needs; the cap keeps a bad UV from recursing forever.
    if depth < 12 {
        let bx = (ulo / TILE).floor() * TILE + TILE;
        if bx > ulo && bx < uhi {
            let t = (bx - u0) / (u1 - u0);
            let tl = lerp3(corners[0], corners[3], t);
            let bl = lerp3(corners[1], corners[2], t);
            if (tl != corners[0] || bl != corners[1]) && (tl != corners[3] || bl != corners[2]) {
                split_at_tiles_depth([corners[0], corners[1], bl, tl], [u0, v0, bx, v1], out, depth + 1);
                split_at_tiles_depth([tl, bl, corners[2], corners[3]], [bx, v0, u1, v1], out, depth + 1);
                return;
            }
        }
        let by = (vlo / TILE).floor() * TILE + TILE;
        if by > vlo && by < vhi {
            let t = (by - v0) / (v1 - v0);
            let tl = lerp3(corners[0], corners[1], t);
            let tr = lerp3(corners[3], corners[2], t);
            if (tl != corners[0] || tr != corners[3]) && (tl != corners[1] || tr != corners[2]) {
                split_at_tiles_depth([corners[0], tl, tr, corners[3]], [u0, v0, u1, by], out, depth + 1);
                split_at_tiles_depth([tl, corners[1], corners[2], tr], [u0, by, u1, v1], out, depth + 1);
                return;
            }
        }
    }
    out.push((corners, uv));
}

/// Whether environment variable `name` is set, read once per name (an env lookup per frame
/// took a lock and allocated).
pub fn env_set(name: &'static str) -> bool {
    static CACHE: Mutex<Vec<(&'static str, bool)>> = Mutex::new(Vec::new());
    let mut c = CACHE.lock().unwrap();
    if let Some(&(_, v)) = c.iter().find(|(n, _)| *n == name) {
        return v;
    }
    let v = std::env::var_os(name).is_some();
    c.push((name, v));
    v
}

/// `ANS_OFF=1`: every draw hook leaves the game vanilla (for FPS comparisons).
fn mod_off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| std::env::var("ANS_OFF").is_ok_and(|v| v == "1"))
}

/// Time spent in the draw hooks (0 first-person hand, 1 mobs, 2 players), in nanoseconds,
/// and their call counts; logged every 5 s as milliseconds per second of play and per call.
static HOOK_NS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];
static HOOK_CALLS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// Adds the time since `t` to timer `i` (3: inside the game's quad calls, 4: A&S's animation
/// and render controllers for the player and held items).
fn add_time(i: usize, t: std::time::Instant) {
    HOOK_NS[i].fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    HOOK_CALLS[i].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}
struct Timed(usize, std::time::Instant);
impl Drop for Timed {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        HOOK_NS[self.0].fetch_add(self.1.elapsed().as_nanos() as u64, Relaxed);
        HOOK_CALLS[self.0].fetch_add(1, Relaxed);
        static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
        let mut last = LAST.lock().unwrap();
        let now = std::time::Instant::now();
        let since = last.get_or_insert(now);
        let secs = now.duration_since(*since).as_secs_f64();
        if secs >= 5.0 {
            let names = ["hand", "mobs", "players", "quads", "player engine"];
            let parts: Vec<String> = (0..5).map(|i| {
                let ns = HOOK_NS[i].swap(0, Relaxed) as f64;
                let calls = HOOK_CALLS[i].swap(0, Relaxed).max(1) as f64;
                format!("{} {:.2} ms/s ({:.3} ms x {:.0}/s)", names[i], ns / 1e6 / secs, ns / 1e6 / calls, calls / secs)
            }).collect();
            debug(&format!("perf: {}", parts.join(", ")));
            *since = now;
        }
    }
}


/// `q.head_y_rotation`'s factor on Java's head turn: 1, or `ANS_HEAD_YAW`.
fn head_yaw_factor() -> f64 {
    static K: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *K.get_or_init(|| std::env::var("ANS_HEAD_YAW").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0))
}

/// The local player's skin sprite (`local_player_arm_skin`), kept between frames so the name is
/// only copied when it changes. While `SKIN_ON` (the first-person hand or the third-person body
/// draws), faces textured with Steve or Alex draw with it; otherwise they stay Steve/Alex.
static SKIN: Mutex<Option<String>> = Mutex::new(None);
static SKIN_ON: AtomicBool = AtomicBool::new(false);
/// The skin in `SKIN` is slim (Alex-style arms).
static SLIM: AtomicBool = AtomicBool::new(false);

/// Wears the local player's own skin for the draw that follows (`ANS_STEVE=1` keeps Steve);
/// no skin (no player, no sprite) leaves Steve/Alex and wide arms. Undo with `end_skin`.
fn wear_own_skin(host: &dyn ClientHost) {
    let arm = host.local_player_arm_skin().filter(|_| !env_set("ANS_STEVE"));
    SLIM.store(arm.is_some_and(|(_, slim)| slim), Ordering::Relaxed);
    let Some((sprite, _)) = arm else {
        SKIN_ON.store(false, Ordering::Relaxed);
        return;
    };
    let mut cur = SKIN.lock().unwrap();
    match cur.as_mut() {
        Some(s) if s == sprite => {}
        Some(s) => {
            s.clear();
            s.push_str(sprite);
        }
        None => *cur = Some(sprite.to_string()),
    }
    SKIN_ON.store(true, Ordering::Relaxed);
}

/// Back to Steve/Alex and wide arms after `wear_own_skin`'s draw.
pub(crate) fn end_skin() {
    SKIN_ON.store(false, Ordering::Relaxed);
    SLIM.store(false, Ordering::Relaxed);
}

/// Draws one quad with `sprite` through `model_part` (the only draw that takes the player's
/// skin sprite; `quad` naming it blanks the draw). `corners` in blocks (TL, BL, BR, TR),
/// `uv` in texels of 16 across the sprite.
fn draw_skin_quad(d: &mut dyn mod_api::BlockEntityDrawContext, sprite: &str, corners: [[f32; 3]; 4], uv: [f32; 4], tint: u32) -> bool {
    use mod_api::{ModelPart, ModelPolygon, ModelVertex, PartPose};
    let p = |c: [f32; 3]| [c[0] * 16.0, c[1] * 16.0, c[2] * 16.0];
    let [u0, v0, u1, v1] = uv.map(|x| x / 16.0);
    let a = [corners[1][0] - corners[0][0], corners[1][1] - corners[0][1], corners[1][2] - corners[0][2]];
    let b = [corners[3][0] - corners[0][0], corners[3][1] - corners[0][1], corners[3][2] - corners[0][2]];
    let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
    let poly = ModelPolygon::new(
        [
            ModelVertex::new(p(corners[0]), u0, v0),
            ModelVertex::new(p(corners[1]), u0, v1),
            ModelVertex::new(p(corners[2]), u1, v1),
            ModelVertex::new(p(corners[3]), u1, v0),
        ],
        [n[0] / len, n[1] / len, n[2] / len],
    );
    let tint = tint & 0xFF_FFFF;
    // Inside a model draw the faces are gathered and sent as one part (`flush_skin`): one call
    // per face cost the most of a third-person frame.
    let mut batch = SKIN_BATCH.lock().unwrap();
    if let Some((spr, t, polys)) = batch.as_mut() {
        if spr != sprite || *t != tint {
            if !polys.is_empty() {
                d.model_part(&ModelPart::new(std::mem::take(polys), Vec::new(), PartPose::ZERO), spr, *t);
            }
            *spr = sprite.to_string();
            *t = tint;
        }
        polys.push(poly);
        return true;
    }
    drop(batch);
    d.model_part(&ModelPart::new(vec![poly], Vec::new(), PartPose::ZERO), sprite, tint)
}

/// The skin faces gathered by `draw_skin_quad` while a model draws: sprite, tint, polygons.
static SKIN_BATCH: Mutex<Option<(String, u32, Vec<mod_api::ModelPolygon>)>> = Mutex::new(None);

/// Starts gathering skin faces (`draw_skin_quad`).
fn begin_skin() {
    *SKIN_BATCH.lock().unwrap() = Some((String::new(), 0, Vec::new()));
}

/// Sends the gathered skin faces as one part and stops gathering.
fn flush_skin(d: &mut dyn mod_api::BlockEntityDrawContext) {
    let taken = SKIN_BATCH.lock().unwrap().take();
    if let Some((spr, t, polys)) = taken {
        if !polys.is_empty() {
            d.model_part(&mod_api::ModelPart::new(polys, Vec::new(), mod_api::PartPose::ZERO), &spr, t);
        }
    }
}

/// Draws the armour `mv` wears on `geometry.ans.armor` (Java's armour layers, its bones the
/// player's), posed by `pose`: Java's equipment textures, leather dyed with its overlay on top.
/// `rig`: for a mob, the posed matrix of its own bone by (lowercase) name; armour pieces hang
/// off that instead of re-solving the pose on the armour rig.
fn draw_armor(d: &mut dyn mod_api::BlockEntityDrawContext, loaded: &Loaded, mv: &Moves, pose: &pose::Pose, base: &geo::Mat4, rig: Option<&dyn Fn(&str) -> Option<geo::Mat4>>) -> (u32, u32) {
    let Some(geo) = loaded.pack.geometries.get("geometry.ans.armor") else { return (0, 0) };
    const BONES: [&[&str]; 4] = [
        &["armor_head"],
        &["armor_chest", "armor_rightarm", "armor_leftarm"],
        &["armor_legs_body", "armor_legs_right", "armor_legs_left"],
        &["armor_feet_right", "armor_feet_left"],
    ];
    let geo_size = [geo.texture_width, geo.texture_height];
    let mut mats = geo.bone_matrices(pose);
    if let Some(rig) = rig {
        for (i, b) in geo.bones.iter().enumerate() {
            if !b.key.starts_with("armor_") {
                continue;
            }
            if let Some(m) = b.parent.and_then(|p| rig(&geo.bones[p].key)) {
                mats[i] = m;
            }
        }
    }
    let (mut n, mut refused) = (0, 0);
    for slot in 0..4 {
        // armor_texture_type's numbers to Java's equipment asset names.
        let name = match mv.armor_ids[slot] as i32 {
            0 => "leather",
            1 => "chainmail",
            2 => "iron",
            3 => "diamond",
            4 => "gold",
            6 => "turtle_scute",
            7 => "netherite",
            8 => "copper",
            _ => continue,
        };
        let layer = if slot == 2 { "humanoid_leggings" } else { "humanoid" };
        let mut layers = vec![(format!("textures/entity/equipment/{layer}/{name}"), true)];
        if name == "leather" {
            layers.push((format!("textures/entity/equipment/{layer}/leather_overlay"), false));
        }
        // An enchanted piece scrolls Java's armour glint over it, as vanilla's armour layer does.
        let glint = mv.armor_glint[slot];
        if glint {
            set_glint(&mut *d, true);
        }
        for (path, dyed) in layers {
            let tex = tex_for(&path, &loaded.own_textures, false);
            let tint = match mv.armor_color[slot] {
                Some(c) if dyed => c.iter().fold(0u32, |acc, v| (acc << 8) | (v.clamp(0.0, 1.0) * 255.0).round() as u32),
                _ => 0xFFFFFF,
            };
            geo.mesh_with(&mats, |b| !BONES[slot].contains(&geo.bones[b].key.as_str()), |b, corners, uv| {
                let _ = b;
                let (drawn, miss, _) = draw_face(&mut *d, &tex, corners.map(|p| base.point(p)), uv, geo_size, tint);
                n += drawn;
                refused += miss;
            });
        }
        if glint {
            set_glint(&mut *d, false);
        }
    }
    (n, refused)
}

/// Set while a mirrored model draws (off-hand armour: the main hand's held-armour draw
/// reflected across the body): `draw_face` then reverses each face's winding and its u, so
/// the reflected faces still face out.
static MIRROR_FACES: AtomicBool = AtomicBool::new(false);

/// Set between `set_glint(d, true)` and `set_glint(d, false)`: `draw_face` tints each face with
/// a soft purple sheen that drifts across the model (`glint_tint`). Horizon's `set_glint` scrolls
/// the armour glint over the quads' atlas coordinates, which on a small atlas sprite samples a
/// near-uniform sliver and shows nothing, and the hand and entity draws have no additive blend,
/// so a glint texture laid over the item can only be hard-edged opaque pixels. Tinting the item's
/// own faces keeps its texture and gives a smooth shimmer instead.
static GLINT_ON: AtomicBool = AtomicBool::new(false);

/// Turns the enchantment glint on or off for what is drawn next: Horizon's own (kept, in case a
/// later build shows it) and the mod's sheen (`GLINT_ON`).
fn set_glint(d: &mut dyn mod_api::BlockEntityDrawContext, on: bool) {
    d.set_glint(on);
    GLINT_ON.store(on && !env_set("ANS_NO_GLINT"), Ordering::Relaxed);
}

/// The sheen's tint for a face: always a faint lavender, deepening to a clear violet as a broad
/// diagonal band passes over the face's centre. The band crosses the model about every 3 s, near
/// Java's glint pace. Multiplied into the face's own tint (leather dye included).
fn glint_tint(corners: &[[f32; 3]; 4], tint: u32) -> u32 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let t = START.get_or_init(std::time::Instant::now).elapsed().as_secs_f32();
    let c = corners.iter().fold([0.0f32; 3], |a, p| [a[0] + p[0] * 0.25, a[1] + p[1] * 0.25, a[2] + p[2] * 0.25]);
    // Wavelength about 0.8 blocks along x + y - z; one pass every 3 s.
    let phase = (c[0] + c[1] - c[2]) * (std::f32::consts::TAU / 0.8) - t * (std::f32::consts::TAU / 3.0);
    // A smooth band that is on about a third of the time: 0 between bands, 1 at the peak.
    let band = ((phase.sin() - 0.35) / 0.65).clamp(0.0, 1.0);
    let band = band * band * (3.0 - 2.0 * band);
    // Rest and peak multipliers per channel (r, g, b).
    let rest = [0.93f32, 0.88, 1.0];
    let peak = [0.80f32, 0.62, 1.0];
    let ch = |i: usize, shift: u32| {
        let m = rest[i] + (peak[i] - rest[i]) * band;
        let v = ((tint >> shift) & 0xFF) as f32 * m;
        (v.round() as u32).min(255) << shift
    };
    ch(0, 16) | ch(1, 8) | ch(2, 0)
}

/// Draws one face, tinted with the glint sheen while `GLINT_ON`. Returns quads drawn, quads
/// refused and the first refused sprite.
fn draw_face(
    d: &mut dyn mod_api::BlockEntityDrawContext,
    tex: &Tex,
    corners: [[f32; 3]; 4],
    uv: [f32; 4],
    geo_size: [f32; 2],
    tint: u32,
) -> (u32, u32, String) {
    let tint = if GLINT_ON.load(Ordering::Relaxed) { glint_tint(&corners, tint) } else { tint };
    draw_face_base(d, tex, corners, uv, geo_size, tint)
}

/// Draws one face, split across texture tiles when needed. Returns quads drawn, quads refused
/// and the first refused sprite.
fn draw_face_base(
    d: &mut dyn mod_api::BlockEntityDrawContext,
    tex: &Tex,
    corners: [[f32; 3]; 4],
    uv: [f32; 4],
    geo_size: [f32; 2],
    tint: u32,
) -> (u32, u32, String) {
    let (corners, uv) = if MIRROR_FACES.load(Ordering::Relaxed) {
        // TL, BL, BR, TR reflected come out wound the other way: take them right to left.
        ([corners[3], corners[2], corners[1], corners[0]], [uv[2], uv[1], uv[0], uv[3]])
    } else {
        (corners, uv)
    };
    // Steve or Alex: vanilla's, or the copy A&S's subpack ships (`entity/entity/steve`).
    let skin_face = tex.sprite == "entity/player/wide/steve"
        || tex.sprite == "entity/player/slim/alex"
        || tex.sprite.ends_with(":entity/entity/steve")
        || tex.sprite.ends_with(":entity/entity/alex");
    if skin_face && SKIN_ON.load(Ordering::Relaxed) {
        let guard = SKIN.lock().unwrap();
        if let Some(skin) = guard.as_deref() {
            let (_, fuv) = face_uv(tex, uv, geo_size);
            return if draw_skin_quad(d, skin, corners, fuv, tint) { (1, 0, String::new()) } else { (0, 1, skin.to_string()) };
        }
    }
    // The common case, one quad within one sprite: no allocation.
    if !matches!(tex.size, Some(size) if size[0] > TILE || size[1] > TILE) {
        let (spr, fuv) = face_uv(tex, uv, geo_size);
        // Timed on every 32nd quad only (two clock reads a quad cost more than the count is worth).
        let n = HOOK_CALLS[3].fetch_add(1, Ordering::Relaxed);
        let ok = if n % 32 == 0 {
            let t = std::time::Instant::now();
            let ok = d.quad(&spr, corners, fuv, tint);
            HOOK_NS[3].fetch_add(t.elapsed().as_nanos() as u64 * 32, Ordering::Relaxed);
            ok
        } else {
            d.quad(&spr, corners, fuv, tint)
        };
        return if ok { (1, 0, String::new()) } else { (0, 1, spr.into_owned()) };
    }
    let mut quads: Vec<([[f32; 3]; 4], [f32; 4])> = Vec::new();
    let mut sprites: Vec<(String, [f32; 4])> = Vec::new();
    match tex.size {
        Some(size) if size[0] > TILE || size[1] > TILE => {
            split_at_tiles(corners, scale_uv(uv, size, geo_size), &mut quads);
            for (_, px) in &quads {
                let (spr, fuv) = face_uv_px(tex, *px, size);
                sprites.push((spr.into_owned(), fuv));
            }
        }
        _ => {
            quads.push((corners, uv));
            let (spr, fuv) = face_uv(tex, uv, geo_size);
            sprites.push((spr.into_owned(), fuv));
        }
    }
    let mut n = 0;
    let mut refused = 0;
    let mut first = String::new();
    for ((c, _), (spr, fuv)) in quads.into_iter().zip(sprites) {
        if d.quad(&spr, c, fuv, tint) {
            n += 1;
        } else {
            refused += 1;
            if first.is_empty() {
                first = spr;
            }
        }
    }
    (n, refused, first)
}

/// Draws one render controller's output of a posed geometry, mapping model pixels through
/// `place`. Returns the quads drawn and the quads the context refused (an unknown sprite).
/// A render controller's colours on a draw's multiply tint: `is_hurt_color` (mixed into white
/// by its alpha, in place of the caller's red flash), `color` (multiplied; alpha 0 fades the
/// layer out: None) and `light_color_multiplier` below 1 (darker). The flag: draw fully lit
/// (`ignore_lighting`, or a multiplier well above 1, A&S's flashes).
pub(crate) fn rc_tint(draw: &runner::Draw, tint: u32) -> Option<(u32, bool)> {
    if draw.color.is_some_and(|c| c[3] < 0.004) {
        return None;
    }
    let rgb = |r: f32, g: f32, b: f32| -> u32 {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        c(r) << 16 | c(g) << 8 | c(b)
    };
    let ch = |t: u32, s: u32| (t >> s & 0xFF) as f32 / 255.0;
    let tint = match draw.hurt {
        Some([r, g, b, a]) => rgb(1.0 - a + r * a, 1.0 - a + g * a, 1.0 - a + b * a),
        None => tint,
    };
    let tint = match draw.color {
        Some([r, g, b, _]) => rgb(ch(tint, 16) * r, ch(tint, 8) * g, ch(tint, 0) * b),
        None => tint,
    };
    let tint = if draw.light_mult < 0.999 {
        let m = draw.light_mult.max(0.0);
        rgb(ch(tint, 16) * m, ch(tint, 8) * m, ch(tint, 0) * m)
    } else {
        tint
    };
    Some((tint, draw.full_bright || draw.light_mult >= 1.5))
}

fn draw_model(
    d: &mut dyn mod_api::BlockEntityDrawContext,
    loaded: &Loaded,
    geo: &geo::Geometry,
    pose: &pose::Pose,
    draw: &runner::Draw,
    place: &dyn Fn([f32; 3]) -> [f32; 3],
    glint: bool,
) -> (u32, u32, String) {
    let Some(texture) = draw.textures.first() else { return (0, 0, String::new()) };
    let Some((tint, lit)) = rc_tint(draw, 0xFFFFFF) else { return (0, 0, String::new()) };
    // `overlay_color` mixed into the tint, as on mobs.
    let tint = match draw.overlay {
        Some([r, g, b, a]) if a > 0.004 => {
            let mix = |s: u32, c: f32| {
                let t = (tint >> s & 0xFF) as f32 / 255.0;
                (((t * (1.0 - a) + c * a).clamp(0.0, 1.0) * 255.0).round() as u32) << s
            };
            mix(16, r) | mix(8, g) | mix(0, b)
        }
        _ => tint,
    };
    const FULL: u32 = 240 | (240 << 8);
    let entry_light = d.light();
    if lit {
        d.set_light(FULL);
    }
    if glint {
        // A&S's enchant layer (`textures/misc/enchanted_item_glint`, `1_ymjdtrl`) is additive;
        // Horizon's armour-glint scroll over the item's own texture is the same effect.
        set_glint(&mut *d, true);
    }
    let material_for = |bone: &str| -> &str {
        draw.materials.iter().rev().find(|(pat, _)| render::matches(pat, bone)).map(|(_, m)| m.as_str()).unwrap_or("entity_alphatest")
    };
    let geo_size = [geo.texture_width, geo.texture_height];
    let (opaque_tex, cutout_tex) = (tex_for(texture, &loaded.own_textures, true), tex_for(texture, &loaded.own_textures, false));
    let mut n = 0;
    let mut refused = 0;
    let mut first_sprite = String::new();
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    // Per bone, once per draw (not per face): left out, and opaque. Hidden bones are left out;
    // so are additive glows (black adds nothing; drawn solid they were black boxes, the
    // potion's shine) and stencil-only passes (`hidden`: no colour written, as the armour
    // shine's mask plane).
    // Additive glows (a torch's flame) as their bright texels, fully lit (`__a`): black adds
    // nothing, so it is left out.
    let low = texture.to_ascii_lowercase();
    let additive_tex = loaded.own_textures.contains_key(&format!("{low}__a")).then(|| tex_for(&format!("{low}__a"), &loaded.own_textures, false));
    // `emissive_alpha` faces from their solid copy (`__e`, tools/bundle_pack.py) where
    // the texture is also cut out elsewhere and kept its faint alpha (the torch flame's is 1).
    let emissive_tex = loaded.own_textures.contains_key(&format!("{low}__e")).then(|| tex_for(&format!("{low}__e"), &loaded.own_textures, false));
    // Fourth: `emissive_alpha` (lit fully, as on mobs).
    let info: Vec<(bool, bool, bool, bool)> = geo.bones.iter().map(|b| {
        if b.cubes.is_empty() || draw.hidden.iter().any(|h| *h == b.key) {
            return (true, false, false, false);
        }
        let kind = loaded.materials.get(material_for(&b.key)).map(String::as_str);
        (
            kind == Some("hidden") || (kind == Some("additive") && additive_tex.is_none()),
            matches!(kind, Some("opaque" | "opaque_emissive")),
            kind == Some("additive"),
            kind == Some("emissive_alpha"),
        )
    }).collect();
    let mats = geo.bone_matrices(pose);
    let light = d.light();
    let anim_uv = uv_anim(draw, geo_size);
    begin_skin();
    geo.mesh_with(&mats, |b| info[b].0, |b, corners, uv| {
        let placed = corners.map(place);
        for p in placed {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let tex = match &additive_tex {
            Some(a) if info[b].2 => {
                d.set_light(FULL);
                a
            }
            _ if info[b].1 => &opaque_tex,
            _ if info[b].3 && emissive_tex.is_some() => emissive_tex.as_ref().unwrap(),
            _ => &cutout_tex,
        };
        if info[b].3 {
            d.set_light(FULL);
        }
        let (drawn, miss, spr) = draw_face(&mut *d, tex, placed, anim_uv(uv), geo_size, tint);
        if info[b].2 || info[b].3 {
            d.set_light(light);
        }
        n += drawn;
        refused += miss;
        if first_sprite.is_empty() {
            first_sprite = spr;
        }
    });
    flush_skin(&mut *d);
    // Further texture layers are left out: A&S's player and item controllers name them only for
    // multi-texture materials (a mace's enchant mask, black when off), and drawn as plain
    // layers they painted the arm and item green.
    // Flat textured plates (`texture_meshes`): A&S's held items and armour plates. Each is one
    // quad, drawn from both sides so a stack of plates reads as a solid item.
    // Each texture's sprite and pixel mask, looked up once per draw (not per plate).
    let mut tex_cache: Vec<(String, std::rc::Rc<Tex>, Option<&Mask>)> = Vec::new();
    geo.texture_meshes(pose, |b, corners, uv, short| {
        let key = &geo.bones[b].key;
        if draw.hidden.iter().any(|h| h == key) {
            return;
        }
        let kind = loaded.materials.get(material_for(key)).map(String::as_str);
        if kind == Some("hidden") {
            return;
        }
        let path = draw.named_textures.iter().find(|(s, _)| s == short).map(|(_, p)| p.as_str()).unwrap_or(texture);
        if kind == Some("additive") {
            // As the cubes do: the texture's bright texels (`__a`), fully lit, flat from both
            // sides (black adds nothing, so the rest is left out); none bundled, none drawn.
            let a = format!("{}__a", path.to_ascii_lowercase());
            if !loaded.own_textures.contains_key(&a) {
                return;
            }
            let tex = tex_for(&a, &loaded.own_textures, false);
            let size = tex.size.unwrap_or([geo.texture_width, geo.texture_height]);
            let (ku, kv) = (size[0] / geo.texture_width.max(1.0), size[1] / geo.texture_height.max(1.0));
            let uv = [uv[0] * ku, uv[1] * kv, uv[2] * ku, uv[3] * kv];
            let placed = corners.map(place);
            let light = d.light();
            d.set_light(FULL);
            for (c, uv) in [(placed, uv), ([placed[3], placed[2], placed[1], placed[0]], [uv[2], uv[1], uv[0], uv[3]])] {
                let (drawn, miss, _) = draw_face(&mut *d, &tex, c, uv, size, tint);
                n += drawn;
                refused += miss;
            }
            d.set_light(light);
            return;
        }
        // Bedrock builds a texture mesh from the solid texels only, so even under an opaque
        // material (A&S 1.13's tools use plain `entity`) the clear ones never show: always cut
        // them out here.
        let (tex, mask) = match tex_cache.iter().find(|(p, _, _)| p == path) {
            Some((_, t, m)) => (t.clone(), *m),
            None => {
                let t = std::rc::Rc::new(tex_for(path, &loaded.own_textures, false));
                let m = loaded.masks.get(&path.to_ascii_lowercase());
                tex_cache.push((path.to_string(), t.clone(), m));
                (t, m)
            }
        };
        // The mesh covers its whole texture, whatever its resolution: the engine gives that in
        // the geometry's texture units, so scale it to this texture's real pixels. A&S 1.13's
        // spears are 32x32 sprites on 16-unit geometry; read unscaled they showed only the
        // top-left quarter (the spear's head) stretched over the whole mesh.
        let size = tex.size.unwrap_or([geo.texture_width, geo.texture_height]);
        let (ku, kv) = (size[0] / geo.texture_width.max(1.0), size[1] / geo.texture_height.max(1.0));
        let uv = [uv[0] * ku, uv[1] * kv, uv[2] * ku, uv[3] * kv];
        let placed = corners.map(place);
        for p in placed {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let mut quad = |c: [[f32; 3]; 4], uv: [f32; 4], tint: u32| {
            let (drawn, miss, spr) = draw_face(&mut *d, &tex, c, uv, size, tint);
            n += drawn;
            refused += miss;
            if first_sprite.is_empty() {
                first_sprite = spr;
            }
        };
        let Some(mask) = mask else {
            // No pixel mask: a flat plate, seen from both sides.
            quad(placed, uv, tint);
            quad([placed[3], placed[2], placed[1], placed[0]], [uv[2], uv[1], uv[0], uv[3]], tint);
            return;
        };
        // Java's item extrusion: the sprite's front and back half a pixel either side of its
        // plane, and a side face along every solid pixel's edge that borders an empty one.
        let [tl, bl, _, tr] = placed;
        let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let (du, dv) = (sub(tr, tl), sub(bl, tl));
        let (mw, mh) = (mask.w as f32, mask.h as f32);
        let (su, sv) = (du.map(|c| c / mw), dv.map(|c| c / mh));
        let cross = [su[1] * sv[2] - su[2] * sv[1], su[2] * sv[0] - su[0] * sv[2], su[0] * sv[1] - su[1] * sv[0]];
        let len = (cross.iter().map(|c| c * c).sum::<f32>()).sqrt();
        if len <= 0.0 {
            return;
        }
        // Half a texel along the plane's normal.
        let texel = (su.iter().map(|c| c * c).sum::<f32>()).sqrt();
        let half = cross.map(|c| c / len * texel * 0.5);
        let at = |x: f32, y: f32, side: f32| [0, 1, 2].map(|k| tl[k] + su[k] * x + sv[k] * y + half[k] * side);
        let (w, h) = (mw, mh);
        quad([at(0.0, 0.0, 1.0), at(0.0, h, 1.0), at(w, h, 1.0), at(w, 0.0, 1.0)], uv, tint);
        quad([at(w, 0.0, -1.0), at(w, h, -1.0), at(0.0, h, -1.0), at(0.0, 0.0, -1.0)], [uv[2], uv[1], uv[0], uv[3]], tint);
        // The edges take the item's own tint too.
        let edge = mobs::mul_rgb(tint, EDGE_TINT);
        // A texel's UV in the mesh's texture units, inset so it samples only that pixel.
        let (gu, gv) = ((uv[2] - uv[0]) / mw, (uv[3] - uv[1]) / mh);
        for y in 0..mask.h as i64 {
            for x in 0..mask.w as i64 {
                if !mask.solid(x, y) {
                    continue;
                }
                let (fx, fy) = (x as f32, y as f32);
                let tuv = [uv[0] + gu * (fx + 0.25), uv[1] + gv * (fy + 0.25), uv[0] + gu * (fx + 0.75), uv[1] + gv * (fy + 0.75)];
                // (neighbour offset, edge from, edge to) in texel corners.
                let edges = [
                    ((-1, 0), (fx, fy), (fx, fy + 1.0)),
                    ((1, 0), (fx + 1.0, fy + 1.0), (fx + 1.0, fy)),
                    ((0, -1), (fx + 1.0, fy), (fx, fy)),
                    ((0, 1), (fx, fy + 1.0), (fx + 1.0, fy + 1.0)),
                ];
                for ((ox, oy), a, b) in edges {
                    if mask.solid(x + ox, y + oy) {
                        continue;
                    }
                    // One face, wound to face the empty neighbour: two coplanar faces of
                    // opposite winding z-fight (the side flickered).
                    let c = [at(a.0, a.1, 1.0), at(a.0, a.1, -1.0), at(b.0, b.1, -1.0), at(b.0, b.1, 1.0)];
                    let (e1, e2) = (sub(c[3], c[0]), sub(c[1], c[0]));
                    let nrm = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
                    let out = [0, 1, 2].map(|k| su[k] * ox as f32 + sv[k] * oy as f32);
                    // The edges darker than the faces, as Java's item models shade them, so
                    // they read as the item's thickness rather than bright stripes.
                    if nrm[0] * out[0] + nrm[1] * out[1] + nrm[2] * out[2] >= 0.0 {
                        quad(c, tuv, edge);
                    } else {
                        quad([c[3], c[2], c[1], c[0]], tuv, edge);
                    }
                }
            }
        }
    });
    // The bounds only for debugging (ANS_VERBOSE=1): formatting them cost every frame.
    static VERBOSE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if n + refused > 0 && *VERBOSE.get_or_init(|| std::env::var("ANS_VERBOSE").is_ok_and(|v| v == "1")) {
        first_sprite = format!("{first_sprite} bounds {lo:.2?}..{hi:.2?}");
    }
    if glint {
        set_glint(&mut *d, false);
    }
    if lit {
        d.set_light(entry_light);
    }
    (n, refused, first_sprite)
}

// ---------------------------------------------------------------- first-person tuning
//
// Bedrock places the first-person player model at the camera (no Java-style yaw-45 or item
// scale): the entity scale (0.9375) applies to arm and attachables alike, and the arm/item
// bones are posed by the pack's own first-person animations. The base offset exists only for
// the game's own conventions (Horizon's render-hand view space); the model's own space faces
// +z while the view looks down -z, so it is turned half round first.
//
// The values are tweakable live from the F9 screen (and persisted to `%TEMP%\ans-hand.txt`
// so a console run or a future default can read them). Each group is
// `tx ty tz yaw pitch roll scale`; translations are view-space blocks, rotations degrees and
// scale multiplies the model's pixels.

const TUNE_ID: &str = "actions_and_stuff";
// The model's origin is the player's feet: the eye is 1.62 blocks up.
const HAND_DEFAULT: [f32; 7] = [0.0, -1.62, 0.0, 0.0, 0.0, 0.0, 0.9375];
const MACE_DEFAULT: [f32; 7] = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];

struct SliderDef {
    label: &'static str,
    min: f32,
    max: f32,
    /// Translations print with three decimals; angles and scale with two.
    unit: &'static str,
}

const SLIDERS: [SliderDef; 14] = [
    SliderDef { label: "X", min: -1.5, max: 1.5, unit: "" },
    SliderDef { label: "Y", min: -2.0, max: 1.0, unit: "" },
    SliderDef { label: "Z", min: -1.5, max: 1.5, unit: "" },
    SliderDef { label: "Yaw", min: -180.0, max: 180.0, unit: "°" },
    SliderDef { label: "Pitch", min: -180.0, max: 180.0, unit: "°" },
    SliderDef { label: "Roll", min: -180.0, max: 180.0, unit: "°" },
    SliderDef { label: "Scale", min: 0.25, max: 2.0, unit: "" },
    SliderDef { label: "X", min: -1.0, max: 1.0, unit: "" },
    SliderDef { label: "Y", min: -1.0, max: 1.0, unit: "" },
    SliderDef { label: "Z", min: -1.0, max: 1.0, unit: "" },
    SliderDef { label: "Yaw", min: -180.0, max: 180.0, unit: "°" },
    SliderDef { label: "Pitch", min: -180.0, max: 180.0, unit: "°" },
    SliderDef { label: "Roll", min: -180.0, max: 180.0, unit: "°" },
    SliderDef { label: "Scale", min: 0.25, max: 2.0, unit: "" },
];

#[derive(Clone, Copy)]
struct Tuning {
    hand: [f32; 7],
    mace: [f32; 7],
}

impl Tuning {
    const DEFAULT: Tuning = Tuning { hand: HAND_DEFAULT, mace: MACE_DEFAULT };
}

static TUNE: Mutex<Tuning> = Mutex::new(Tuning::DEFAULT);
/// The tuning file's last seen modification, so an outside edit applies live too.
static TUNE_MTIME: Mutex<Option<std::time::SystemTime>> = Mutex::new(None);
/// The slider being dragged, or -1: 0..6 the hand, 7..13 the mace.
static DRAG: AtomicI32 = AtomicI32::new(-1);

fn tune_file() -> std::path::PathBuf {
    std::env::temp_dir().join("ans-hand.txt")
}

fn parse_tuning(text: &str) -> Option<Tuning> {
    let v: Vec<f32> = text.split_whitespace().filter_map(|w| w.parse().ok()).collect();
    if v.len() < 14 || v.iter().any(|f| !f.is_finite()) {
        return None;
    }
    let mut t = Tuning::DEFAULT;
    t.hand.copy_from_slice(&v[0..7]);
    t.mace.copy_from_slice(&v[7..14]);
    Some(t)
}

fn tune() -> Tuning {
    let mtime = std::fs::metadata(tune_file()).and_then(|m| m.modified()).ok();
    {
        let mut last = TUNE_MTIME.lock().unwrap();
        if mtime != *last {
            *last = mtime;
            if mtime.is_some() {
                if let Ok(text) = std::fs::read_to_string(tune_file()) {
                    if let Some(t) = parse_tuning(&text) {
                        *TUNE.lock().unwrap() = t;
                    }
                }
            }
        }
    }
    *TUNE.lock().unwrap()
}

fn save_tuning(t: &Tuning) {
    let mut all = [0.0f32; 14];
    all[..7].copy_from_slice(&t.hand);
    all[7..].copy_from_slice(&t.mace);
    let line = all.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" ");
    let _ = std::fs::write(tune_file(), line);
}

fn tuning_value(t: &Tuning, i: usize) -> f32 {
    if i < 7 { t.hand[i] } else { t.mace[i - 7] }
}

fn set_slider(i: usize, value: f32) {
    let mut t = *TUNE.lock().unwrap();
    let v = value.clamp(SLIDERS[i].min, SLIDERS[i].max);
    if i < 7 { t.hand[i] = v } else { t.mace[i - 7] = v }
    *TUNE.lock().unwrap() = t;
    save_tuning(&t);
}

fn reset_tuning() {
    *TUNE.lock().unwrap() = Tuning::DEFAULT;
    save_tuning(&Tuning::DEFAULT);
    DRAG.store(-1, Ordering::Relaxed);
}

/// The hand's base matrix: model pixels to view blocks.
fn hand_matrix(h: &[f32; 7]) -> geo::Mat4 {
    let s = h[6];
    geo::Mat4::translate([h[0], h[1], h[2]])
        .mul(&geo::Mat4::euler_zyx([h[4], h[3], h[5]]))
        .mul(&geo::Mat4::scale([s / 16.0, s / 16.0, s / 16.0]))
        .mul(&geo::Mat4::euler_zyx([0.0, 180.0, 0.0]))
}

// --- the tuning screen ---------------------------------------------------------------

struct MenuLayout {
    o: [f32; 2],
    w: f32,
    h: f32,
    col_w: f32,
    row_h: f32,
    track: f32,
}

/// A layout that fits the game's GUI scale: two columns of seven rows, shrunk to the window.
fn menu_layout(size: [f32; 2]) -> MenuLayout {
    let w = (size[0] - 8.0).min(700.0);
    let h = (size[1] - 8.0).min(340.0);
    let o = [((size[0] - w) * 0.5).max(4.0), ((size[1] - h) * 0.5).max(4.0)];
    let col_w = (w - 12.0) * 0.5;
    MenuLayout {
        o,
        w,
        h,
        col_w,
        row_h: ((h - 96.0) / 7.0).clamp(16.0, 27.0),
        track: (col_w - 104.0).max(48.0),
    }
}

fn row_y(l: &MenuLayout, row: usize) -> f32 {
    l.o[1] + 42.0 + row as f32 * l.row_h
}

/// The full clickable area of slider `i` (a group is 7 rows in its own column).
fn slider_rect(l: &MenuLayout, i: usize) -> [f32; 4] {
    let col = (i / 7) as f32;
    let row = i % 7;
    let x = l.o[0] + 6.0 + col * l.col_w + 40.0;
    [x, row_y(l, row) - 3.0, l.track, (l.row_h - 4.0).clamp(10.0, 18.0)]
}

fn reset_rect(l: &MenuLayout) -> [f32; 4] {
    [l.o[0] + l.w * 0.5 - 60.0, l.o[1] + l.h - 42.0, 120.0, 20.0]
}

fn inside(r: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= r[0] && p[0] <= r[0] + r[2] && p[1] >= r[1] && p[1] <= r[1] + r[3]
}

fn draw_menu(draw: &mut dyn DrawContext, t: &Tuning) {
    let l = menu_layout(draw.size());
    let o = l.o;
    // See-through: the hand and mace stay visible behind the sliders.
    draw.fill([o[0] - 2.0, o[1] - 2.0, l.w + 4.0, l.h + 4.0], 0x6005070C);
    draw.fill([o[0], o[1], l.w, l.h], 0x3A10141E);
    draw.fill([o[0], o[1], l.w, 2.0], 0xB056627F);
    draw.text("Actions & Stuff - hand tuning", [o[0] + 8.0, o[1] + 7.0], 0xFFFFFFFF, true);
    draw.text("HAND", [o[0] + 8.0, o[1] + 26.0], 0xFF93A3C9, true);
    draw.text("MACE", [o[0] + 6.0 + l.col_w, o[1] + 26.0], 0xFF93A3C9, true);
    for i in 0..SLIDERS.len() {
        let r = slider_rect(&l, i);
        let def = &SLIDERS[i];
        let v = tuning_value(t, i);
        let frac = ((v - def.min) / (def.max - def.min)).clamp(0.0, 1.0);
        let cy = r[1] + r[3] * 0.5;
        draw.text(def.label, [r[0] - 38.0, cy - 4.0], 0xFFCFD6E6, true);
        draw.fill([r[0], cy - 3.0, r[2], 6.0], 0xFF343B4F);
        draw.fill([r[0], cy - 3.0, r[2] * frac, 6.0], 0xFF5C7BD9);
        draw.fill([r[0] + r[2] * frac - 3.0, cy - 8.0, 6.0, 16.0], 0xFFEDF1FF);
        let value = if def.unit.is_empty() { format!("{v:.2}") } else { format!("{v:.1}{}", def.unit) };
        draw.text(&value, [r[0] + r[2] + 6.0, cy - 4.0], 0xFFCFD6E6, true);
    }
    let b = reset_rect(&l);
    draw.fill(b, 0xFF2A3044);
    let rw = draw.text_width("Reset");
    draw.text("Reset", [b[0] + (b[2] - rw) * 0.5, b[1] + 6.0], 0xFFEDF1FF, true);
    draw.text("Drag a slider - R resets - Esc closes", [o[0] + 8.0, b[1] + b[3] + 4.0], 0xFF7E89A6, true);
}

fn screen_size(event: &ScreenView<'_>) -> [f32; 2] {
    [event.rect[2], event.rect[3]]
}

fn item_id(s: &mod_api::ItemStack) -> String {
    mod_api::__private::item_key_id(s.item()).map(|s| s.to_string()).unwrap_or_default()
}

/// The local player's main- and off-hand item ids, whether each is enchanted and whether each
/// is a loaded crossbow.
fn hands(host: &dyn ClientHost) -> ([String; 2], [bool; 2], [bool; 2]) {
    let Some(me) = host.local_player() else { return ([String::new(), String::new()], [false; 2], [false; 2]) };
    let l = mod_api::LivingRef::new(me.entity());
    let stacks = [l.hand_item(host, Hand::Main), l.hand_item(host, Hand::Off)];
    let ids = [0, 1].map(|i| stacks[i].as_ref().map(item_id).unwrap_or_default());
    // Java keeps enchantments and a crossbow's load in the stack's component patch (absent
    // at their empty defaults); A&S keys its enchant layer off `v.is_enchanted`.
    // One pass over each patch, no allocation (this runs several times a frame).
    let mut enchanted = [false; 2];
    let mut charged = [false; 2];
    let mut held_hash = std::collections::hash_map::DefaultHasher::new();
    {
        use std::hash::Hash;
        ids[0].hash(&mut held_hash);
    }
    for i in 0..2 {
        let Some(c) = stacks[i].as_ref().and_then(|s| s.components()) else { continue };
        for k in c.as_nbt().keys() {
            enchanted[i] |= k.0.iter().copied().eq("minecraft:enchantments".encode_utf16());
            charged[i] |= k.0.iter().copied().eq("minecraft:charged_projectiles".encode_utf16());
            if i == 0 {
                use std::hash::Hash;
                k.0.hash(&mut held_hash);
            }
        }
    }
    {
        // Debug: each newly held stack's component keys (the line is built only on a change).
        use std::hash::Hasher;
        static LAST: AtomicU64 = AtomicU64::new(0);
        let h = held_hash.finish();
        if LAST.swap(h, Ordering::Relaxed) != h {
            let keys: Vec<String> = stacks[0]
                .as_ref()
                .and_then(|s| s.components())
                .map(|c| c.as_nbt().keys().map(|k| String::from_utf16_lossy(&k.0)).collect())
                .unwrap_or_default();
            debug(&format!("held {} components {:?}", ids[0], keys));
        }
    }
    // Java's full `hasFoil`: stored enchantments, the glint override, and items whose default
    // components glint (absent from the patch read above).
    for i in 0..2 {
        if let Some(st) = stacks[i].as_ref() {
            enchanted[i] = foil(st).unwrap_or_else(|| foil_by_default(&ids[i]));
        }
    }
    (ids, enchanted, charged)
}

/// Items whose default components carry `enchantment_glint_override: true` in Java 26.x.
pub(crate) fn foil_by_default(id: &str) -> bool {
    matches!(
        id.trim_start_matches("minecraft:"),
        "enchanted_golden_apple" | "experience_bottle" | "nether_star" | "end_crystal" | "enchanted_book" | "written_book" | "debug_stick"
    )
}

/// The local player's name and the id of what it rides (empty for none).
fn who(host: &dyn ClientHost) -> (String, String) {
    let Some(me) = host.local_player() else { return (String::new(), String::new()) };
    let e = me.entity();
    let name = e.name(host).unwrap_or_default();
    let vehicle = e.vehicle(host).and_then(|v| v.kind(host)).map(|k| k.id(host)).unwrap_or_default();
    (name, vehicle)
}

/// Whether a fishing bobber is out near the local player (within 40 blocks; Java breaks the
/// line past 32). The client can't read a bobber's owner, so in multiplayer another player's
/// counts too. Scanned at most 10 times a second.
/// The cast state as the local player's own rod clicks leave it: each use of a held rod casts
/// or reels in (Java toggles the same way), and putting the rod away reels in. Used when the
/// bobber can't be seen in the client's entity list. The second field asks the next scan to
/// log what it saw.
static ROD_CLICKS: Mutex<(bool, bool)> = Mutex::new((false, false));

fn rod_cast(host: &dyn ClientHost, me: mod_api::EntityRef, t: f64) -> bool {
    static LAST: Mutex<(f64, bool)> = Mutex::new((-1.0, false));
    let mut last = LAST.lock().unwrap();
    let mut clicks = ROD_CLICKS.lock().unwrap();
    // Once the scan has seen a bobber it is trusted alone.
    static SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let seen = || SEEN.load(std::sync::atomic::Ordering::Relaxed);
    if t >= last.0 && t - last.0 < 0.1 && !clicks.1 {
        return last.1 || (clicks.0 && !seen());
    }
    let found = (|| {
        let p = me.position(host)?;
        // `entity.level` is server-side; on a client `host.level` gives the level it shows.
        let level = me.level(host).or_else(|| host.level(host.dimension()));
        if level.is_none() && !last.1 && last.0 < 0.0 {
            debug("rod cast: no client level");
        }
        let level = level?;
        let r = 40.0;
        let list = level.entities_in(host, [p[0] - r, p[1] - r, p[2] - r], [p[0] + r, p[1] + r, p[2] + r]);
        if list.is_none() && last.0 < 0.0 {
            debug("rod cast: entities_in refused");
        }
        let list = list?;
        let n = list.len();
        let ids: Vec<String> = list.into_iter().filter_map(|e| e.kind(host).map(|k| k.id(host))).collect();
        let found = ids.iter().any(|id| id == "minecraft:fishing_bobber");
        if std::mem::take(&mut clicks.1) {
            debug(&format!("rod click: scan sees {n} entities, {} typed: {}", ids.len(), ids.join(", ")));
        }
        if found != last.1 {
            debug(&format!("rod cast -> {found} (entities near: {})", ids.join(", ")));
        }
        Some(found)
    })()
    .unwrap_or(false);
    *last = (t, found);
    if found {
        SEEN.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    found || (clicks.0 && !seen())
}

/// Bedrock's `q.armor_texture_slot` value for a worn item: its armor texture type (leather 0,
/// chain 1, iron 2, diamond 3, gold 4, elytra 5, turtle 6, netherite 7, copper 8), -1 for an
/// item that is not armor (a pumpkin, a head).
/// The worn armour piece standing behind an `armor_texture_type` number in a slot (0 head ..
/// 3 feet), as A&S names its worn-armour attachable (`minecraft:diamond_chestplate.player`).
/// The attachable A&S wears armour slot `slot` with: `minecraft:<tier>_<piece>.player` on a
/// player, `minecraft:<tier>_<piece>` on anything else (mobs, armour stands).
pub(crate) fn worn_armor_attachable(slot: usize, kind: f64, player: bool) -> Option<String> {
    let suffix = if player { ".player" } else { "" };
    let tier = match kind as i32 {
        0 => "leather",
        1 => "chainmail",
        2 => "iron",
        3 => "diamond",
        4 => "golden",
        6 if slot == 0 => return Some(format!("minecraft:turtle_helmet{suffix}")),
        7 => "netherite",
        8 => "copper",
        _ => return None,
    };
    let piece = ["helmet", "chestplate", "leggings", "boots"][slot.min(3)];
    Some(format!("minecraft:{tier}_{piece}{suffix}"))
}

/// What Bedrock's game sets on a worn piece's attachable: `v.is_enchanted`, and its trim
/// (`v.has_trim`, `v.trim_path`: the pattern's texture, `_leggings` for the legs).
pub(crate) fn set_worn_vars(r: &mut Runner, slot: usize, mv: &Moves) {
    r.set_var("is_enchanted", Value::Num(if mv.armor_glint[slot] { 1.0 } else { 0.0 }));
    match mv.armor_trim[slot] {
        Some((p, _)) => {
            r.set_var("has_trim", Value::Num(1.0));
            r.set_var("trim_path", Value::Str(std::sync::Arc::from(trim_texture(slot, p).as_str())));
        }
        None => r.set_var("has_trim", Value::Num(0.0)),
    }
}

fn trim_texture(slot: usize, pattern: u8) -> String {
    let leg = if slot == 2 { "_leggings" } else { "" };
    format!("textures/trims/{}{leg}", TRIM_PATTERNS[pattern as usize % TRIM_PATTERNS.len()])
}

/// One worn armour piece as A&S's 3D model: its attachable's draws (`adraws`, posed by
/// `apose`) on the wearer's posed humanoid (`pgeo`, bone matrices `pmats`). Each top-level bone
/// of the piece's geometry (`body`, `rightarm`, `leftleg`, `head`...) follows the wearer's
/// bone of the same name, its pivot on that bone's pivot (A&S builds the pieces round a pivot at
/// 0), drawn on its own with the others scaled to 0. `arms_only`: just the arms' parts (first
/// person). Leather multiplies its dye in (Bedrock's `armor_leather` material under A&S's); the
/// trim draw (`v.trim_path`) is drawn once per shade of the trim key, each shade's mask
/// (tools/bundle_pack.py) tinted with the trim material's palette colour, as Bedrock's
/// `armorTrim` swaps the key for the palette. `seen` hears each drawn bone. Returns the quads
/// drawn.
pub(crate) fn draw_worn_piece(
    d: &mut dyn mod_api::BlockEntityDrawContext,
    loaded: &Loaded,
    slot: usize,
    mv: &Moves,
    apose: &pose::Pose,
    adraws: &[runner::Draw],
    pgeo: &geo::Geometry,
    pmats: &[geo::Mat4],
    base: &geo::Mat4,
    arms_only: bool,
    seen: &mut dyn FnMut(&str, &runner::Draw, u32, u32, &str),
) -> u32 {
    let pack = &loaded.pack;
    let dye = (mv.armor_ids[slot] == 0.0).then(|| mv.armor_color[slot].unwrap_or([0xA0 as f64 / 255.0, 0x65 as f64 / 255.0, 0x40 as f64 / 255.0]));
    let trim = mv.armor_trim[slot].map(|(p, m)| (trim_texture(slot, p), TRIM_PALETTES[m as usize % TRIM_PALETTES.len()].1));
    let mut total = 0;
    for dr in adraws {
        let Some(geo) = pack.geometries.get(&dr.geometry).cloned() else { continue };
        // The layers this draw is drawn as.
        let mut layers: Vec<runner::Draw> = Vec::new();
        // A trim drawn on the same model as the armour (leather's) would tie with it in depth and
        // lose: its layers sit a hair outside, scaled about the piece's top bone.
        let mut is_trim = false;
        let tex = dr.textures.first().map(|t| t.to_ascii_lowercase()).unwrap_or_default();
        match &trim {
            Some((path, palette)) if tex == *path => {
                for (k, rgb) in palette.iter().enumerate() {
                    let mask = format!("{path}__k{k}");
                    if !loaded.own_textures.contains_key(&mask) {
                        continue;
                    }
                    let mut l = dr.clone();
                    l.textures[0] = mask;
                    let c = |s: u32| (rgb >> s & 0xFF) as f32 / 255.0;
                    l.color = Some([c(16), c(8), c(0), 1.0]);
                    layers.push(l);
                }
                is_trim = true;
            }
            // The trim's own draw with no trim to show (a stale `v.trim_path`).
            _ if tex.starts_with("textures/trims/") => continue,
            _ => {
                let mut l = dr.clone();
                if let (Some(c), None) = (dye, dr.color) {
                    l.color = Some([c[0] as f32, c[1] as f32, c[2] as f32, 1.0]);
                }
                layers.push(l);
            }
        }
        let tops: Vec<usize> = (0..geo.bones.len()).filter(|&i| geo.bones[i].parent.is_none()).collect();
        for &top in &tops {
            let key = geo.bones[top].key.as_str();
            if arms_only && !key.ends_with("arm") {
                continue;
            }
            let Some(&pb) = pgeo.by_key.get(key) else { continue };
            let (pp, ap) = (pgeo.bones[pb].pivot, geo.bones[top].pivot);
            let tf = base.mul(&pmats[pb]).mul(&geo::Mat4::translate([pp[0] - ap[0], pp[1] - ap[1], pp[2] - ap[2]]));
            let mut one = apose.clone();
            for &other in &tops {
                if other != top {
                    let t = one.bones.entry(geo.bones[other].key.clone()).or_default();
                    t.scale = [0.0; 3];
                }
            }
            for l in &layers {
                let grow: f32 = if is_trim { 1.015 } else { 1.0 };
                let ap = [ap[0] as f32, ap[1] as f32, ap[2] as f32];
                let at = |p: [f32; 3]| tf.point([ap[0] + (p[0] - ap[0]) * grow, ap[1] + (p[1] - ap[1]) * grow, ap[2] + (p[2] - ap[2]) * grow]);
                let (drawn, refused, spr) = draw_model(&mut *d, loaded, &geo, &one, l, &at, mv.armor_glint[slot]);
                total += drawn;
                seen(key, l, drawn, refused, &spr);
            }
        }
    }
    total
}

fn armor_texture_type(id: &str) -> f64 {
    let name = id.rsplit(':').next().unwrap_or(id);
    let tier = name.split('_').next().unwrap_or("");
    match (tier, name) {
        (_, "elytra") => 5.0,
        (_, "turtle_helmet") => 6.0,
        ("leather", _) => 0.0,
        ("chainmail", _) => 1.0,
        ("iron", _) => 2.0,
        ("diamond", _) => 3.0,
        ("golden", _) => 4.0,
        ("netherite", _) => 7.0,
        ("copper", _) => 8.0,
        _ => -1.0,
    }
}

/// Bedrock block tags A&S asks about (`q.relative_block_has_any_tag`), as bits.
const TAG_WATER: u16 = 1;
const TAG_WOOD: u16 = 2;
const TAG_STONE: u16 = 4;
const TAG_SNOW: u16 = 8;
const TAG_RAIL: u16 = 16;
const TAG_DIRT: u16 = 32;
const TAG_TRAPDOORS: u16 = 64;
const TAG_ONE_WAY: u16 = 128;
/// A solid block: Bedrock's `*_item_destructible`, tier and `not_feature_replaceable` tags.
const TAG_SOLID: u16 = 256;
const TAG_METAL: u16 = 512;
const TAG_FERTILIZE: u16 = 1024;

fn tag_bit(tag: &str) -> u16 {
    let t = tag.strip_prefix("minecraft:").unwrap_or(tag);
    match t {
        "water" => TAG_WATER,
        "wood" => TAG_WOOD,
        "stone" => TAG_STONE,
        "snow" => TAG_SNOW,
        "rail" => TAG_RAIL,
        "dirt" => TAG_DIRT,
        "trapdoors" => TAG_TRAPDOORS,
        "one_way_collidable" => TAG_ONE_WAY,
        "metal" => TAG_METAL,
        "fertilize_area" => TAG_FERTILIZE,
        _ if t.ends_with("_item_destructible") || t.ends_with("_tier_destructible") || t == "not_feature_replaceable" => TAG_SOLID,
        _ => 0,
    }
}

/// Whether a block with tag bits `bits` has any (or `all`) of the Bedrock block tags `tags`.
pub(crate) fn tags_match(bits: u16, tags: &[Value], all: bool) -> bool {
    let mut tags = tags.iter().filter_map(|a| match a {
        Value::Str(t) => Some(tag_bit(t)),
        _ => None,
    });
    if all {
        let mut any = false;
        let every = tags.inspect(|_| any = true).all(|t| t != 0 && bits & t != 0);
        any && every
    } else {
        tags.any(|t| bits & t != 0)
    }
}

/// The Bedrock tags of the Java block `id` (by name; the client has no Bedrock tag table).
fn block_bits(id: &str, solid: bool, wet: bool) -> u16 {
    let n = id.strip_prefix("minecraft:").unwrap_or(id);
    let mut b = 0;
    let has = |w: &[&str]| w.iter().any(|x| n.contains(x));
    if wet || matches!(n, "water" | "bubble_column" | "kelp" | "kelp_plant" | "seagrass" | "tall_seagrass") {
        b |= TAG_WATER;
    }
    if has(&["planks", "_log", "_wood", "_stem", "_hyphae", "bookshelf", "crafting_table", "barrel", "chest", "bamboo_block", "note_block", "jukebox", "lectern", "composter"])
        && !n.contains("stone") && !n.starts_with("ender_chest") && !n.ends_with("melon_stem") && !n.ends_with("pumpkin_stem")
    {
        b |= TAG_WOOD;
    }
    if has(&["stone", "deepslate", "andesite", "diorite", "granite", "tuff", "brick", "basalt", "blackstone", "calcite", "obsidian", "netherrack", "_ore", "terracotta", "prismarine", "purpur", "quartz"])
        && !matches!(n, "redstone_wire" | "redstone_torch" | "redstone_wall_torch" | "redstone_lamp")
    {
        b |= TAG_STONE;
    }
    if matches!(n, "snow" | "snow_block" | "powder_snow") {
        b |= TAG_SNOW;
    }
    if n.ends_with("rail") {
        b |= TAG_RAIL;
    }
    if matches!(n, "dirt" | "coarse_dirt" | "rooted_dirt" | "grass_block" | "podzol" | "mycelium" | "farmland" | "dirt_path" | "mud" | "moss_block") {
        b |= TAG_DIRT;
    }
    if matches!(n, "grass_block" | "moss_block") {
        b |= TAG_FERTILIZE;
    }
    if n.ends_with("trapdoor") {
        b |= TAG_TRAPDOORS;
    }
    if n == "scaffolding" {
        b |= TAG_ONE_WAY;
    }
    if has(&["iron_", "gold_", "copper", "netherite_block", "anvil", "chain", "lantern", "cauldron", "hopper"])
        && !matches!(n, "jack_o_lantern" | "sea_lantern")
    {
        b |= TAG_METAL;
    }
    if solid {
        b |= TAG_SOLID;
    }
    b
}

/// The blocks around the local player (5 x 7 x 5 from its feet), as tag bits, refreshed each
/// frame: A&S asks `q.relative_block_has_any_tag` hundreds of times a frame, and the query
/// side has no host.
static BLOCKS: Mutex<Option<([i32; 3], Vec<u16>)>> = Mutex::new(None);
const BLOCKS_R: i32 = 2;
const BLOCKS_UP: i32 = 3;

/// Whether a stack shows the enchantment glint (Java `ItemStack.hasFoil`): enchanted, or stored
/// enchantments (a book), unless `enchantment_glint_override` says otherwise.
pub(crate) fn has_foil(st: &mod_api::ItemStack) -> bool {
    foil(st).unwrap_or(false)
}

/// The same, or None when the stack's own components say nothing about it.
fn foil(st: &mod_api::ItemStack) -> Option<bool> {
    let c = st.components()?;
    let mut foil = None;
    for (k, v) in c.as_nbt().iter() {
        let k = String::from_utf16_lossy(&k.0);
        match k.as_str() {
            "minecraft:enchantments" | "minecraft:stored_enchantments" => foil = Some(true),
            "minecraft:enchantment_glint_override" => {
                return Some(!matches!(v, mod_api::Tag::Byte(0)));
            }
            _ => {}
        }
    }
    foil
}

/// The trim patterns A&S ships (`textures/trims/<pattern>[_leggings]`, split into one mask per
/// shade of the trim key by tools/bundle_pack.py).
const TRIM_PATTERNS: [&str; 18] = [
    "bolt", "coast", "dune", "eye", "flow", "host", "raiser", "rib", "sentry", "shaper", "silence", "snout", "spire", "tide", "vex", "ward", "wayfinder", "wild",
];

/// A&S's trim palettes (`textures/trims/color_palettes/*`), the colour each shade of the trim key
/// (E0 C0 A0 80 60 40 20 00) becomes. Printed by tools/trim_masks.ps1.
const TRIM_PALETTES: [(&str, [u32; 8]); 15] = [
    ("amethyst", [0xC98FF3, 0x9A5CC6, 0x6C49AA, 0x523687, 0x422776, 0x361C6A, 0x240C53, 0x17063B]),
    ("copper", [0xE3826C, 0xB4684D, 0x9A472C, 0x793C28, 0x6D3420, 0x5F2B18, 0x4C2010, 0x3D180B]),
    ("diamond", [0xCBFFF5, 0x6EECD2, 0x2CBAA8, 0x1D969A, 0x0C788D, 0x076578, 0x04515F, 0x013C47]),
    ("diamond_darker", [0x15B3A1, 0x0A9CA1, 0x048185, 0x027472, 0x065D5B, 0x095148, 0x034642, 0x04403E]),
    ("emerald", [0x82F6AD, 0x0EC754, 0x11A036, 0x107B24, 0x0E7222, 0x09631B, 0x035013, 0x023D0E]),
    ("gold", [0xFFFD90, 0xECD93F, 0xDEB12D, 0xB16712, 0xA0450A, 0x803503, 0x712D00, 0x572300]),
    ("gold_darker", [0xC29C2A, 0xBA8327, 0xA35F14, 0x89470C, 0x803503, 0x712D00, 0x572300, 0x3E1B03]),
    ("iron", [0xC5D2D4, 0xBFC9C8, 0x9DAAAA, 0x7B8989, 0x717D7D, 0x657070, 0x576363, 0x465151]),
    ("iron_darker", [0xA2B0B3, 0x8A9291, 0x6F7676, 0x576363, 0x3D4949, 0x313B3B, 0x2B3434, 0x1D2828]),
    ("lapis", [0x416E97, 0x1C4D9C, 0x21497B, 0x123365, 0x112E63, 0x0C285A, 0x091E45, 0x051636]),
    ("netherite", [0x5A575A, 0x443A3B, 0x312E31, 0x2F2727, 0x231E1E, 0x1A1616, 0x100C0C, 0x090707]),
    ("netherite_darker", [0x2E2829, 0x282425, 0x281D1D, 0x241A1A, 0x1F1717, 0x1D1313, 0x140F0F, 0x0B0909]),
    ("quartz", [0xF2EFED, 0xF6EADF, 0xE3DBC4, 0xB6AD96, 0x908E80, 0x656156, 0x45433C, 0x2A2822]),
    ("redstone", [0xE62008, 0xBD2008, 0x971607, 0x781101, 0x650B01, 0x520D06, 0x360803, 0x1D0502]),
    ("resin", [0xFFC354, 0xF69F3B, 0xF0852A, 0xEC7214, 0xDB5F10, 0xC7490A, 0xA53B11, 0x802A1A]),
];

/// A stack's armour trim (`minecraft:trim`: `material` and `pattern` ids) as indices into
/// `TRIM_PATTERNS` and `TRIM_PALETTES`; the darker palette when the trim's material is the
/// armour's own (iron on iron, as Bedrock and Java swap it).
pub(crate) fn armor_trim(st: &mod_api::ItemStack) -> Option<(u8, u8)> {
    let comps = st.components()?.as_nbt();
    let (_, tag) = comps.iter().find(|(k, _)| String::from_utf16_lossy(&k.0) == "minecraft:trim")?;
    let mod_api::Tag::Compound(c) = tag else { return None };
    let field = |name: &str| {
        c.iter().find_map(|(k, v)| match v {
            mod_api::Tag::String(s) if String::from_utf16_lossy(&k.0) == name => Some(s.to_string_lossy()),
            _ => None,
        })
    };
    let pattern = field("pattern")?;
    let material = field("material")?;
    let pattern = pattern.rsplit(':').next()?;
    let material = material.rsplit(':').next()?;
    let p = TRIM_PATTERNS.iter().position(|x| *x == pattern)?;
    let id = item_id(st);
    let own = match material {
        "iron" => id.contains("iron_"),
        "gold" => id.contains("golden_"),
        "diamond" => id.contains("diamond_"),
        "netherite" => id.contains("netherite_"),
        _ => false,
    };
    let darker = format!("{material}_darker");
    let m = TRIM_PALETTES.iter().position(|(n, _)| if own { *n == darker } else { *n == material })?;
    Some((p as u8, m as u8))
}

/// A potion, splash or lingering potion's Bedrock potion aux (`pack::bedrock_potion_id` of its
/// `minecraft:potion_contents` potion: a string, or `{potion: ...}`), which A&S's held potions
/// index their liquid texture with. 0 (water) when it has no or an unknown potion; None for
/// other items.
pub(crate) fn potion_aux(st: &mod_api::ItemStack) -> Option<f64> {
    if !matches!(item_id(st).as_str(), "minecraft:potion" | "minecraft:splash_potion" | "minecraft:lingering_potion") {
        return None;
    }
    let id = st.components().and_then(|c| {
        let comps = c.as_nbt();
        let (_, tag) = comps.iter().find(|(k, _)| String::from_utf16_lossy(&k.0) == "minecraft:potion_contents")?;
        match tag {
            mod_api::Tag::String(s) => Some(s.to_string_lossy()),
            mod_api::Tag::Compound(c) => c.iter().find_map(|(k, v)| match v {
                mod_api::Tag::String(s) if String::from_utf16_lossy(&k.0) == "potion" => Some(s.to_string_lossy()),
                _ => None,
            }),
            _ => None,
        }
    });
    Some(id.and_then(|id| crate::pack::bedrock_potion_id(&id)).unwrap_or(0) as f64)
}

/// Both of the local player's hands' `potion_aux`.
fn hand_potions(host: &dyn ClientHost) -> [Option<f64>; 2] {
    let Some(me) = host.local_player() else { return [None; 2] };
    let l = mod_api::LivingRef::new(me.entity());
    [Hand::Main, Hand::Off].map(|h| l.hand_item(host, h).as_ref().and_then(potion_aux))
}

/// A stack's `minecraft:dyed_color` (an int, or `{rgb: int}` in older saves).
fn dyed_color(st: &mod_api::ItemStack) -> Option<i32> {
    let comps = st.components()?.as_nbt();
    let (_, tag) = comps.iter().find(|(k, _)| String::from_utf16_lossy(&k.0) == "minecraft:dyed_color")?;
    match tag {
        mod_api::Tag::Int(v) => Some(*v),
        mod_api::Tag::Compound(c) => c.iter().find_map(|(k, v)| match v {
            mod_api::Tag::Int(v) if String::from_utf16_lossy(&k.0) == "rgb" => Some(*v),
            _ => None,
        }),
        _ => None,
    }
}

/// A biome as A&S asks about it (`q.entity_biome_has_any_identifier` / `_tags`).
pub(crate) struct Biome {
    /// Its Java id, and Bedrock's name for it where the two differ.
    ids: [String; 2],
    tags: Vec<&'static str>,
}

impl Biome {
    pub(crate) fn query(&self, name: &str, args: &[Value]) -> bool {
        if name.ends_with("identifier") {
            return args.iter().any(|a| matches!(a, Value::Str(s) if self.ids.iter().any(|id| **s == **id)));
        }
        let has = |a: &Value| matches!(a, Value::Str(s) if self.tags.iter().any(|t| **s == **t));
        if name.ends_with("all_tags") { !args.is_empty() && args.iter().all(has) } else { args.iter().any(has) }
    }
}

/// Bedrock's ids for the Java biomes it names differently (those A&S asks for).
fn bedrock_biome(id: &str) -> &str {
    match id {
        "minecraft:snowy_plains" => "minecraft:ice_plains",
        "minecraft:ice_spikes" => "minecraft:ice_plains_spikes",
        "minecraft:snowy_taiga" => "minecraft:cold_taiga",
        "minecraft:snowy_beach" => "minecraft:cold_beach",
        _ => id,
    }
}

/// The biome at the player's feet.
static BIOME: Mutex<Option<Arc<Biome>>> = Mutex::new(None);

fn update_biome(host: &dyn ClientHost, e: mod_api::EntityRef) {
    if let Some(b) = biome_at(host, e) {
        *BIOME.lock().unwrap() = Some(b);
    }
}

/// Whether rain falls on an entity (Java `Entity.isInRain`: at its feet or its head). Only the
/// server can tell.
pub(crate) fn rained_on(host: &dyn mod_api::Host, e: mod_api::EntityRef) -> bool {
    let Some(level) = e.level(host) else { return false };
    if level.is_raining(host) != Some(true) {
        return false;
    }
    let Some(p) = e.position(host) else { return false };
    let height = e.dimensions(host).map_or(1.8, |d| d[1] as f64);
    [p[1], p[1] + height].iter().any(|y| level.is_raining_at(host, [p[0].floor() as i32, y.floor() as i32, p[2].floor() as i32]) == Some(true))
}

/// The biome at an entity's feet; each biome's tags are worked out once.
pub(crate) fn biome_at(host: &dyn ClientHost, e: mod_api::EntityRef) -> Option<Arc<Biome>> {
    static KNOWN: Mutex<Option<std::collections::HashMap<String, Arc<Biome>>>> = Mutex::new(None);
    let p = e.position(host)?;
    let level = e.level(host).or_else(|| host.level(host.dimension()))?;
    let pos = [p[0].floor() as i32, p[1].floor() as i32, p[2].floor() as i32];
    let id = level.client_biome(host, pos)?;
    let mut known = KNOWN.lock().unwrap();
    let known = known.get_or_insert_with(Default::default);
    if let Some(b) = known.get(&id) {
        return Some(b.clone());
    }
    // Bedrock tag -> the Java biome tag that means it (else matched against the id's name).
    const TAGS: &[(&str, &str)] = &[
        ("nether", "minecraft:is_nether"),
        ("the_end", "minecraft:is_end"),
        ("overworld", "minecraft:is_overworld"),
        ("ocean", "minecraft:is_ocean"),
        ("deep_ocean", "minecraft:is_deep_ocean"),
        ("river", "minecraft:is_river"),
        ("beach", "minecraft:is_beach"),
        ("jungle", "minecraft:is_jungle"),
        ("mesa", "minecraft:is_badlands"),
        ("savanna", "minecraft:is_savanna"),
        ("taiga", "minecraft:is_taiga"),
        ("forest", "minecraft:is_forest"),
        ("mountains", "minecraft:is_mountain"),
        ("extreme_hills", "minecraft:is_hill"),
        ("hills", "minecraft:is_hill"),
    ];
    const NAMED: &[(&str, &[&str])] = &[
        ("desert", &["desert"]),
        ("plains", &["plains"]),
        ("swamp", &["swamp"]),
        ("mangrove_swamp", &["mangrove_swamp"]),
        ("deep_dark", &["deep_dark"]),
        ("lush_caves", &["lush_caves"]),
        ("dripstone_caves", &["dripstone_caves"]),
        ("mushroom_island", &["mushroom_fields"]),
        ("cherry_grove", &["cherry_grove"]),
        ("pale_garden", &["pale_garden"]),
        ("ice_plains", &["snowy_plains"]),
        ("frozen", &["frozen", "ice_spikes", "snowy_slopes", "jagged_peaks"]),
        ("cold", &["snowy", "frozen", "ice_spikes", "grove", "jagged_peaks"]),
        ("birch", &["birch"]),
        ("roofed", &["dark_forest"]),
        ("bamboo", &["bamboo"]),
        ("warped_forest", &["warped_forest"]),
        ("crimson_forest", &["crimson_forest"]),
        ("soulsand_valley", &["soul_sand_valley"]),
        ("basalt_deltas", &["basalt_deltas"]),
    ];
    let mut tags = Vec::new();
    for (bedrock, java) in TAGS {
        if level.biome_in_tag(host, &id, java).unwrap_or(false) {
            tags.push(*bedrock);
        }
    }
    let name = id.rsplit(':').next().unwrap_or(&id);
    for (bedrock, parts) in NAMED {
        if parts.iter().any(|p| name.contains(p)) {
            tags.push(*bedrock);
        }
    }
    debug(&format!("biome {id}: tags {tags:?}"));
    let b = Arc::new(Biome { ids: [bedrock_biome(&id).to_string(), id.clone()], tags });
    known.insert(id, b.clone());
    Some(b)
}

/// The tag bits of the block at `pos`, read from the world (0 for air or an unloaded block).
pub(crate) fn read_block_bits(host: &dyn ClientHost, level: mod_api::LevelRef, pos: [i32; 3]) -> u16 {
    let id = level.block(host, pos).map(|k| k.id(host)).unwrap_or_default();
    if id.is_empty() || id.ends_with(":air") || id.ends_with("cave_air") || id.ends_with("void_air") {
        return 0;
    }
    let solid = level
        .block_state(host, pos)
        .and_then(|st| level.block_shape(host, st, pos, mod_api::BlockShapeKind::Collision))
        .is_some_and(|v| !v.is_empty());
    let wet = level.fluid_state(host, pos).is_some_and(|f| !f.is_empty() && !id.ends_with("lava"));
    block_bits(&id, solid, wet)
}

fn snapshot_blocks(host: &dyn ClientHost, e: mod_api::EntityRef, p: [f64; 3]) {
    let Some(level) = e.level(host).or_else(|| host.level(host.dimension())) else { return };
    let c = [p[0].floor() as i32, p[1].floor() as i32, p[2].floor() as i32];
    // Refresh when the player enters another block, else every 0.1 s (6 frames at 60 FPS). It was
    // every 6th call, and both the hand and the third-person hooks call this: at high frame rates
    // it re-read the 175 blocks far more often than blocks change.
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let now = Instant::now();
    {
        let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
        let fresh = last.is_some_and(|l| now.duration_since(l).as_secs_f64() < 0.1);
        if fresh && BLOCKS.lock().unwrap().as_ref().is_some_and(|(old, _)| *old == c) {
            return;
        }
        *last = Some(now);
    }
    let w = 2 * BLOCKS_R + 1;
    let h = 2 * BLOCKS_UP + 1;
    let mut bits = Vec::with_capacity((w * w * h) as usize);
    for dy in -BLOCKS_UP..=BLOCKS_UP {
        for dz in -BLOCKS_R..=BLOCKS_R {
            for dx in -BLOCKS_R..=BLOCKS_R {
                let pos = [c[0] + dx, c[1] + dy, c[2] + dz];
                bits.push(read_block_bits(host, level, pos));
            }
        }
    }
    *BLOCKS.lock().unwrap() = Some((c, bits));
}

/// The tag bits of the block at `pos` (block coordinates), if it is in the snapshot.
fn blocks_at(pos: [i32; 3]) -> Option<u16> {
    let g = BLOCKS.lock().unwrap();
    let (c, bits) = g.as_ref()?;
    let (dx, dy, dz) = (pos[0] - c[0], pos[1] - c[1], pos[2] - c[2]);
    if dx.abs() > BLOCKS_R || dz.abs() > BLOCKS_R || dy.abs() > BLOCKS_UP {
        return None;
    }
    let w = 2 * BLOCKS_R + 1;
    bits.get((((dy + BLOCKS_UP) * w + (dz + BLOCKS_R)) * w + (dx + BLOCKS_R)) as usize).copied()
}

/// Whether a block lies right under the entity's feet: `on_ground` on another server, where
/// nothing answers it.
fn stands_on_block(host: &dyn ClientHost, e: mod_api::EntityRef) -> Option<bool> {
    let [x, y, z] = e.position(host)?;
    let level = e.level(host).or_else(|| host.level(host.dimension()))?;
    let r = 0.299;
    let boxes = level.collision_boxes(host, [x - r, y - 0.06, z - r, x + r, y + 0.01, z + r])?;
    Some(boxes.iter().any(|b| b[4] <= y + 0.01))
}

/// The local player's movement and state as A&S's queries see it, with the walk speed and
/// distance tracked across frames in `loaded`.
/// `held`: the local player's hand item ids, as `hands` gives them.
fn read_moves(host: &dyn ClientHost, loaded: &mut Loaded, t: f64, dt: f64, held: &[String; 2]) -> Moves {
    let me = host.local_player();
    let living = me.map(|p| mod_api::LivingRef::new(p.entity()));
    let mut mv = Moves { on_ground: true, health: 20.0, max_health: 20.0, armor_ids: [-2.0; 4], ..Moves::default() };
    if let (Some(me), Some(l)) = (me, living) {
        let e = me.entity();
        // Several of these calls answer only on the server, so its last tick fills in.
        let facts = mobs::local_facts(e.id(), me.uuid()).unwrap_or_default();
        mv.on_ground = e.on_ground(host).or(facts.on_ground).or_else(|| stands_on_block(host, e)).unwrap_or(true);
        mv.in_water = e.is_in_water(host).unwrap_or(false);
        mv.in_lava = e.is_in_lava(host).unwrap_or(false);
        mv.wet = mv.in_water
            || e.fluid_heights(host).is_some_and(|v| v.iter().any(|(f, h)| f.contains("water") && *h > 0.0));
        mv.climbing = l.is_climbing(host).unwrap_or(false);
        if let Some(v) = e.vehicle(host) {
            mv.ride_yaw = v.body_yaw(host).map(|y| y as f64).or_else(|| v.rotation(host).map(|r| r[0] as f64)).unwrap_or(0.0);
        }
        let pose = e.pose(host).map(|p| p.to_ascii_lowercase().replace('_', "")).unwrap_or_default();
        mv.swimming = pose == "swimming";
        mv.spinning = pose == "spinattack";
        {
            static LAST_POSE: Mutex<String> = Mutex::new(String::new());
            let mut last = LAST_POSE.lock().unwrap();
            if *last != pose {
                debug(&format!("pose {pose}"));
                *last = pose.clone();
            }
        }
        mv.sleeping = l.is_sleeping(host).unwrap_or(false);
        mv.bed_yaw = if mv.sleeping { l.bed_orientation(host).or(facts.bed) } else { None }.and_then(|d| match d {
            mod_api::Direction::South => Some(0.0),
            mod_api::Direction::West => Some(90.0),
            mod_api::Direction::North => Some(180.0),
            mod_api::Direction::East => Some(270.0),
            _ => None,
        });
        // Java keeps fall-flying in water until the player lands (`updateFallFlying` has no
        // water check); Bedrock, which A&S is made for, ends the glide on entering water.
        mv.gliding = l.is_gliding(host).unwrap_or(false) && !mv.in_water;
        if !held.iter().any(|id| id == "minecraft:fishing_rod") {
            ROD_CLICKS.lock().unwrap().0 = false;
        }
        mv.rod_cast = rod_cast(host, e, t);
        // `is_passenger` can be unanswered on the client while `vehicle` (which also names the
        // boat for `is_riding_any_entity_of_type`) is known, so either one means riding.
        let passenger = e.is_passenger(host);
        let vehicle = e.vehicle(host);
        let has_vehicle = vehicle.is_some();
        // Its mount trots or gallops with it (`q.has_rider`).
        if let Some(v) = vehicle {
            mobs::note_rider(v.id(), e.id(), "minecraft:player");
        }
        mv.riding = passenger.unwrap_or(false) || has_vehicle;
        {
            static LAST_RIDE: Mutex<Option<(Option<bool>, bool)>> = Mutex::new(None);
            let mut last = LAST_RIDE.lock().unwrap();
            if *last != Some((passenger, has_vehicle)) {
                debug(&format!("riding: is_passenger {passenger:?} vehicle {has_vehicle}"));
                *last = Some((passenger, has_vehicle));
            }
        }
        mv.sneaking = e.is_crouching(host).unwrap_or(false);
        mv.sprinting = e.is_sprinting(host).unwrap_or(false);
        mv.blocking = l.is_blocking(host).unwrap_or(false);
        mv.spectator = e.spectator(host).unwrap_or(facts.spectator);
        mv.health = l.health(host).unwrap_or(20.0) as f64;
        {
            // (last health, direction, time of the last hit, time last read)
            static HURT: Mutex<(f64, f64, f64, f64)> = Mutex::new((-1.0, 0.0, -10.0, -10.0));
            let mut h = HURT.lock().unwrap();
            // After a gap (another world was loaded) lower health is not a hit.
            if t - h.3 > 1.0 {
                h.0 = -1.0;
            }
            h.3 = t;
            if h.0 >= 0.0 && mv.health < h.0 - 1e-3 && mv.health > 0.0 {
                h.1 = if h.1 < 0.0 { 1.0 } else { -1.0 };
                h.2 = t;
                debug(&format!("hurt: health {:.1} -> {:.1}, direction {}", h.0, mv.health, h.1));
            }
            h.0 = mv.health;
            mv.hurt_dir = h.1;
            mv.hurt_ticks = (10.0 - (t - h.2) * 20.0).max(0.0);
        }
        mv.on_fire = e.is_on_fire(host).unwrap_or(false);
        mv.camera = host.camera().map(|c| c.position);
        mv.has_cape = host.player_skin(e).is_some_and(|s| s.cape.is_some());
        mv.shaking = e.ticks_frozen(host).unwrap_or(facts.ticks_frozen) >= 140;
        mv.scale = l.attribute_value(host, "minecraft:scale").unwrap_or(1.0);
        mv.invulnerable = e.damage_cooldown_time(host).unwrap_or(facts.damage_cooldown) as f64;
        {
            // Death ticks count from the frame health first reads 0.
            static DIED: Mutex<Option<f64>> = Mutex::new(None);
            let mut died = DIED.lock().unwrap();
            let dead = l.health(host).is_some_and(|h| h <= 0.0);
            *died = if dead { Some(died.unwrap_or(t)) } else { None };
            mv.death_ticks = died.map_or(0.0, |d| (t - d) * 20.0);
        }
        if let Some(main) = l.equipment(host, mod_api::EquipmentSlot::MainHand) {
            let group = item_id(&main);
            let left = match me.item_cooldowns(host) {
                Some(c) => c.into_iter().find(|c| c.group == group).map(|c| (c.ticks_left, me.item_cooldown_percent(host, &group).unwrap_or(0.0))),
                None => facts.cooldowns.iter().find(|c| c.0 == group).map(|c| (c.1, c.2)),
            };
            if let Some((ticks, pct)) = left {
                let pct = pct as f64;
                let secs = ticks as f64 / 20.0;
                mv.cooldown = [secs, if pct > 0.0 { secs / pct } else { secs }];
            }
        }
        update_biome(host, e);
        mv.in_rain = facts.in_rain;
        if let Some(p) = e.position(host) {
            snapshot_blocks(host, e, [p[0], p[1], p[2]]);
        }
        mv.crawling = mv.swimming && !mv.in_water;
        mv.jumping = l.is_jumping(host).unwrap_or(false);
        // `is_invisible` answers only on the server; the client has its own player's effects.
        mv.invisible = e.is_invisible(host).unwrap_or_else(|| {
            mod_api::LivingRef::new(e).effects(host).unwrap_or_default().iter().any(|f| f.id.id(host).to_string() == "minecraft:invisibility")
        });
        mv.under_water = e.is_under_water(host).unwrap_or(false);
        use mod_api::EquipmentSlot as Slot;
        for (i, s) in [Slot::Head, Slot::Chest, Slot::Legs, Slot::Feet].into_iter().enumerate() {
            let st = l.equipment(host, s);
            mv.armor_ids[i] = st.as_ref().map_or(-2.0, |st| armor_texture_type(&item_id(st)));
            mv.armor_damage[i] = st.as_ref().map_or(0.0, |st| st.damage() as f64);
            mv.armor_glint[i] = st.as_ref().is_some_and(has_foil);
            mv.armor_trim[i] = st.as_ref().and_then(armor_trim);
            mv.armor_color[i] = st.as_ref().and_then(|st| {
                let rgb = dyed_color(st).or_else(|| item_id(st).contains("leather_").then_some(0xA06540))?;
                Some([((rgb >> 16) & 255) as f64 / 255.0, ((rgb >> 8) & 255) as f64 / 255.0, (rgb & 255) as f64 / 255.0])
            });
        }
        mv.armor = mv.armor_ids.iter().filter(|&&x| x != -2.0).count() as u8;
        if let Some(r) = e.rotation(host) {
            mv.rotation = [r[0] as f64, r[1] as f64];
            // Turn speed from the last frame's yaw, smoothed a little.
            static YAW: Mutex<(f64, f64)> = Mutex::new((f64::NAN, 0.0));
            let mut y = YAW.lock().unwrap();
            if y.0.is_finite() && dt > 0.0 {
                let d = (mv.rotation[0] - y.0 + 540.0).rem_euclid(360.0) - 180.0;
                y.1 += (d / dt - y.1) * (dt * 15.0).min(1.0);
            }
            y.0 = mv.rotation[0];
            mv.yaw_speed = y.1;
        }
        if let Some(c) = host.clock() {
            // Java's day time is 0 at sunrise; Bedrock's time of day is 0 at midnight.
            mv.time_of_day = ((c.day_time + 6000).rem_euclid(24000)) as f64 / 24000.0;
            mv.moon_phase = (c.day_time.div_euclid(24000).rem_euclid(8)) as f64;
        }
        mv.max_health = l.max_health(host).unwrap_or(20.0) as f64;
        // Speeds from the position, which only changes on game ticks (20 Hz): measure each
        // tick's step over the time since the previous step, hold that speed between ticks
        // and advance the distance walked every frame from it, so animations driven by
        // these move smoothly instead of stepping.
        if let Some(pos) = e.position(host) {
            mv.position = pos;
            match loaded.last_pos {
                Some(last) if last != pos => {
                    let (dx, dy, dz) = (pos[0] - last[0], pos[1] - last[1], pos[2] - last[2]);
                    let span = (t - loaded.last_step).clamp(0.04, 0.25);
                    let h = (dx * dx + dz * dz).sqrt();
                    // Teleports and respawns are not walking.
                    if h < 2.0 && dy.abs() < 4.0 {
                        loaded.step_speed = [h / span, dy / span];
                        if h > 1e-4 {
                            loaded.step_dir = [dx / h, dz / h];
                        }
                    }
                    loaded.last_step = t;
                    loaded.last_pos = Some(pos);
                }
                Some(_) if t - loaded.last_step > 0.12 => loaded.step_speed = [0.0, 0.0],
                Some(_) => {}
                None => {
                    loaded.last_pos = Some(pos);
                    loaded.last_step = t;
                }
            }
            let k = (dt * 10.0).min(1.0);
            loaded.ground_speed += (loaded.step_speed[0] - loaded.ground_speed) * k;
            loaded.vertical_speed += (loaded.step_speed[1] - loaded.vertical_speed) * k;
            // Java's limb swing: 4 x blocks per tick, capped at 1.
            let target = (loaded.ground_speed / 20.0 * 4.0).min(1.0);
            loaded.move_speed += (target - loaded.move_speed) * k;
            loaded.walk += loaded.ground_speed * dt;
        }
        mv.ground_speed = loaded.ground_speed;
        if mv.ground_speed > 0.05 {
            mv.move_dir = loaded.step_dir;
        }
        // On the ground Java still pulls the player down by gravity each tick (-1.6 blocks/s).
        mv.vertical_speed = if mv.on_ground && loaded.vertical_speed.abs() < 0.5 { 0.0 } else { loaded.vertical_speed };
        mv.move_speed = if loaded.move_speed < 0.01 { 0.0 } else { loaded.move_speed };
        mv.walk_distance = loaded.walk;
        // `used_item_hand` is the only use reader a client has (`item_use_remaining` is
        // server-side and reads None here).
        let using = l.used_item_hand(host);
        for (i, hand) in [Hand::Main, Hand::Off].into_iter().enumerate() {
            if using == Some(hand) {
                loaded.use_start[i].get_or_insert(t);
            } else {
                loaded.use_start[i] = None;
            }
        }
        // Seconds in use; the queries turn it into Bedrock's ticks-left count (`use_left`).
        mv.use_main = loaded.use_start[0].map(|s| (t - s).max(0.001)).unwrap_or(0.0);
        mv.use_off = loaded.use_start[1].map(|s| (t - s).max(0.001)).unwrap_or(0.0);
    }
    mv
}

/// Runs A&S's player entity and both held items for one view and draws them, model pixels
/// mapped through `base`. None while the player entity is still being set up.
/// A&S's own sound events its animations reached (`oreville_ans:cuagqk_2d`), with where the
/// entity was (None: the local player, played at the listener), played on the next client tick.
/// A&S's sound event -> its `category` (player, neutral, hostile, block, weather).
static SOUND_CATS: std::sync::OnceLock<std::collections::HashMap<String, String>> = std::sync::OnceLock::new();

static SOUNDS: std::sync::Mutex<Vec<(String, Option<[f64; 3]>)>> = std::sync::Mutex::new(Vec::new());

/// Queues the sounds `r`'s animations reached since the last call (particles are dropped:
/// A&S's are Bedrock particle files with no Java counterpart yet).
pub(crate) fn queue_sounds(r: &mut Runner, at: Option<[f64; 3]>) {
    let fired = r.take_fired();
    if fired.is_empty() {
        return;
    }
    let mute = env_set("ANS_MUTE");
    let mut q = SOUNDS.lock().unwrap();
    for f in fired {
        if !f.sound {
            continue;
        }
        // Bedrock's vanilla events (`mob.pig.say`) are Java's server's own sounds already.
        if !mute && f.id.starts_with("oreville_ans:") && q.len() < 64 {
            q.push((f.id, at));
        }
    }
}

/// Plays the queued sounds; the same event twice in one tick (the first and third person views
/// both run the player) plays once.
fn play_sounds(host: &dyn ClientHost) {
    let q = std::mem::take(&mut *SOUNDS.lock().unwrap());
    let mut seen: Vec<&(String, Option<[f64; 3]>)> = Vec::new();
    for e in &q {
        if seen.iter().any(|s| s.0 == e.0 && s.1.is_none() == e.1.is_none()) {
            continue;
        }
        seen.push(e);
        let id = format!("actions_and_stuff:{}", e.0.to_ascii_lowercase().replace(':', "."));
        use mod_api::SoundSource as S;
        let source = match SOUND_CATS.get().and_then(|m| m.get(&e.0)).map(String::as_str) {
            Some("hostile") => S::Hostile,
            Some("block") => S::Blocks,
            Some("weather") => S::Weather,
            Some("player") => S::Players,
            Some(_) => S::Neutral,
            None if e.1.is_none() => S::Players,
            None => S::Neutral,
        };
        let play = match e.1 {
            Some(p) => mod_api::SoundPlay::at(&id, source, p),
            None => {
                let mut s = mod_api::SoundPlay::ui(&id);
                s.source = source;
                s
            }
        };
        let r = host.play_local_sound(&play, 0);
        static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if LOGGED.fetch_add(1, Ordering::Relaxed) < 30 {
            debug(&format!("sound {id} at {:?}: {}", e.1, if r.is_some() { "queued" } else { "refused" }));
        }
    }
}

fn run_view(
    loaded: &Loaded,
    view: &mut View,
    game: &mut GameState,
    ids: &[String; 2],
    enchanted: &[bool; 2],
    attack_time: f64,
    d: &mut dyn mod_api::BlockEntityDrawContext,
    base: &geo::Mat4,
    dt: f64,
) -> Option<Vec<String>> {
    let pack = loaded.pack.clone();
    let Some(mut player) = view.player.take() else {
        view.player = Runner::for_entity(pack.clone(), "minecraft:player");
        if let Some(p) = view.player.as_mut() {
            p.set_var("is_first_person", if game.first_person { 1.0 } else { 0.0 });
        }
        return None;
    };
    const SLOTS: [&str; 2] = ["main_hand", "off_hand"];
    // Each held item's attachable: its `parent_setup` tells the player entity to show its
    // custom hand pose (`v.oreville_mainhand_visible`, `_offhand_visible`, ...). The player's
    // `pre_animation` decays those every frame, so this runs before it.
    for i in 0..2 {
        if ids[i].is_empty() {
            view.items[i] = None;
            continue;
        }
        if view.items[i].as_ref().map(|(id, _)| id != &ids[i]).unwrap_or(true) {
            // A&S's armour attachables are its worn models, bound to the body (offscreen in
            // first person, not in the hand). In the main hand the player itself draws the
            // held piece (`v.apeeop`, controller ryfpdk). Bedrock's off hand can't hold armour,
            // so A&S has no pose for it there: `View::mirror` draws the main hand's, reflected.
            let worn = is_worn_armor(&ids[i]);
            let def = match (worn, i) {
                (true, _) => None,
                // A&S names its held map `minecraft:filled_map.item` (third person only; the
                // game draws the first-person map).
                _ => pack
                    .attachables
                    .get(&ids[i])
                    .or_else(|| pack.attachables.get(&format!("{}.item", ids[i])))
                    .cloned()
                    .or_else(|| sprite_def(loaded, &ids[i])),
            };
            view.items[i] = def.map(|def| (ids[i].clone(), Runner::new(pack.clone(), def)));
        }
        if let Some((_, r)) = view.items[i].as_mut() {
            game.slot = SLOTS[i];
            game.attached = true;
            r.eval_setup(player.vars_mut(), game);
            game.attached = false;
            r.set_var("is_enchanted", Value::Num(if enchanted[i] { 1.0 } else { 0.0 }));
        }
    }
    // Worn armour: Bedrock runs each worn piece's attachable on the wearer (A&S's
    // `minecraft:<piece>.player`, its 3D worn model), as it does a held item's.
    const ARMOR_SLOTS: [&str; 4] = ["head", "chest", "legs", "feet"];
    for s in 0..4 {
        let want = if game.mv.invisible { None } else { worn_armor_attachable(s, game.mv.armor_ids[s], true) };
        let Some(id) = want else {
            view.armor[s] = None;
            continue;
        };
        if view.armor[s].as_ref().map(|(have, _)| have != &id).unwrap_or(true) {
            view.armor[s] = pack.attachables.get(&id).cloned().map(|def| (id.clone(), Runner::new(pack.clone(), def)));
        }
        if let Some((_, r)) = view.armor[s].as_mut() {
            game.slot = ARMOR_SLOTS[s];
            game.attached = true;
            r.eval_setup(player.vars_mut(), game);
            game.attached = false;
            set_worn_vars(r, s, &game.mv);
        }
    }
    game.slot = "main_hand";
    // Bedrock's engine feeds `variable.attack_time` (0..1 across a swing), which A&S's attack
    // animations key off.
    player.set_var("attack_time", attack_time);
    player.set_var("variable.attack_time", attack_time);
    let t_engine = std::time::Instant::now();
    // A&S's player copies the held item's aux into `v.ggcegi` from Bedrock's UI (`t.aux_data`,
    // which the mod never sets); its potions read it from there. The main hand's, as Bedrock.
    player.set_var("ggcegi", game.potion[0].unwrap_or(0.0));
    let pose = player.frame(game, dt);
    queue_sounds(&mut player, None);
    add_time(4, t_engine);
    // Third person, every 600th frame: the head's pose and A&S's own body-turn state.
    static HEAD_LOG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if !game.first_person && HEAD_LOG.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 600 == 1 {
        let h = pose.bones.get("head").map(|t| t.rotation).unwrap_or_default();
        debug(&format!("third person head bone r[{:.1}, {:.1}, {:.1}] igbugh {:?} nthjcy {:?} body {:.1} head {:?}", h[0], h[1], h[2],
            player.var("igbugh"), player.var("nthjcy"), game.body_yaw, game.head));
    }
    player.hurt = game.mv.hurt_ticks > 0.0;
    let t_engine = std::time::Instant::now();
    let draws = player.render(game);
    add_time(4, t_engine);
    // The text report only on frames that log it (formatting it every frame cost); the key of
    // what was drawn, controllers and geometries, every frame.
    let want = REPORT_WANT.load(Ordering::Relaxed);
    let mut report = Vec::new();
    let mut key: u64 = 0;
    let mut note = |c: &str, g: &str| {
        use std::hash::{Hash, Hasher};
        let mut h = crate::molang::FxHasher::default();
        (c, g).hash(&mut h);
        key = key.rotate_left(7) ^ h.finish();
    };
    // Each item bone's posed matrix and default pivot (model px).
    let mut item_bones: [Option<(geo::Mat4, [f32; 3])>; 2] = [None, None];
    // The posed body bone, which a worn elytra's own `body` bone follows.
    let mut body_bone: Option<geo::Mat4> = None;
    // The posed humanoid (its geometry and bone matrices), which worn armour hangs off.
    let mut rig = None;
    for dr in &draws {
        // A&S's player draws its own boat paddles while in a boat (controller vxoiti); Java's
        // boat already draws its paddles, so the boat stays vanilla.
        if dr.controller == "controller.render.oreville_ans.vxoiti" {
            continue;
        }
        // A slim skin wears Bedrock's slim humanoid (3 px arms), as Bedrock swaps it in.
        let id = if SLIM.load(Ordering::Relaxed) && dr.geometry == "geometry.humanoid.custom" { "geometry.humanoid.customSlim" } else { dr.geometry.as_str() };
        let Some(geo) = pack.geometries.get(id).or_else(|| pack.geometries.get(&dr.geometry)).cloned() else { continue };
        if body_bone.is_none() {
            if let Some(&b) = geo.by_key.get("body") {
                let mats = geo.bone_matrices(&pose);
                body_bone = Some(mats[b]);
                rig = Some((geo.clone(), mats));
            }
        }
        for (i, bone) in ["rightitem", "leftitem"].into_iter().enumerate() {
            if item_bones[i].is_none() {
                if let Some(&b) = geo.by_key.get(bone) {
                    item_bones[i] = Some((geo.bone_matrices(&pose)[b], geo.bones[b].pivot));
                }
            }
        }
        // A held armour piece is the player's own draw (controller ryfpdk): it takes the main
        // hand's glint.
        let glint = enchanted[0] && is_held_armor_draw(dr);
        // An invisible player's own arms are not drawn, what they hold is (Java).
        if game.first_person && game.mv.invisible && !is_held_armor_draw(dr) {
            continue;
        }
        let (n, refused, spr) = draw_model(&mut *d, loaded, &geo, &pose, dr, &|p| base.point(p), glint);
        note(&dr.controller, &dr.geometry);
        if want {
            report.push(format!("{} {}: drawn {n} refused {refused} {spr}", dr.controller, dr.geometry));
        }
    }
    // Worn armour: Bedrock's game draws it, not A&S, on the player's posed bones.
    if !game.first_person && !game.mv.invisible {
        // Pieces drawn as A&S's 3D worn models (below) are left out here.
        let mut flat = game.mv;
        for s in 0..4 {
            if view.armor[s].is_some() {
                flat.armor_ids[s] = -2.0;
            }
        }
        let (n, refused) = draw_armor(&mut *d, loaded, &flat, &pose, base, None);
        if want && n + refused > 0 {
            report.push(format!("armour: drawn {n} refused {refused}"));
        }
    }
    // The items read the player's variables (`c.owning_entity -> v.x`) while they run.
    game.owner = std::mem::take(player.vars_mut());
    for i in 0..2 {
        let Some((bone_m, pv)) = item_bones[i] else { continue };
        let Some((_, r)) = view.items[i].as_mut() else { continue };
        game.slot = SLOTS[i];
        game.attached = true;
        let t_engine = std::time::Instant::now();
        let mut ipose = r.frame(game, dt);
        // The potion's liquid texture (`Array.ncyhyp[v.ggcegi]`). A&S's scripts zero it in the
        // off hand (Bedrock's UI aux is the main hand's only); the mod knows both.
        if let Some(a) = game.potion[i] {
            r.set_var("ggcegi", a);
        }
        queue_sounds(r, None);
        let mut idraws = r.render(game);
        add_time(4, t_engine);
        game.attached = false;
        // An attachable that lists no render controller draws its default geometry. (One whose
        // controllers' conditions all fail draws nothing: Bedrock's own
        // `controller.render.default` is answered by the engine.)
        if idraws.is_empty() && r.def().render_controllers.is_empty() {
            let def = r.def().clone();
            if let Some(g) = def.geometry.get("default") {
                idraws.push(runner::Draw {
                    controller: "default".into(),
                    geometry: g.clone(),
                    textures: def.textures.get("default").cloned().into_iter().collect(),
                    named_textures: def.textures.get("default").map(|p| ("default".to_string(), p.clone())).into_iter().collect(),
                    materials: def.materials.get("default").map(|m| ("*".to_string(), m.clone())).into_iter().collect(),
                    hidden: Vec::new(),
                    overlay: None,
                    hurt: None,
                    color: None,
                    uv_anim: None,
                    full_bright: false,
                    light_mult: 1.0,
                });
            }
        }
        for dr in &idraws {
            let Some(geo) = pack.geometries.get(&dr.geometry).cloned() else { continue };
            // Bedrock binding: the bound bone hangs off the item bone. Checked against A&S's
            // models with engine/src/bin/fpcheck: when the bound bone is the model's root (the
            // mace, the trident) its origin sits at the item bone's pivot measured from the 24 px
            // line; when it sits under a root bone (totem, swords, torch, bow) it sits at the
            // pivot itself.
            let top = geo.bones.iter().find(|b| b.binding.is_some()).map(|b| b.parent.is_none()).unwrap_or(true);
            let anchor = if top { [pv[0], pv[1] - 24.0, pv[2]] } else { pv };
            let item_root = bone_m.mul(&geo::Mat4::translate(anchor));
            let item_tf = base.mul(&item_root);
            // The item's `relative_to` rotations are in the wearer's frame.
            ipose.entity_root = Some(item_root);
            // Its `q.bone_orientation_trs` answers there too, next frame (the torch's flame
            // turns to the camera from it).
            r.set_entity_root(Some(item_root));
            let (drawn, refused, spr) = draw_model(&mut *d, loaded, &geo, &ipose, dr, &|p| item_tf.point(p), enchanted[i]);
            note(&dr.controller, &dr.geometry);
            if want {
                report.push(format!("item[{i}] {} {}: drawn {drawn} refused {refused} {spr}", dr.controller, dr.geometry));
            }
        }
    }
    // Off-hand armour: Bedrock's off hand can't hold armour, so A&S poses it only in the main
    // hand (the player's own held-armour draw). A second player runs as if the piece were in
    // its main hand, and its held-armour draw (plus, in first person, the arm holding it) is
    // drawn reflected across the body into the left hand, as Java mirrors its off hand.
    if is_worn_armor(&ids[1]) && !game.mv.invisible {
        if view.mirror.is_none() {
            view.mirror = Runner::for_entity(pack.clone(), "minecraft:player");
            if let Some(m) = view.mirror.as_mut() {
                m.set_var("is_first_person", if game.first_person { 1.0 } else { 0.0 });
            }
        }
        if let Some(m) = view.mirror.as_mut() {
            let swap = |g: &mut GameState| {
                std::mem::swap(&mut g.held, &mut g.off);
                g.arm_height.swap(0, 1);
                g.charged.swap(0, 1);
            };
            swap(game);
            let main_item = std::mem::take(&mut game.off);
            // It is the player itself running, not an item: no owner to read.
            let owner = std::mem::take(&mut game.owner);
            game.slot = "main_hand";
            m.set_var("attack_time", 0.0);
            m.set_var("variable.attack_time", 0.0);
            m.hurt = game.mv.hurt_ticks > 0.0;
            let t_engine = std::time::Instant::now();
            let mpose = m.frame(game, dt);
            let mdraws = m.render(game);
            add_time(4, t_engine);
            game.owner = owner;
            game.off = main_item;
            swap(game);
            let mirrored = |p: [f32; 3]| base.point([-p[0], p[1], p[2]]);
            MIRROR_FACES.store(true, Ordering::Relaxed);
            for dr in &mdraws {
                let arm = game.first_person && dr.controller == "controller.render.player.first_person";
                if !arm && !is_held_armor_draw(dr) {
                    continue;
                }
                let id = if SLIM.load(Ordering::Relaxed) && dr.geometry == "geometry.humanoid.custom" { "geometry.humanoid.customSlim" } else { dr.geometry.as_str() };
                let Some(geo) = pack.geometries.get(id).or_else(|| pack.geometries.get(&dr.geometry)).cloned() else { continue };
                let glint = enchanted[1] && !arm;
                let (drawn, refused, spr) = draw_model(&mut *d, loaded, &geo, &mpose, dr, &mirrored, glint);
                note(&dr.controller, &dr.geometry);
                if want {
                    report.push(format!("off-hand mirror {} {}: drawn {drawn} refused {refused} {spr}", dr.controller, dr.geometry));
                }
            }
            MIRROR_FACES.store(false, Ordering::Relaxed);
        }
    } else {
        view.mirror = None;
    }
    // Worn armour as A&S's 3D models (`draw_worn_piece`). In first person only the arms' parts
    // are drawn, as Bedrock shows a chestplate's sleeve on the first-person arm.
    if let Some((pgeo, pmats)) = rig.as_ref() {
        for s in 0..4 {
            let Some((_, r)) = view.armor[s].as_mut() else { continue };
            game.slot = ARMOR_SLOTS[s];
            game.attached = true;
            let t_engine = std::time::Instant::now();
            let apose = r.frame(game, dt);
            let adraws = r.render(game);
            add_time(4, t_engine);
            game.attached = false;
            draw_worn_piece(&mut *d, loaded, s, &game.mv, &apose, &adraws, pgeo, pmats, base, game.first_person, &mut |key, dr, drawn, refused, spr| {
                note(&dr.controller, &dr.geometry);
                if want {
                    report.push(format!("armour[{s}] {key} {} {} {}: drawn {drawn} refused {refused} {spr}", dr.controller, dr.geometry, dr.textures.first().map_or("", |t| t.as_str())));
                }
            });
        }
        game.slot = "main_hand";
    }
    // A worn elytra (armour texture type 5 in the chest slot): Bedrock's game runs its
    // attachable on the wearer, its `body` bone following the wearer's body. A&S's
    // (`minecraft:elytra`) poses the wings with vanilla's `animation.elytra.*` (standing,
    // sneaking, sleeping; `tools/vanilla/animations/elytra.json`) and its own gliding spread, on
    // vanilla's `geometry.elytra` (`tools/vanilla/models/elytra.json`), neither of which it ships.
    let wings = !game.first_person && !game.mv.invisible && game.mv.armor_ids[1] == 5.0;
    if !wings {
        view.elytra = None;
    } else if let Some(body_m) = body_bone {
        if view.elytra.is_none() {
            view.elytra = pack.attachables.get("minecraft:elytra").cloned().map(|def| Runner::new(pack.clone(), def));
        }
        if let Some(r) = view.elytra.as_mut() {
            game.slot = "chest";
            game.attached = true;
            let t_engine = std::time::Instant::now();
            let epose = r.frame(game, dt);
            let edraws = r.render(game);
            add_time(4, t_engine);
            game.attached = false;
            let tf = base.mul(&body_m);
            for dr in &edraws {
                let Some(geo) = pack.geometries.get(&dr.geometry).cloned() else { continue };
                // An enchanted elytra glints, as Java's wings layer does (no trims on elytra).
                let (drawn, refused, spr) = draw_model(&mut *d, loaded, &geo, &epose, dr, &|p| tf.point(p), game.mv.armor_glint[1]);
                note(&dr.controller, &dr.geometry);
                if want {
                    report.push(format!("elytra {} {}: drawn {drawn} refused {refused} {spr}", dr.controller, dr.geometry));
                }
            }
        }
    }
    game.slot = "main_hand";
    *player.vars_mut() = std::mem::take(&mut game.owner);
    view.player = Some(player);
    DRAWN_KEY.store(key, Ordering::Relaxed);
    if draws.is_empty() {
        return None;
    }
    Some(report)
}

/// Per player (entity id): the age in ticks at which its glide began.
static GLIDE_START: Mutex<Option<std::collections::HashMap<u32, f32>>> = Mutex::new(None);

/// The body's turn for the draw context (feet, turned with the body; +z ahead, +x left, in
/// blocks), as Java's `AvatarRenderer.setupRotations` turns the player: a bed lays it on its
/// back; Riptide lays the body
/// along the look and spins it; on elytra it tips forward by `ramp * (90 + pitch)` (Java's
/// `-90 - xRot` about its own x, seen from this frame turned half round), ramping in over the
/// first 10 ticks (`clamp(ticks^2 / 100)`), and rolls by the angle between the look and the way
/// it flies. Bedrock's engine does the same, so A&S leaves it out (its own copy, animation
/// `ruaicv`, is declared on the player but never played). `scale`: the model's own scale/turn.
pub(crate) fn player_base(scale: geo::Mat4, mv: &Moves, id: u32, age: f32, pitch: f32, body_yaw: f32) -> geo::Mat4 {
    if mv.sleeping {
        // In a bed: on the back, head towards the pillow. The player stands at the pillow
        // while asleep, so the feet move back by the standing eye height less 0.1, as Java's
        // `LivingEntityRenderer` does. The frame is turned with the body, the bed isn't.
        let (turn, back) = match mv.bed_yaw {
            Some(bed) => (body_yaw - bed, 1.62 - 0.1),
            None => (0.0, 0.0),
        };
        return geo::Mat4::euler_zyx([0.0, turn, 0.0])
            .mul(&geo::Mat4::translate([0.0, 0.0, -back]))
            .mul(&geo::Mat4::euler_zyx([90.0, 0.0, 0.0]))
            .mul(&geo::Mat4::euler_zyx([0.0, 180.0, 0.0]))
            .mul(&scale);
    }
    if mv.spinning {
        // Riptide: Java lays the body along the look direction and spins it about its
        // length (`LivingEntityRenderer.setupRotations`, 75 degrees a tick).
        return geo::Mat4::translate([0.0, 0.3, 0.0])
            .mul(&geo::Mat4::euler_zyx([90.0 + pitch, 0.0, 0.0]))
            .mul(&geo::Mat4::euler_zyx([0.0, age * 75.0, 0.0]))
            .mul(&geo::Mat4::translate([0.0, -0.7, 0.0]))
            .mul(&scale);
    }
    let mut starts = GLIDE_START.lock().unwrap_or_else(|p| p.into_inner());
    let starts = starts.get_or_insert_with(std::collections::HashMap::new);
    if !mv.gliding {
        starts.remove(&id);
        return scale;
    }
    let start = *starts.entry(id).or_insert(age);
    let ticks = (age - start).max(0.0);
    let ramp = (ticks * ticks / 100.0).clamp(0.0, 1.0);
    // Java's `flyingYRot`: signum(move x view) * acos(|move . view|), both horizontal.
    let yaw = mv.rotation[0].to_radians();
    let (vx, vz) = (-yaw.sin(), yaw.cos());
    let [mx, mz] = mv.move_dir;
    let roll = if mv.ground_speed > 0.05 && mx * mx + mz * mz > 0.0 {
        let dot = (mx * vx + mz * vz) / (mx * mx + mz * mz).sqrt();
        let cross = mx * vz - mz * vx;
        (cross.signum() * dot.abs().min(1.0).acos()).to_degrees() as f32
    } else {
        0.0
    };
    geo::Mat4::euler_zyx([ramp * (90.0 + pitch), 0.0, 0.0])
        .mul(&geo::Mat4::euler_zyx([0.0, roll, 0.0]))
        .mul(&scale)
}

/// Whether `run_view` builds its text report this frame.
static REPORT_WANT: AtomicBool = AtomicBool::new(true);
/// What the last `run_view` drew (a hash of its controllers and geometries).
static DRAWN_KEY: AtomicU64 = AtomicU64::new(0);

/// A worn armour piece (helmet, chestplate, leggings, boots), which A&S holds with the
/// player's own held-armour draw rather than an attachable.
fn is_worn_armor(id: &str) -> bool {
    id.ends_with("_helmet") || id.ends_with("_chestplate") || id.ends_with("_leggings") || id.ends_with("_boots")
}

/// The player's held-armour draw (A&S's `controller.render.oreville_ans.ryfpdk`, shown while
/// `v.apeeop`: an armour piece in the main hand).
fn is_held_armor_draw(dr: &runner::Draw) -> bool {
    dr.controller == "controller.render.oreville_ans.ryfpdk"
}

/// An item A&S has no attachable for (the fishing rod, maps, new items): Bedrock draws its
/// flat sprite in the hand. Uses A&S's wooden shovel attachable (posed by its generic
/// held-item animations) drawing a flat plate of the item's own Java texture, when the bundle
/// has that texture's mask.
fn sprite_def(loaded: &Loaded, id: &str) -> Option<Arc<crate::pack::EntityDef>> {
    let tex = format!("textures/items/{}", id.strip_prefix("minecraft:")?);
    if !loaded.masks.contains_key(&tex) {
        return None;
    }
    let mut def = (**loaded.pack.attachables.get("minecraft:wooden_shovel")?).clone();
    def.identifier = id.to_string();
    // A&S 1.13 draws a tool from its plain item texture with the `rcvngv` geometry and texture
    // (a flat plate) unless the 3D-tools setting picks its model.
    def.textures.insert("rcvngv".into(), tex);
    Some(Arc::new(def))
}

/// Moves the queries a view's runners asked without an answer into `into`, with their counts.
fn drain_unknown(view: &mut View, into: &mut std::collections::BTreeMap<String, u64>) {
    let runners = view
        .player
        .iter_mut()
        .chain(view.items.iter_mut().flatten().map(|(_, r)| r))
        .chain(view.armor.iter_mut().flatten().map(|(_, r)| r))
        .chain(view.elytra.iter_mut())
        .chain(view.mirror.iter_mut());
    for r in runners {
        for (k, n) in std::mem::take(&mut r.unknown_queries) {
            *into.entry(k).or_default() += n;
        }
    }
}

/// Writes the unanswered queries seen so far, most asked first, to the debug log.
fn log_unknown(unknown: &std::collections::BTreeMap<String, u64>) {
    let mut v: Vec<_> = unknown.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    let list: Vec<String> = v.iter().map(|(k, n)| format!("{k} {n}")).collect();
    debug(&format!("unanswered queries ({}): {}", list.len(), list.join(", ")));
}

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
        r.register_key_mapping(
            KeyRegistration::new("tune", "key.keyboard.f9")
                .label("Actions & Stuff tuning")
                .context(KeyConflictContext::InGame),
        );
    }

    fn register_client_commands(&self, _host: &mut dyn ClientHost, event: &mut RegisterClientCommandsEvent<'_>) {
        event.commands.push(mod_api::Command::new("ansmenu"));
    }

    fn command(&self, host: &mut dyn ClientHost, event: &mut CommandEvent<'_>) -> Flow {
        if event.command.trim() != "ansmenu" {
            return Flow::Continue;
        }
        if host.mod_screen_open(TUNE_ID) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn client_tick_post(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPostEvent) {
        if !LOAD_STARTED.swap(true, Ordering::Relaxed) {
            start_loading(host);
        }
        play_sounds(host);
        if host.consume_click(TUNE_ID, "tune") {
            let open = host.mod_screen() == Some(TUNE_ID);
            if open {
                host.mod_screen_close(TUNE_ID);
            } else {
                host.mod_screen_open(TUNE_ID);
            }
        }
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() != Some(TUNE_ID) {
            return;
        }
        draw_menu(event.draw, &tune());
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(TUNE_ID) {
            return Flow::Continue;
        }
        if event.button != 0 {
            return Flow::Cancel;
        }
        let m = event.screen.mouse;
        let l = menu_layout(screen_size(event.screen));
        if inside(reset_rect(&l), m) {
            reset_tuning();
            return Flow::Cancel;
        }
        for i in 0..SLIDERS.len() {
            let r = slider_rect(&l, i);
            if inside(r, m) {
                let def = &SLIDERS[i];
                let frac = ((m[0] - r[0]) / r[2]).clamp(0.0, 1.0);
                set_slider(i, def.min + frac * (def.max - def.min));
                DRAG.store(i as i32, Ordering::Relaxed);
                return Flow::Cancel;
            }
        }
        Flow::Cancel
    }

    fn screen_mouse_dragged_pre(&self, host: &dyn ClientHost, event: &mut ScreenMouseDraggedPreEvent<'_>) -> Flow {
        if host.mod_screen() != Some(TUNE_ID) {
            return Flow::Continue;
        }
        let i = DRAG.load(Ordering::Relaxed);
        if i >= 0 {
            let idx = i as usize;
            let def = &SLIDERS[idx];
            let track = menu_layout(screen_size(event.screen)).track;
            let v = tuning_value(&tune(), idx) + event.delta[0] / track * (def.max - def.min);
            set_slider(idx, v);
        }
        Flow::Cancel
    }

    fn screen_mouse_button_released_pre(
        &self,
        host: &dyn ClientHost,
        _event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(TUNE_ID) {
            return Flow::Continue;
        }
        DRAG.store(-1, Ordering::Relaxed);
        Flow::Cancel
    }

    fn screen_key_pressed_pre(&self, host: &dyn ClientHost, event: &mut ScreenKeyPressedPreEvent<'_>) -> Flow {
        if host.mod_screen() != Some(TUNE_ID) || event.key != "key.keyboard.r" {
            return Flow::Continue;
        }
        reset_tuning();
        Flow::Cancel
    }

    fn render_hand(&self, host: &dyn ClientHost, event: &mut RenderHandEvent<'_, '_>) -> Flow {
        if mod_off() {
            return Flow::Continue;
        }
        let _timed = Timed(0, std::time::Instant::now());
        let n = HAND_CALLS.fetch_add(1, Ordering::Relaxed);
        let mut guard = LOADED.lock().unwrap();
        let Some(loaded) = guard.as_mut() else { return Flow::Continue };
        // A held filled map: A&S's map attachable draws nothing in first person, leaving the
        // map (and the hands round it) to the game, so Java's own held map stays.
        // Read once for the whole call.
        let (held, enchanted, charged) = hands(host);
        if held.iter().any(|id| id == "minecraft:filled_map") {
            return Flow::Continue;
        }
        // Looking through a spyglass: Java hides the hands and draws its scope; A&S's spyglass
        // would sit in front of the camera, over the scope.
        let scoping = host.local_player().and_then(|p| {
            let hand = mod_api::LivingRef::new(p.entity()).used_item_hand(host)?;
            let i = if hand == Hand::Main { 0 } else { 1 };
            Some(held[i] == "minecraft:spyglass")
        });
        if scoping == Some(true) {
            return Flow::Continue;
        }
        // A&S draws both arms from the main hand's call; the off hand's vanilla arm goes.
        if event.render.hand != Hand::Main {
            loaded.off_equip = event.render.equip;
            return if loaded.fp.player.is_some() { Flow::Cancel } else { Flow::Continue };
        }
        let now = Instant::now();
        let dt = now.duration_since(loaded.fp.last).as_secs_f64().min(0.25);
        loaded.fp.last = now;
        loaded.frames += 1;
        let t = now.duration_since(loaded.start).as_secs_f64();
        let mut ids = held.clone();
        if host.local_player().is_none() {
            ids[0] = event.render.stack.map(item_id).unwrap_or_default();
        }
        let mv = read_moves(host, loaded, t, dt, &held);
        let arm_height = [1.0 - event.render.equip as f64, 1.0 - loaded.off_equip as f64];
        let mut game = GameState::new(t, &ids, mv, arm_height, true, [0.0, 0.0], &loaded.pack);
        game.charged = charged;
        game.potion = hand_potions(host);
        if host.local_player().is_none() {
            game.potion[0] = event.render.stack.and_then(potion_aux);
        }
        (game.name, game.vehicle) = who(host);
        {
            // Vanilla packs block << 4 | sky << 20; the draw context wants 16 * sky in bits 0..8
            // and 16 * block in bits 8..16.
            let l = event.render.packed_light;
            let (block, sky) = ((l >> 4) & 0xF, (l >> 20) & 0xF);
            event.draw.set_light((sky * 16) | ((block * 16) << 8));
        }
        let base = hand_matrix(&HAND_DEFAULT);
        // The report for the frames that log: the first, every 300th, and the one after what is
        // drawn changed (the change itself is noticed by its key).
        static LAST_KEY: AtomicU64 = AtomicU64::new(0);
        static LOG_NEXT: AtomicBool = AtomicBool::new(false);
        let log_frame = loaded.frames <= 2 || loaded.frames % 300 == 0 || LOG_NEXT.swap(false, Ordering::Relaxed);
        REPORT_WANT.store(log_frame, Ordering::Relaxed);
        let mut view = std::mem::replace(&mut loaded.fp, View::new());
        // The arms wear the player's own skin, slim arms for a slim skin.
        wear_own_skin(host);
        let report = run_view(loaded, &mut view, &mut game, &ids, &enchanted, event.render.swing as f64, &mut *event.draw, &base, dt);
        end_skin();
        drain_unknown(&mut view, &mut loaded.unknown);
        loaded.fp = view;
        if loaded.frames % 1200 == 600 {
            log_unknown(&loaded.unknown);
        }
        if loaded.frames % 300 == 0 {
            debug(&format!(
                "moves: speed {:.2} ground {:.2} vert {:.2} on_ground {} use {:.2} arm height {:.2?} camera from feet {:.2?}",
                mv.move_speed, mv.ground_speed, mv.vertical_speed, mv.on_ground, mv.use_main, game.arm_height,
                mv.camera.map(|c| [c[0] - mv.position[0], c[1] - mv.position[1], c[2] - mv.position[2]])
            ));
        }
        // Also whenever what is drawn changes (controllers and geometries, not counts): logged
        // the frame after.
        let key = DRAWN_KEY.load(Ordering::Relaxed);
        if LAST_KEY.swap(key, Ordering::Relaxed) != key {
            LOG_NEXT.store(true, Ordering::Relaxed);
        }
        if log_frame {
            debug(&format!("frame {} (hand call {n}) held '{}' / '{}': {}", loaded.frames, ids[0], ids[1], report.as_ref().map(|r| r.join(" | ")).unwrap_or_default()));
        }
        if report.is_some() { Flow::Cancel } else { Flow::Continue }
    }

    /// Third person (F5, front view, and the body seen in mirrors of the world): A&S's whole
    /// player, posed by its third-person animations, drawn in place of vanilla's model.
    /// Every other living entity: A&S's mob models (`mobs.rs`).
    fn render_level_stage(&self, host: &dyn ClientHost, event: &mut mod_api::RenderLevelStageEvent<'_>) {
        if event.stage == mod_api::RenderLevelStage::AfterWeather {
            mobs::draw_extras(host, &mut *event.draw);
        }
    }

    fn render_living_pre(&self, host: &dyn ClientHost, event: &mut mod_api::RenderLivingPreEvent<'_>) -> Flow {
        if mod_off() {
            return Flow::Continue;
        }
        let _timed = Timed(1, std::time::Instant::now());
        mobs::render_living(host, event)
    }

    /// The integrated server: reads the drawn mobs' server-only data (`mobs.rs`).
    fn living_incoming_damage(&self, _level: &mut dyn mod_api::LevelRandomHost, event: &mut mod_api::LivingIncomingDamageEvent<'_>) -> Flow {
        // A melee hit (the attacker is the direct source): the mob's swing, for `v.attack_time`.
        let src = event.source;
        if src.causing > 0 && src.direct == src.causing {
            mobs::note_swing(src.causing as u32);
        }
        Flow::Continue
    }
    fn server_tick(&self, host: &mut dyn mod_api::ServerHost, _event: &mut mod_api::ServerTickEvent<'_>) {
        mobs::server_tick(host);
    }

    fn render_player_pre(&self, host: &dyn ClientHost, event: &mut RenderPlayerPreEvent<'_>) -> Flow {
        if mod_off() {
            return Flow::Continue;
        }
        let _timed = Timed(2, std::time::Instant::now());
        // Other players (and mannequins) stay vanilla: Horizon doesn't report their attacks
        // or give their skins, so vanilla's model looks more like them.
        if !event.who.local {
            return Flow::Continue;
        }
        let mut guard = LOADED.lock().unwrap();
        let Some(loaded) = guard.as_mut() else { return Flow::Continue };
        let now = Instant::now();
        {
            // Once each time it starts, not every frame (it was 9 in 10 lines of the log).
            static IN_FIRST: AtomicBool = AtomicBool::new(false);
            let first = host.camera_type().is_first_person();
            if IN_FIRST.swap(first, Ordering::Relaxed) != first && first {
                debug(&format!("third-person draw of the local player in first person, from frame {}", loaded.frames));
            }
        }
        let dt = now.duration_since(loaded.tp.last).as_secs_f64().min(0.25);
        loaded.tp.last = now;
        let t = now.duration_since(loaded.start).as_secs_f64();
        let (ids, enchanted, charged) = hands(host);
        let mv = read_moves(host, loaded, t, dt, &ids);
        // Java hides an invisible player's body but keeps the armour and held items (and shows the
        // body faintly to a spectator): vanilla's own draw does all of it.
        if mv.invisible {
            return Flow::Continue;
        }
        let mob = event.player;
        let head = [mob.pitch as f64, mob.head_yaw as f64];
        let mut game = GameState::new(t, &ids, mv, [1.0, 1.0], false, head, &loaded.pack);
        game.charged = charged;
        game.potion = hand_potions(host);
        (game.name, game.vehicle) = who(host);
        game.body_yaw = mob.body_yaw as f64;
        game.hurt_time = mob.hurt_time as f64;
        game.partial = mob.partial as f64;
        game.ticks = (mob.age - mob.partial).round() as f64;
        game.walk_pos = Some(mob.walk_position as f64);
        let swing = loaded.swing_start.map(|s| (t - s) / swing_secs(host)).filter(|p| *p < 1.0).unwrap_or(0.0);
        // The draw context stands at the feet, turned with the body: +z ahead, +x the
        // player's left, in blocks. A&S's model (pixels, at Java's player scale) faces its own
        // -z with the right arm at +x (seen in game: unturned it showed its face to the camera
        // behind the player), so it is turned half round.
        let s = 0.9375 / 16.0;
        let scale = geo::Mat4::scale([s, s, s]).mul(&geo::Mat4::euler_zyx([0.0, 180.0, 0.0]));
        let base = player_base(scale, &mv, mob.id, mob.age, mob.pitch, mob.body_yaw);
        let n = TP_CALLS.fetch_add(1, Ordering::Relaxed);
        // With ANS_TRACE set, every 600th frame (and half a second into an item use) prints the
        // animations that play to the client's log.
        let trace = env_set("ANS_TRACE") && (n % 600 == 300 || (mv.use_main > 0.5 && mv.use_main < 0.52));
        runner::TRACE.store(trace, Ordering::Relaxed);
        if trace {
            println!("[ans] third person trace: moves speed {:.2} ground {:.2} vert {:.2} on_ground {} use {:.2} sneak {} swim {}", mv.move_speed, mv.ground_speed, mv.vertical_speed, mv.on_ground, mv.use_main, mv.sneaking, mv.swimming);
        }
        let mut view = std::mem::replace(&mut loaded.tp, View::new());
        // The body wears the player's own skin (`SKIN`); ANS_STEVE=1 keeps Steve.
        wear_own_skin(host);
        if n % 600 == 0 {
            debug(&format!("third person skin {:?}", host.local_player_arm_skin()));
        }
        REPORT_WANT.store(n < 2 || n % 600 == 0, Ordering::Relaxed);
        let report = run_view(loaded, &mut view, &mut game, &ids, &enchanted, swing, &mut *event.draw, &base, dt);
        end_skin();
        drain_unknown(&mut view, &mut loaded.unknown);
        loaded.tp = view;
        if n % 1200 == 600 {
            log_unknown(&loaded.unknown);
        }
        runner::TRACE.store(false, Ordering::Relaxed);
        if n < 2 || n % 600 == 0 {
            debug(&format!("third person {n}: look yaw {:.0} body yaw {:.0}", mv.rotation[0], mob.body_yaw));
            debug(&format!("third person {n}: pitch {:.0} head {:.0} spin {} swing {swing:.2}: {}", mob.pitch, mob.head_yaw, mv.spinning, report.as_ref().map(|r| r.join(" | ")).unwrap_or_default()));
        }
        if report.is_some() { Flow::Cancel } else { Flow::Continue }
    }

    /// The local player's arm swings (attack, digging, use), timed for third person.
    fn interaction_key_mapping_triggered(&self, host: &mut dyn ClientHost, event: &mut InteractionKeyMappingTriggeredEvent) -> Flow {
        // A rod use casts or reels in. Java tries the main hand first and stops at a rod.
        if event.key == mod_api::InteractionKey::Use && !event.cancelled {
            let ids = hands(host).0;
            let rod = |i: usize| ids[i] == "minecraft:fishing_rod";
            if (event.hand == Hand::Main && rod(0)) || (event.hand == Hand::Off && rod(1) && !rod(0)) {
                let mut c = ROD_CLICKS.lock().unwrap();
                c.0 = !c.0;
                c.1 = true;
            }
        }
        if event.swing_hand && !event.cancelled {
            let secs = swing_secs(host);
            if let Some(l) = LOADED.lock().unwrap().as_mut() {
                let t = l.start.elapsed().as_secs_f64();
                // Java restarts a swing only past its first half.
                if l.swing_start.map(|s| t - s >= secs * 0.5).unwrap_or(true) {
                    l.swing_start = Some(t);
                }
            }
        }
        Flow::Continue
    }
}
