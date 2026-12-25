//! A&S's mobs: each living entity A&S has a client entity for (zombie, villager, cow...) is
//! drawn with A&S's own geometry, textures and animations in place of vanilla's model.
//!
//! - `render_living` runs from `render_living_pre`: one `Runner` per entity id, posed by the
//!   entity's A&S animations and controllers, its render controllers drawn at its feet.
//! - `MobHost` answers the mob's queries from its render state (`MobRender`), its client entity
//!   (position, velocity, pose, fluids, riders) and what the integrated server synced.
//! - `server_tick` (singleplayer only: it needs the server's entities) reads the data Java keeps
//!   only on the server (variants, saddles, tameness, professions...) from each drawn mob's NBT
//!   every half second and maps it to Bedrock's query values (`q.variant`, `q.is_saddled`...).
//!
//! Mobs are drawn with A&S only in singleplayer (or a LAN world you host); `ANS_MOBS=0` leaves
//! every mob vanilla.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::Instant;

use mod_api::{ClientHost, Flow};

use crate::molang::{self, Value};
use crate::runner::{self, Runner};
use crate::{debug, draw_face, geo, render, tex_for, Loaded};

/// Java entity type to A&S's (Bedrock) client entity, where the names differ.
pub fn bedrock_id(kind: &str) -> &str {
    match kind {
        "minecraft:villager" => "minecraft:villager_v2",
        "minecraft:zombie_villager" => "minecraft:zombie_villager_v2",
        "minecraft:zombified_piglin" => "minecraft:zombie_pigman",
        "minecraft:evoker" => "minecraft:evocation_illager",
        "minecraft:tropical_fish" => "minecraft:tropicalfish",
        "minecraft:end_crystal" => "minecraft:ender_crystal",
        "minecraft:snow_golem" => "minecraft:snow_golem",
        "minecraft:mooshroom" => "minecraft:mooshroom",
        k => k,
    }
}

/// What the server knows of one mob, as Bedrock query values (`variant`, `is_tamed`...).
type Synced = HashMap<&'static str, Value>;

/// Java's `Pose` names, for the pose the server syncs (`MobHost.pose` is `'static`).
const POSES: [&str; 20] = [
    "standing", "fall_flying", "sleeping", "swimming", "spin_attack", "crouching", "long_jumping", "dying", "croaking",
    "using_tongue", "sitting", "roaring", "sniffing", "emerging", "digging", "sliding", "shooting", "inhaling", "sitting_down", "jumping",
];

/// Mob ids drawn lately (the server reads their data) and what it read, by entity id.
static WANTED: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Each drawn entity's worn and held stacks (head, chest, legs, feet, main hand, off hand) as the integrated server holds
/// them. The client keeps no copy of another entity's equipment components (a trim, a dye),
/// and none at all of another player's, so the draw takes them from here when it can.
static WORN: Mutex<Option<HashMap<u32, [Option<mod_api::ItemStack>; 6]>>> = Mutex::new(None);
/// Entity `id`'s worn and held stacks as the server last read them.
fn worn(id: u32) -> Option<[Option<mod_api::ItemStack>; 6]> {
    WORN.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|m| m.get(&id).cloned())
}

fn read_worn(host: &dyn mod_api::Host, e: mod_api::EntityRef) -> [Option<mod_api::ItemStack>; 6] {
    use mod_api::EquipmentSlot as Slot;
    let l = mod_api::LivingRef::new(e);
    [Slot::Head, Slot::Chest, Slot::Legs, Slot::Feet, Slot::MainHand, Slot::OffHand].map(|s| l.equipment(host, s))
}
static SYNCED: Mutex<Option<HashMap<u32, std::sync::Arc<Synced>>>> = Mutex::new(None);

struct MobView {
    kind: String,
    runner: Runner,
    last: Instant,
    seen: f64,
    /// Its geometries' bone pivots (built once; lent to each frame's `MobHost`).
    pivots: HashMap<String, [f64; 3]>,
    /// The last animated frame (pose, draws, scale), reused between updates of a far mob.
    cache: Option<(crate::pose::Pose, Vec<runner::Draw>, f32)>,
    /// The riders last logged: as drawn, and as the server read them.
    riders: (Vec<String>, Vec<String>),
    /// Draws since the last animation update, and the time they spanned.
    skipped: u32,
    skipped_dt: f64,
    /// A creeper's swell, run on smoothly between the server's reads (every half second).
    swell: f64,
    /// The block it was last seen in and that block's biome.
    biome: Option<([i32; 3], Option<std::sync::Arc<crate::Biome>>)>,
    /// Its body yaw at the last animation update, and its smoothed turn (degrees a second).
    yaw: (f64, f64),
    /// Its last two tick positions, to place what is drawn in the world between them.
    p_prev: [f64; 3],
    p_cur: [f64; 3],
    /// Its worn armour's A&S attachables (head .. feet), with the id each runs.
    armor: [Option<(String, Runner)>; 4],
    /// The top of the ground under `p_cur` (within 3 blocks), looked up when the mob moves.
    ground: Option<f64>,
}

struct Mobs {
    views: HashMap<u32, MobView>,
    unknown: BTreeMap<String, u64>,
    calls: u64,
    start: Instant,
    server_seen: bool,
    /// When unseen mobs were last dropped (`now` seconds).
    swept: f64,
}

static MOBS: Mutex<Option<Mobs>> = Mutex::new(None);

/// `ANS_MOB_LOD=0`: animate every mob every frame, however far.
static LOD_OFF: std::sync::LazyLock<std::sync::atomic::AtomicBool> =
    std::sync::LazyLock::new(|| std::sync::atomic::AtomicBool::new(std::env::var("ANS_MOB_LOD").is_ok_and(|v| v == "0")));

/// When the integrated server last ticked: none on a remote server.
static LAST_SERVER_TICK: Mutex<Option<Instant>> = Mutex::new(None);

/// Whether A&S draws mobs: only while the integrated server ticks (singleplayer, or hosting a
/// LAN world), whose data gives the variants, professions, saddles and collars. On a remote
/// server every mob would wear its default look, so they stay vanilla there. A paused game
/// stops the integrated server, so the last answer holds while paused. `ANS_MOBS=0`: never.
fn mobs_on(host: &dyn ClientHost) -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static AUTO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if *OFF.get_or_init(|| std::env::var("ANS_MOBS").is_ok_and(|v| v == "0")) {
        return false;
    }
    if host.is_paused() {
        return AUTO.load(std::sync::atomic::Ordering::Relaxed);
    }
    let on = LAST_SERVER_TICK.lock().unwrap().is_some_and(|t| t.elapsed().as_secs_f64() < 5.0);
    if AUTO.swap(on, std::sync::atomic::Ordering::Relaxed) != on {
        debug(if on { "mobs: integrated server ticking, A&S mobs on" } else { "mobs: no integrated server, mobs left vanilla" });
    }
    on
}

/// Tag bits of the blocks mobs asked about, by position, emptied every 0.1 s: A&S asks for the
/// same few blocks several times a frame, and a herd shares them.
static BLOCKS: Mutex<Option<(Instant, mod_api::LevelRef, HashMap<[i32; 3], u16>)>> = Mutex::new(None);

fn block_bits_at(host: &dyn ClientHost, level: mod_api::LevelRef, pos: [i32; 3]) -> u16 {
    let mut g = BLOCKS.lock().unwrap_or_else(|p| p.into_inner());
    if !g.as_ref().is_some_and(|(t, l, _)| *l == level && t.elapsed().as_secs_f64() < 0.1) {
        *g = Some((Instant::now(), level, HashMap::new()));
    }
    let Some((_, _, map)) = g.as_mut() else { return 0 };
    *map.entry(pos).or_insert_with(|| crate::read_block_bits(host, level, pos))
}

/// One mob's frame, as its Molang asks it.
struct MobHost<'a> {
    host: &'a dyn ClientHost,
    level: Option<mod_api::LevelRef>,
    kind: &'a str,
    r: &'a mod_api::MobRender<'a>,
    t: f64,
    pos: [f64; 3],
    vel: [f64; 3],
    in_water: bool,
    in_lava: bool,
    under_water: bool,
    on_fire: bool,
    invisible: bool,
    crouching: bool,
    sprinting: bool,
    pose: &'static str,
    vehicle: String,
    riders: Vec<String>,
    leashed: bool,
    camera: Option<[f64; 3]>,
    /// Bedrock's `q.time_of_day`: 0 midnight, 0.5 noon, as the player's.
    time_of_day: f64,
    moon_phase: f64,
    /// The biome it stands in and its Bedrock tags.
    biome: Option<std::sync::Arc<crate::Biome>>,
    in_rain: bool,
    /// The body's turn, degrees a second.
    yaw_speed: f64,
    synced: Option<std::sync::Arc<Synced>>,
    /// The mob's geometries' default bone pivots (model px), for `q.bone_origin`.
    pivots: HashMap<String, [f64; 3]>,
    /// A creeper's smoothed `q.swell_amount`.
    swell: Option<f64>,
    /// Worn armour's dye (head .. feet, 0..1 rgb), for `q.armor_color_slot` (A&S's leather
    /// attachables read it); set before the armour runs.
    armor_color: [Option<[f64; 3]>; 4],
}

impl MobHost<'_> {
    fn synced(&self, k: &str) -> Option<&Value> {
        self.synced.as_ref().and_then(|s| s.get(k))
    }
    fn flag(&self, k: &str) -> Value {
        self.synced(k).cloned().unwrap_or(Value::Num(0.0))
    }
    fn held(&self, slot: Option<&Value>) -> String {
        let key = match slot {
            Some(Value::Str(s)) if s.contains("offhand") || s.contains("off_hand") => "offhand",
            Some(Value::Num(n)) if *n == 1.0 => "offhand",
            _ => "mainhand",
        };
        self.synced(key).and_then(|v| v.as_str()).unwrap_or("").to_string()
    }
    fn camera_distance(&self) -> f64 {
        match self.camera {
            Some(c) => ((c[0] - self.pos[0]).powi(2) + (c[1] - self.pos[1]).powi(2) + (c[2] - self.pos[2]).powi(2)).sqrt(),
            None => 8.0,
        }
    }
}

impl molang::Host for MobHost<'_> {
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let r = self.r;
        let arg = |i: usize| args.get(i).map(|a| a.num()).unwrap_or(0.0);
        let ground = (self.vel[0] * self.vel[0] + self.vel[2] * self.vel[2]).sqrt() * 20.0;
        Some(match name {
            // A bone's default pivot (model px); A&S reads it for offsets within one frame.
            "bone_origin" | "get_default_bone_pivot" => {
                let bone = args.first().and_then(|a| a.as_str()).unwrap_or("").to_ascii_lowercase();
                let p = self.pivots.get(&bone).copied().unwrap_or([0.0; 3]);
                if name == "bone_origin" { Value::Vec3(p) } else { Value::Num(p[arg(1).clamp(0.0, 2.0) as usize]) }
            }
            "swell_amount" if self.swell.is_some() => Value::Num(self.swell.unwrap_or(0.0)),
            "is_alive" => Value::bool(r.death_time == 0),
            "death_ticks" => Value::Num(r.death_time as f64 + if r.death_time > 0 { r.partial as f64 } else { 0.0 }),
            "health" => self.synced("health").cloned().unwrap_or(Value::Num(if r.death_time > 0 { 0.0 } else { 20.0 })),
            "max_health" => self.synced("max_health").cloned().unwrap_or(Value::Num(20.0)),
            "is_on_ground" => Value::bool(r.on_ground),
            "is_in_water" => Value::bool(self.in_water),
            "is_in_water_or_rain" => Value::bool(self.in_water || self.in_rain),
            "is_in_contact_with_water" => Value::bool(self.in_water),
            "is_in_lava" => Value::bool(self.in_lava),
            "head_is_in_water" | "is_underwater" => Value::bool(self.under_water),
            "is_on_fire" => Value::bool(self.on_fire),
            "is_invisible" => Value::bool(self.invisible),
            "is_baby" => Value::bool(r.baby),
            "is_sneaking" => Value::bool(self.crouching),
            "is_sprinting" => Value::bool(self.sprinting),
            "is_swimming" => Value::bool(self.pose == "swimming"),
            // A fox (and a cat on a bed) sleeps by its NBT flag, not its pose.
            "is_sleeping" => Value::bool(self.pose == "sleeping" || self.synced("is_sleeping_nbt").is_some_and(|v| v.truthy())),
            "is_gliding" => Value::bool(self.pose == "fall_flying"),
            "is_roaring" => Value::bool(self.pose == "roaring" || self.flag("is_roaring").truthy()),
            "is_sniffing" => Value::bool(self.pose == "sniffing" || self.flag("is_sniffing").truthy()),
            "is_emerging" => Value::bool(self.pose == "emerging"),
            "is_digging" => Value::bool(self.pose == "digging"),
            "is_croaking" => Value::bool(self.pose == "croaking"),
            "is_jump_goal_jumping" => Value::bool(self.pose == "long_jumping"),
            "is_sitting" => Value::bool(self.pose == "sitting" || self.flag("is_sitting").truthy()),
            "is_riding" => Value::bool(!self.vehicle.is_empty()),
            "has_rider" => Value::bool(!self.riders.is_empty()),
            "has_player_rider" => Value::bool(self.riders.iter().any(|k| k == "minecraft:player")),
            "is_leashed" => Value::bool(self.leashed),
            "is_moving" => Value::bool(ground > 0.05 || self.vel[1].abs() > 0.05 || r.walk_speed > 0.01),
            // Java's walk cycle (`walkAnimation`): its speed 0..1 and the distance its legs swung.
            "modified_move_speed" => Value::Num((r.walk_speed as f64).clamp(0.0, 1.0)),
            "modified_distance_moved" | "walk_distance" => Value::Num(r.walk_position as f64),
            "ground_speed" => Value::Num(ground),
            "vertical_speed" => Value::Num(self.vel[1] * 20.0),
            "yaw_speed" => Value::Num(self.yaw_speed),
            "head_x_rotation" | "target_x_rotation" => Value::Num(r.pitch as f64),
            "head_y_rotation" | "target_y_rotation" => Value::Num(r.head_yaw as f64),
            "body_y_rotation" => Value::Num(r.body_yaw as f64),
            "body_x_rotation" => Value::Num(0.0),
            "hurt_time" => Value::Num(r.hurt_time as f64),
            "hurt_direction" => Value::Num(0.0),
            "item_is_charged" => self.flag("item_is_charged"),
            "time_stamp" => Value::Num(r.age as f64),
            "frame_alpha" => Value::Num(r.partial as f64),
            "time_of_day" => Value::Num(self.time_of_day),
            "moon_phase" => Value::Num(self.moon_phase),
            "position" => Value::Num(self.pos[arg(0).clamp(0.0, 2.0) as usize]),
            "position_delta" => Value::Num(self.vel[arg(0).clamp(0.0, 2.0) as usize]),
            "distance_from_camera" => Value::Num(self.camera_distance()),
            "camera_distance_range_lerp" => {
                let (lo, hi) = (arg(0).min(arg(1)), arg(0).max(arg(1)));
                let d = self.camera_distance();
                Value::Num(if hi > lo { ((d - lo) / (hi - lo)).clamp(0.0, 1.0) } else if d >= hi { 1.0 } else { 0.0 })
            }
            "rotation_to_camera" => {
                let (pitch, yaw) = match self.camera {
                    Some(c) => {
                        let d = [c[0] - self.pos[0], c[1] - self.pos[1], c[2] - self.pos[2]];
                        let flat = (d[0] * d[0] + d[2] * d[2]).sqrt();
                        (-d[1].atan2(flat).to_degrees(), (-d[0]).atan2(d[2]).to_degrees())
                    }
                    None => (0.0, r.body_yaw as f64),
                };
                Value::Num(if arg(0) >= 1.0 { yaw } else { pitch })
            }
            "camera_rotation" => Value::Num(0.0),
            "get_root_locator_offset" => Value::Num(0.0),
            "is_first_person" | "is_local_player" | "is_in_ui" | "is_attached" | "is_emoting" | "is_persona_or_premium_skin" => Value::Num(0.0),
            "is_owner_identifier_any" => Value::bool(args.iter().any(|a| matches!(a, Value::Str(s) if **s == *crate::mobs::bedrock_id(self.kind) || **s == *self.kind))),
            "graphics_mode_is_any" => Value::bool(args.iter().any(|a| matches!(a, Value::Str(s) if &**s == "fancy"))),
            "is_pack_setting_selected" => {
                let name = args.first().and_then(|a| a.as_str()).unwrap_or("");
                let opt = args.get(1).and_then(|a| a.as_str()).unwrap_or("");
                Value::bool(crate::setting(name).iter().any(|o| o == opt))
            }
            "is_pack_setting_enabled" => Value::bool(!crate::setting(args.first().and_then(|a| a.as_str()).unwrap_or("")).is_empty()),
            "is_name_any" => {
                let n = r.custom_name.unwrap_or("");
                Value::bool(!n.is_empty() && args.iter().any(|a| matches!(a, Value::Str(s) if **s == *n)))
            }
            "get_name" => Value::Str(r.custom_name.unwrap_or("").into()),
            "base_swing_duration" | "modified_swing_duration" => Value::Num(6.0),
            "is_riding_any_entity_of_type" => {
                let v = self.vehicle.as_str();
                let bedrock = if v.ends_with("_chest_boat") || v.ends_with("_chest_raft") {
                    "minecraft:chest_boat"
                } else if v.ends_with("_boat") || v.ends_with("_raft") {
                    "minecraft:boat"
                } else {
                    bedrock_id(v)
                };
                Value::bool(!v.is_empty() && args.iter().any(|a| matches!(a, Value::Str(s) if **s == *v || **s == *bedrock)))
            }
            "has_any_leashed_entity_of_type" | "get_animation_frame" => Value::Num(0.0),
            "entity_biome_has_any_identifier" | "entity_biome_has_any_tags" | "entity_biome_has_all_tags" => {
                Value::bool(self.biome.as_ref().is_some_and(|b| b.query(name, args)))
            }
            // Bedrock's block tag checks: an offset from the mob's feet (`relative_`) or a
            // world position.
            "relative_block_has_any_tag" | "relative_block_has_all_tags" | "block_has_any_tag" | "block_has_all_tags" => {
                let Some(level) = self.level else { return Some(Value::Num(0.0)) };
                let base = if name.starts_with("relative_") { self.pos } else { [0.0; 3] };
                let pos = [0, 1, 2].map(|i| (base[i] + arg(i)).floor() as i32);
                let bits = block_bits_at(self.host, level, pos);
                Value::bool(crate::tags_match(bits, &args[args.len().min(3)..], name.ends_with("all_tags")))
            }
            "in_range" => Value::bool(arg(0) >= arg(1) && arg(0) <= arg(2)),
            "model_scale" => Value::Num(1.0),
            // Held items and armour, from the server's NBT.
            "is_item_name_any" => {
                let held = self.held(args.first());
                Value::bool(!held.is_empty() && args.iter().skip(1).any(|a| matches!(a, Value::Str(s) if **s == *held)))
            }
            "get_equipped_item_name" => Value::Str(self.held(args.first()).rsplit(':').next().unwrap_or("").into()),
            "is_item_equipped" => Value::bool(!self.held(args.first()).is_empty()),
            "equipped_item_any_tag" | "equipped_item_all_tags" => {
                let held = self.held(args.first());
                let id = held.rsplit(':').next().unwrap_or("");
                Value::bool(!id.is_empty() && args.iter().skip(1).any(|a| match a {
                    Value::Str(t) => {
                        let t = t.rsplit(':').next().unwrap_or("");
                        match t {
                            "is_sword" => id.ends_with("_sword"),
                            "is_axe" => id.ends_with("_axe"),
                            "is_pickaxe" => id.ends_with("_pickaxe"),
                            "is_shovel" => id.ends_with("_shovel"),
                            "is_hoe" => id.ends_with("_hoe"),
                            "is_tool" => ["_sword", "_axe", "_pickaxe", "_shovel", "_hoe"].iter().any(|s| id.ends_with(s)),
                            "is_armor" => ["_helmet", "_chestplate", "_leggings", "_boots"].iter().any(|s| id.ends_with(s)),
                            _ => t.strip_suffix("_tier").is_some_and(|tier| id.starts_with(&format!("{tier}_"))),
                        }
                    }
                    _ => false,
                }))
            }
            "has_armor_slot" | "armor_texture_slot" => {
                const SLOTS: [&str; 4] = ["head", "chest", "legs", "feet"];
                let i = arg(0).clamp(0.0, 3.0) as usize;
                let id = self.synced(SLOTS[i]).and_then(|v| v.as_str()).unwrap_or("").to_string();
                if name == "has_armor_slot" {
                    Value::bool(!id.is_empty())
                } else {
                    Value::Num(if id.is_empty() { -1.0 } else { crate::armor_texture_type(&id).max(-1.0) })
                }
            }
            // A worn piece's dye, channel 0..2 (3: alpha), as for the player.
            "armor_color_slot" => {
                let slot = arg(0).max(0.0) as usize;
                let ch = arg(1).max(0.0) as usize;
                Value::Num(match self.armor_color.get(slot).copied().flatten() {
                    Some(c) => if ch < 3 { c[ch] } else { 1.0 },
                    None => 0.0,
                })
            }
            "equipment_count" => Value::Num(["head", "chest", "legs", "feet"].iter().filter(|s| self.synced(s).is_some()).count() as f64),
            // Bedrock entity properties: pigs', cows' and chickens' climate variant.
            "property" => {
                let p = args.first().and_then(|a| a.as_str()).unwrap_or("");
                let short = p.rsplit(':').next().unwrap_or(p);
                if let Some(v) = self.synced(&format!("prop:{short}")) {
                    return Some(v.clone());
                }
                if short == "armadillo_state" {
                    return Some(Value::str("unrolled"));
                }
                if short == "oxidation_level" {
                    return Some(Value::str("unoxidized"));
                }
                match self.synced(if p.ends_with("climate_variant") { "climate_variant" } else { "" }) {
                    Some(v) => v.clone(),
                    None if p.ends_with("climate_variant") => Value::str("temperate"),
                    None => Value::Num(0.0),
                }
            }
            "has_property" => Value::bool(args.first().and_then(|a| a.as_str()).is_some_and(|p| p.ends_with("climate_variant"))),
            // Everything else the server read (`variant`, `is_tamed`, `is_saddled`...); the
            // flags Java never synced read 0.
            "variant" | "mark_variant" | "skin_id" | "color" | "color2" | "trade_tier" | "is_tamed" | "is_saddled" | "is_chested"
            | "is_sheared" | "is_angry" | "is_powered" | "is_charged" | "is_carrying_block" | "has_target" | "is_casting" | "is_stunned"
            | "is_delayed_attacking" | "is_charging" | "is_avoiding_mobs" | "is_eating" | "is_resting" | "is_interested" | "is_stalking"
            | "is_playing_dead" | "is_dancing" | "is_admiring" | "is_grazing" | "is_shaking" | "is_shaking_wetness" | "swell_amount"
            | "swelling_dir" | "is_shield_powered" | "is_ghost" | "is_avoiding_block" | "is_eating_mob" | "is_searching" | "is_sonic_boom"
            | "has_dash_cooldown" | "is_attached_to_entity" | "facing_target_to_range_attack" | "lie_amount" | "sit_amount"
            | "standing_scale" | "tail_angle" | "roll_counter" | "sneeze_counter" | "heartbeat_phase" | "fuse_time"
            | "time_since_last_vibration_detection" | "texture_frame_index" | "structural_integrity" | "is_wall_climbing"
            | "life_span" | "cooldown_time" | "invulnerable_ticks" | "timer_flag_1" | "timer_flag_2" | "timer_flag_3" | "has_head_gear" => {
                match self.synced(name) {
                    Some(v) => v.clone(),
                    None => match name {
                        "is_stunned" | "is_charged" => Value::Num(0.0),
                        "structural_integrity" | "life_span" => Value::Num(1.0),
                        // A slime's size until the server says (0 would draw it at scale 0).
                        "variant" if self.kind.ends_with("slime") || self.kind.ends_with("magma_cube") => Value::Num(1.0),
                        // An undyed shulker until the server says (0 is A&S's black one).
                        "variant" | "color" if self.kind.ends_with("shulker") => Value::Num(16.0),
                        "is_wall_climbing" => Value::bool(self.kind.ends_with("spider") && !r.on_ground && self.vel[1] > 0.02),
                        _ => Value::Num(0.0),
                    },
                }
            }
            _ => return None,
        })
    }
    fn random(&mut self) -> f64 {
        // xorshift on the frame time; mobs only use it for idle variety.
        let mut x = (self.t * 1e6) as u64 ^ (self.r.id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x2545_F491_4F6C_DD1D;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Java's dye colours (`DyeColor.getTextureDiffuseColor`), by dye id.
const DYES: [u32; 16] = [
    0xF9FFFE, 0xF9801D, 0xC74EBD, 0x3AB3DA, 0xFED83D, 0x80C71F, 0xF38BAA, 0x474F52, 0x9D9D97, 0x169C9C, 0x8932B8, 0x3C44AA, 0x835432,
    0x5E7C16, 0xB02E26, 0x1D1D21,
];

pub(crate) fn mul_rgb(a: u32, b: u32) -> u32 {
    let ch = |s: u32| ((a >> s & 0xFF) * (b >> s & 0xFF) / 255) << s;
    ch(16) | ch(8) | ch(0)
}

/// Draws one render controller's output: each texture layer over the last (Bedrock blends a
/// villager's profession and a sheep's wool over the base; here each further layer is cut out).
fn draw_mob(
    d: &mut dyn mod_api::BlockEntityDrawContext,
    loaded: &Loaded,
    geo: &geo::Geometry,
    pose: &crate::pose::Pose,
    draw: &runner::Draw,
    place: &dyn Fn([f32; 3]) -> [f32; 3],
    tint: u32,
    dye: Option<u32>,
    stencil_written: bool,
    flash: bool,
) -> (u32, u32) {
    // With `flash`, a non-black overlay or hurt colour is laid over as world quads
    // (`flash_quads`), so it is left out of the tint here.
    let tint = if flash && flash_color(draw.hurt).is_some() { 0xFFFFFF } else { tint };
    let stripped;
    let draw = if flash && flash_color(draw.hurt).is_some() {
        stripped = runner::Draw { hurt: None, ..draw.clone() };
        &stripped
    } else {
        draw
    };
    let overlay = if flash && flash_color(draw.overlay).is_some() { None } else { draw.overlay };
    // `overlay_color`: Bedrock mixes the texture toward the colour by `a`. The draw has only a
    // multiply tint and light, so the tint mixes toward the colour (exact for black, which A&S
    // uses to fade layers out) and a bright overlay (a creeper's swell, an enderman's flash)
    // also lights the mob fully.
    let mut over_light = false;
    let Some((tint, lit)) = crate::rc_tint(draw, tint) else { return (0, 0) };
    over_light |= lit;
    let tint = match overlay {
        Some([r, g, b, a]) if a > 0.004 => {
            let mix = |s: u32, c: f32| {
                let t = (tint >> s & 0xFF) as f32 / 255.0;
                (((t * (1.0 - a) + c * a).clamp(0.0, 1.0) * 255.0).round() as u32) << s
            };
            over_light |= (0.3 * r + 0.59 * g + 0.11 * b) * a > 0.12;
            mix(16, r) | mix(8, g) | mix(0, b)
        }
        _ => tint,
    };
    let material_for = |bone: &str| -> &str {
        draw.materials.iter().rev().find(|(pat, _)| render::matches(pat, bone)).map(|(_, m)| m.as_str()).unwrap_or("entity_alphatest")
    };
    let geo_size = [geo.texture_width, geo.texture_height];
    let anim_uv = crate::uv_anim(draw, geo_size);
    let (mut n, mut refused) = (0, 0);
    // Per bone, once per draw (not per face): skipped, opaque, and dyed.
    let info: Vec<(bool, bool, bool, bool)> = geo.bones.iter().map(|b| {
        let mat = material_for(&b.key);
        let kind = loaded.materials.get(mat).map(String::as_str);
        // Bedrock's stencil: a NotEqual part (an outline shell) shows only round what an
        // earlier stencil-writing part drew; drawn whole it would cover the mob.
        let outline = stencil_written && loaded.materials.get(&format!("#{mat}")).is_some_and(|s| s == "n");
        let skip = draw.hidden.iter().any(|h| *h == b.key) || matches!(kind, Some("additive" | "hidden")) || outline;
        (skip, matches!(kind, Some("opaque" | "opaque_emissive")), mat.contains("change_color"), kind == Some("blend"))
    }).collect();
    // Glow: `emissive_alpha` bones (an enderman's eyes) are lit fully; `entity_emissive` ones
    // (a cat's eyes) get their low-alpha texels again, fully lit, from the `__g` texture.
    // Bedrock's own materials (`spider`, `husk`, unknown to the pack) glow where alpha is low.
    let glow: Vec<u8> = geo.bones.iter().map(|b| match loaded.materials.get(material_for(&b.key)).map(String::as_str) {
        Some("emissive_alpha") => 1,
        Some("opaque_emissive" | "cutout_glow") => 2,
        _ => 0,
    }).collect();
    let any_glow = glow.iter().any(|&g| g != 0);
    const FULL: u32 = 240 | (240 << 8);
    let entry_light = d.light();
    if over_light {
        d.set_light(FULL);
    }
    let light = d.light();
    // The bones' matrices once, for every layer.
    let mats = geo.bone_matrices(pose);
    for (layer, texture) in draw.textures.iter().enumerate() {
        // A&S's blank placeholder layers.
        if layer > 0 && texture.ends_with("/bge") {
            continue;
        }
        let (opaque_tex, cutout_tex) = (tex_for(texture, &loaded.own_textures, true), tex_for(texture, &loaded.own_textures, false));
        // `entity_alphatest_change_color`: undyed and dyed texels apart (a sheep's face and wool).
        let low = texture.to_ascii_lowercase();
        let split = (loaded.own_textures.contains_key(&format!("{low}__n")) && loaded.own_textures.contains_key(&format!("{low}__w")))
            .then(|| (tex_for(&format!("{low}__n"), &loaded.own_textures, false), tex_for(&format!("{low}__w"), &loaded.own_textures, false)));
        let has_g = loaded.own_textures.contains_key(&format!("{low}__g"));
        // Translucent parts (a slime's outer cube) as a checker of their see-through texels,
        // since the draw has no translucent pass: what is inside still shows.
        let dither = loaded.own_textures.contains_key(&format!("{low}__d")).then(|| tex_for(&format!("{low}__d"), &loaded.own_textures, false));
        geo.mesh_with(&mats, |b| info[b].0, |b, corners, uv| {
            let uv = anim_uv(uv);
            let (_, opaque, dyed, blend) = info[b];
            // A sub-texel face on a translucent part is a flat tint from inside (the slime's
            // inside-out jelly cube): dithered it would be solid and hide what is inside.
            if blend && dither.is_some() && (uv[2] - uv[0]).abs() < 1.0 && (uv[3] - uv[1]).abs() < 1.0 {
                return;
            }
            let tex = match &dither {
                Some(dt) if blend => dt,
                _ if layer == 0 && opaque => &opaque_tex,
                _ => &cutout_tex,
            };
            // Bedrock's `*_change_color` materials tint by the entity's colour (a sheep's wool).
            let dyed_tint = match dye {
                Some(c) if dyed => mul_rgb(tint, c),
                _ => tint,
            };
            if any_glow {
                // Emissive-alpha bones with no glow texels of their own are lit whole.
                d.set_light(if glow[b] == 1 && !has_g { FULL } else { light });
            }
            if let (true, Some((undyed, wool))) = (dyed, split.as_ref()) {
                let (a, ma, _) = draw_face(&mut *d, undyed, corners.map(place), uv, geo_size, tint);
                let (w, mw, _) = draw_face(&mut *d, wool, corners.map(place), uv, geo_size, dyed_tint);
                n += a + w;
                refused += ma + mw;
                return;
            }
            let (drawn, miss, _) = draw_face(&mut *d, tex, corners.map(place), uv, geo_size, dyed_tint);
            n += drawn;
            refused += miss;
        });
        if has_g && any_glow {
            let gkey = format!("{low}__g");
            {
                let gtex = tex_for(&gkey, &loaded.own_textures, false);
                d.set_light(FULL);
                geo.mesh_with(&mats, |b| info[b].0 || glow[b] == 0, |_, corners, uv| {
                    let uv = anim_uv(uv);
                    let (drawn, _, _) = draw_face(&mut *d, &gtex, corners.map(place), uv, geo_size, tint);
                    n += drawn;
                });
            }
        }
        if any_glow {
            d.set_light(light);
        }
    }
    if over_light {
        d.set_light(entry_light);
    }
    (n, refused)
}

/// Draws item `id` in a mob's hand. Java (`ItemInHandLayer`) takes the posed arm, turns -90
/// about x and 180 about y and moves (±1, 2, -10) px to the hand; Java's model space is
/// this geometry's with x and y flipped (`D`) about the 24 px line. None when the geometry has no
/// such arm.
/// The last held item's matrix was mirrored (for the log).
static HELD_MIRROR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static HELD_DET: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

fn draw_held(
    host: &dyn ClientHost,
    d: &mut dyn mod_api::BlockEntityDrawContext,
    g: &geo::Geometry,
    pose: &crate::pose::Pose,
    base: &geo::Mat4,
    id: &str,
    stack: Option<&mod_api::ItemStack>,
    left: bool,
) -> Option<bool> {
    let names: &[&str] = if left { &["leftarm", "left_arm", "leftitem"] } else { &["rightarm", "right_arm", "rightitem"] };
    let b = names.iter().find_map(|n| g.by_key.get(*n).copied())?;
    let arm = g.bone_matrices(pose)[b];
    let pivot = g.bones[b].pivot;
    // Java's model space against this geometry's: x and y flipped (Java's right arm at x -5 is
    // +5 here, y runs down from the 24 px line), z the same (both face -z).
    // ANS_HELD=<x>,<y>,<z>,<mirror 0/1>: try other flips without a rebuild.
    // ANS_HELD=<x>,<y>,<z>,<mirror>,<x turn>,<y turn>
    static HELD_ENV: std::sync::OnceLock<([f64; 3], bool, [f32; 2])> = std::sync::OnceLock::new();
    let (flip, use_mirror, turn) = *HELD_ENV.get_or_init(|| {
        let v: Vec<f64> = std::env::var("ANS_HELD").unwrap_or_default().split(',').filter_map(|x| x.trim().parse().ok()).collect();
        let turn = if v.len() >= 6 { [v[4] as f32, v[5] as f32] } else { [-90.0, 180.0] };
        if v.len() >= 4 { ([v[0], v[1], v[2]], v[3] != 0.0, turn) } else { ([-1.0, -1.0, 1.0], true, turn) }
    });
    let d_flip = geo::Mat4::scale(flip.map(|v| v as f32));
    let side = if left { -1.0 } else { 1.0 };
    let f = base
        .mul(&arm)
        .mul(&geo::Mat4::translate(pivot))
        .mul(&d_flip)
        .mul(&geo::Mat4::euler_zyx([turn[0], 0.0, 0.0]))
        .mul(&geo::Mat4::euler_zyx([0.0, turn[1], 0.0]))
        .mul(&geo::Mat4::translate([side, 2.0, -10.0]))
        .mul(&geo::Mat4::scale([16.0, 16.0, 16.0]));
    let mut m = f.0;
    // A mirrored matrix (negative determinant) has no axis and angle: take the mirror out of
    // x, draw the item mirrored back in x.
    let det = m[0][0] * (m[1][1] * m[2][2] - m[2][1] * m[1][2]) - m[1][0] * (m[0][1] * m[2][2] - m[2][1] * m[0][2]) + m[2][0] * (m[0][1] * m[1][2] - m[1][1] * m[0][2]);
    let mirror = use_mirror && det < 0.0;
    HELD_DET.store((det * 1000.0) as i64, std::sync::atomic::Ordering::Relaxed);
    if mirror {
        m[0] = [-m[0][0], -m[0][1], -m[0][2], m[0][3]];
    }
    HELD_MIRROR.store(mirror, std::sync::atomic::Ordering::Relaxed);
    let k = (m[0][0] * m[0][0] + m[0][1] * m[0][1] + m[0][2] * m[0][2]).sqrt();
    if !(k > 1e-6) {
        return Some(false);
    }
    // Rotation part to axis and angle.
    let r = |c: usize, row: usize| m[c][row] / k;
    let tr = r(0, 0) + r(1, 1) + r(2, 2);
    let angle = ((tr - 1.0) / 2.0).clamp(-1.0, 1.0).acos();
    let mut axis = [r(1, 2) - r(2, 1), r(2, 0) - r(0, 2), r(0, 1) - r(1, 0)];
    let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    if len > 1e-4 {
        axis = axis.map(|a| a / len);
    } else if angle > 3.0 {
        // 180 degrees: the axis is the column of R + I with the largest diagonal.
        let i = (0..3).max_by(|&a, &b| r(a, a).partial_cmp(&r(b, b)).unwrap()).unwrap();
        let col = [r(i, 0), r(i, 1), r(i, 2)];
        let mut v = col;
        v[i] += 1.0;
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
        axis = v.map(|a| a / l);
    } else {
        axis = [0.0, 1.0, 0.0];
    }
    // The server's own stack has the components (enchantments, a potion, a banner's patterns).
    let stack = match stack {
        Some(st) => st.clone(),
        None => {
            let (ns, path) = id.split_once(':').unwrap_or(("minecraft", id));
            mod_api::ItemStack::of(host.item_key(&mod_api::Identifier::from_parts(ns, path).ok()?)?)
        }
    };
    let ctx = if left { mod_api::ItemDisplayContext::ThirdPersonLeftHand } else { mod_api::ItemDisplayContext::ThirdPersonRightHand };
    d.push();
    d.translate([m[3][0], m[3][1], m[3][2]]);
    d.rotate_about(axis, angle.to_degrees(), [0.0; 3]);
    // Not mirrored back: a negative scale turns the item's normals inside out (drawn black);
    // an item drawn unmirrored differs only in handedness.
    d.scale([k, k, k]);
    let ok = d.item(&stack, ctx, None, 0);
    d.pop();
    Some(ok)
}

/// `render_living_pre`: draws an A&S mob in vanilla's place. `Flow::Continue` leaves vanilla's.
pub fn render_living(host: &dyn ClientHost, event: &mut mod_api::RenderLivingPreEvent<'_>) -> Flow {
    let e = event.entity;
    // Any rider drawn, players and mobs A&S doesn't cover too, tells its mount.
    if let Some(v) = host.entity(e.id).and_then(|x| x.vehicle(host)) {
        note_rider(v.id(), e.id, bedrock_id(e.kind));
    }
    if e.kind == "minecraft:player" || !mobs_on(host) {
        return Flow::Continue;
    }
    let guard = crate::LOADED.lock().unwrap();
    let Some(loaded) = guard.as_ref() else { return Flow::Continue };
    let id = bedrock_id(e.kind);
    if !loaded.pack.entities.contains_key(id) {
        return Flow::Continue;
    }
    let mut mobs_guard = MOBS.lock().unwrap();
    let mobs = mobs_guard.get_or_insert_with(|| Mobs { views: HashMap::new(), unknown: BTreeMap::new(), calls: 0, start: Instant::now(), server_seen: false, swept: 0.0 });
    mobs.calls += 1;
    let now = mobs.start.elapsed().as_secs_f64();
    let calls = mobs.calls;
    // Once a second: forget mobs not drawn for 5 s, and the server stops reading them.
    if now - mobs.swept > 1.0 {
        mobs.swept = now;
        mobs.views.retain(|_, v| now - v.seen < 5.0);
        *WANTED.lock().unwrap() = mobs.views.keys().copied().collect();
    }

    // The client entity's state.
    let ent = host.entity(e.id);
    let get = |f: &dyn Fn(mod_api::EntityRef) -> Option<bool>| ent.and_then(|x| f(x)).unwrap_or(false);
    let kind_of = |x: mod_api::EntityRef| -> String { x.kind(host).map(|k| k.id(host).to_string()).unwrap_or_default() };
    let synced = SYNCED.lock().unwrap().as_ref().and_then(|m| m.get(&e.id).cloned());
    if synced.is_some() && !mobs.server_seen {
        mobs.server_seen = true;
        debug("mobs: server data arrives");
    }
    let cam = host.camera();
    let time = host.clock();
    // What the client cannot read for another entity, the server read (`derive_state`).
    let synced_ref = synced.clone();
    let sv = |k: &str| synced_ref.as_ref().is_some_and(|s| s.get(k).is_some_and(|v| v.truthy()));
    let sv_pose: Option<&'static str> = synced.as_ref().and_then(|s| s.get("sv_pose")).and_then(|v| v.as_str()).and_then(|p| POSES.iter().copied().find(|x| *x == p));
    // Only the animation reads velocity, water, lava, crouch, sprint, vehicle and riders: they are
    // read below when it updates, not on the draws the level of detail skips. What every draw
    // shows (flames, shadow, name, leash) is read here.
    let mut mh = MobHost {
        host,
        level: ent.and_then(|x| x.level(host)).or_else(|| host.level(host.dimension())),
        kind: e.kind,
        r: e,
        t: now,
        pos: ent.and_then(|x| x.position(host)).unwrap_or([0.0; 3]),
        vel: [0.0; 3],
        in_water: false,
        in_lava: false,
        under_water: false,
        on_fire: get(&|x| x.is_on_fire(host)) || sv("sv_on_fire"),
        invisible: get(&|x| x.is_invisible(host)) || sv("sv_invisible"),
        crouching: false,
        sprinting: false,
        pose: ent.and_then(|x| x.pose(host)).or(sv_pose).unwrap_or("standing"),
        vehicle: String::new(),
        riders: Vec::new(),
        leashed: ent.and_then(|x| x.leash_holder(host)).is_some_and(|h| !matches!(h, mod_api::LeashHolder::Unleashed)) || sv("sv_leashed"),
        camera: cam.as_ref().map(|c| [c.position[0], c.position[1], c.position[2]]),
        time_of_day: time.map(|c| (c.day_time + 6000).rem_euclid(24000) as f64 / 24000.0).unwrap_or(0.5),
        moon_phase: time.map(|c| ((c.day_time / 24000) % 8) as f64).unwrap_or(0.0),
        biome: None,
        in_rain: false,
        yaw_speed: 0.0,
        synced,
        pivots: HashMap::new(),
        swell: None,
        armor_color: [None; 4],
    };

    let view = match mobs.views.get_mut(&e.id) {
        Some(v) if v.kind == e.kind => v,
        _ => {
            let Some(runner) = Runner::for_entity(loaded.pack.clone(), id) else { return Flow::Continue };
            let mut pivots = HashMap::new();
            for g in runner.def().geometry.values() {
                if let Some(geo) = loaded.pack.geometries.get(g) {
                    for b in &geo.bones {
                        pivots.entry(b.key.clone()).or_insert(b.pivot.map(|n| n as f64));
                    }
                }
            }
            mobs.views.insert(e.id, MobView { kind: e.kind.to_string(), runner, last: Instant::now(), seen: now, pivots, cache: None, riders: Default::default(), skipped: 0, skipped_dt: 0.0, swell: 0.0, biome: None, yaw: (f64::NAN, 0.0), p_prev: [f64::NAN; 3], p_cur: [f64::NAN; 3], armor: Default::default(), ground: None });
            // The server reads a new mob on its next tick, not after the next sweep.
            {
                let mut w = WANTED.lock().unwrap();
                if !w.contains(&e.id) {
                    w.push(e.id);
                }
            }
            mobs.views.get_mut(&e.id).unwrap()
        }
    };
    let dt = view.last.elapsed().as_secs_f64().min(0.1);
    view.last = Instant::now();
    view.seen = now;
    // Java hides an invisible mob's body but keeps its armour and held items (and shows the body
    // faintly to spectators): vanilla's own draw does all of it.
    if mh.invisible {
        view.cache = None;
        if let Some(m) = EXTRAS.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            m.remove(&e.id);
        }
        return Flow::Continue;
    }
    if mh.pos != view.p_cur {
        view.p_prev = if view.p_cur[0].is_nan() { mh.pos } else { view.p_cur };
        view.p_cur = mh.pos;
        // Java's shadow lies on the blocks below, whether or not the mob stands on them.
        let [x, y, z] = mh.pos;
        let r = 0.2;
        view.ground = ent.and_then(|x| x.level(&*host)).and_then(|l| l.collision_boxes(&*host, [x - r, y - 3.0, z - r, x + r, y + 0.05, z + r])).and_then(|b| {
            b.iter().map(|b| b[4]).filter(|t| *t <= y + 0.05).fold(None, |m: Option<f64>, t| Some(m.map_or(t, |m| m.max(t))))
        });
    }
    let p_lerp = {
        let t = e.partial.clamp(0.0, 1.0) as f64;
        let (a, b) = (view.p_prev, view.p_cur);
        // A jump (a teleport) is not slid across.
        if (b[0] - a[0]).abs() + (b[1] - a[1]).abs() + (b[2] - a[2]).abs() > 4.0 { b } else { [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t] }
    };
    if let Some(dir) = mh.synced("swelling_dir").map(|v| v.num()) {
        // One fuse tick a game tick (a 30-tick fuse), held within the half second the
        // server's last read can lag.
        let target = mh.synced("swell_amount").map(|v| v.num()).unwrap_or(0.0);
        view.swell = (view.swell + dir * dt * 20.0 / 30.0).clamp((target - 0.34).max(0.0), (target + 0.34).min(1.0));
        mh.swell = Some(view.swell);
    }
    // Animation level of detail: a far mob's animation updates every 2nd to 4th draw (its
    // time still advances by the whole span), reusing the last pose in between. Within 16
    // blocks (8 above 60 FPS), and while hurt or dying, every draw.
    let dist2 = mh.camera.map(|c| (0..3).map(|k| (c[k] - mh.pos[k]).powi(2)).sum::<f64>()).unwrap_or(0.0);
    let every = if e.hurt_time > 0 || e.death_time > 0 || LOD_OFF.load(std::sync::atomic::Ordering::Relaxed) {
        1
    } else if dist2 < 8.0 * 8.0 {
        1
    } else if dist2 < 16.0 * 16.0 {
        // 8-16 blocks: every 2nd draw only while frames come faster than 60 a second, so the
        // animation still updates at least 60 times a second.
        if dt < 1.0 / 60.0 { 2 } else { 1 }
    } else if dist2 < 32.0 * 32.0 {
        2
    } else if dist2 < 48.0 * 48.0 {
        3
    } else {
        4
    };
    view.skipped += 1;
    view.skipped_dt += dt;
    if view.cache.is_none() || view.skipped >= every {
        let dt = view.skipped_dt.min(0.25);
        view.skipped = 0;
        view.skipped_dt = 0.0;
        mh.vel = ent.and_then(|x| x.velocity(host)).unwrap_or([0.0; 3]);
        mh.in_water = get(&|x| x.is_in_water(host)) || sv("sv_in_water");
        mh.in_lava = get(&|x| x.is_in_lava(host)) || sv("sv_in_lava");
        mh.under_water = get(&|x| x.is_under_water(host)) || sv("sv_under_water");
        mh.crouching = get(&|x| x.is_crouching(host)) || sv("sv_crouching");
        mh.sprinting = get(&|x| x.is_sprinting(host)) || sv("sv_sprinting");
        let block = mh.pos.map(|c| c.floor() as i32);
        if view.biome.as_ref().map_or(true, |(at, b)| *at != block || b.is_none()) {
            view.biome = Some((block, ent.and_then(|x| crate::biome_at(host, x))));
        }
        mh.biome = view.biome.as_ref().and_then(|(_, b)| b.clone());
        mh.in_rain = mh.synced("sv_in_rain").is_some();
        let yaw = e.body_yaw as f64;
        if view.yaw.0.is_finite() && dt > 0.0 {
            let d = (yaw - view.yaw.0 + 540.0).rem_euclid(360.0) - 180.0;
            view.yaw.1 += (d / dt - view.yaw.1) * (dt * 15.0).min(1.0);
        }
        view.yaw.0 = yaw;
        mh.yaw_speed = view.yaw.1;
        mh.vehicle = ent.and_then(|x| x.vehicle(host)).map(kind_of).unwrap_or_default();
        mh.riders = {
            // The server's copy covers riders this client doesn't draw.
            let r = riders_of(e.id);
            let server: Vec<String> = synced_ref.as_ref().and_then(|s| s.get("sv_riders")).and_then(|v| v.as_str()).map(|r| r.split(',').map(str::to_string).collect()).unwrap_or_default();
            if view.riders != (r.clone(), server.clone()) {
                debug(&format!("riders of {} #{}: drawn {r:?}, server {server:?}", e.kind, e.id));
                view.riders = (r.clone(), server.clone());
            }
            if r.is_empty() { server } else { r }
        };
        mh.pivots = std::mem::take(&mut view.pivots);
        let r = &mut view.runner;
        let swing = swing_progress(e.id);
        r.set_var("attack_time", swing);
        r.set_var("variable.attack_time", swing);
        // Bedrock's engine sets the llamas' carpet as `v.DecorTextureIndex` (0 none, then
        // white..black, dye order); Java names it as the body item.
        if matches!(e.kind, "minecraft:llama" | "minecraft:trader_llama" | "llama" | "trader_llama") {
            const COLORS: [&str; 16] = ["white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "black"];
            let body = mh.synced("body").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let c = body.rsplit(':').next().unwrap_or("").strip_suffix("_carpet").and_then(|c| COLORS.iter().position(|x| *x == c));
            r.set_var("decortextureindex", c.map_or(0.0, |i| i as f64 + 1.0));
        }
        let mut pose = r.frame(&mut mh, dt);
        crate::queue_sounds(r, Some(mh.pos));
        // A&S's mooshroom draws at 0.01 and scales `root` and `head` back up 100x; its head sits
        // under `root`, so inheriting both made it 100x too big (the screen filled red). Keep
        // the head's own scale at 1 when `root` already carries the 100x.
        if pose.bones.get("root").is_some_and(|t| t.scale[1] >= 50.0) {
            if let Some(h) = pose.bones.get_mut("head") {
                if h.scale[1] >= 50.0 {
                    h.scale = [1.0; 3];
                }
            }
        }
        // Java keeps the red flash through the death fall; A&S's hurt colours flash white then.
        r.hurt = e.hurt_time > 0 || e.death_time > 0;
        r.burning = mh.on_fire;
        let draws = r.render(&mut mh);
        let scale = r.def().scale.clone().map(|p| r.eval(&mut mh, &p).num()).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0) as f32;
        // Bedrock shrinks a baby through its behaviour pack (`minecraft:scale`, 0.5 for nearly
        // every mob), which A&S's scale script multiplies on (the chicken's `(q.is_baby+1)*` undoes
        // it for its own small baby model). Java's render state only says it's a baby.
        let scale = if e.baby { scale * baby_scale(e.kind) } else { scale * adult_scale(e.kind) };
        view.pivots = std::mem::take(&mut mh.pivots);
        for (k, n) in std::mem::take(&mut view.runner.unknown_queries) {
            *mobs.unknown.entry(k).or_default() += n;
        }
        view.cache = Some((pose, draws, scale));
    }
    let Some((pose, draws, scale)) = view.cache.as_ref() else { return Flow::Continue };
    let scale = *scale;
    if draws.is_empty() {
        return Flow::Continue;
    }

    // The draw context stands at the feet, turned with the body (+z ahead, +x the mob's left,
    // blocks); A&S's models face -z in pixels, so they are turned half round. Java tips a dying
    // mob onto its side over its first 20 death ticks (`LivingEntityRenderer.setupRotations`).
    let s = scale / 16.0;
    let mut base = geo::Mat4::scale([s, s, s]).mul(&geo::Mat4::euler_zyx([0.0, 180.0, 0.0]));
    if e.death_time > 0 {
        let f = ((e.death_time as f32 + e.partial - 1.0) / 20.0 * 1.6).max(0.0).sqrt().min(1.0);
        base = geo::Mat4::euler_zyx([0.0, 0.0, f * 90.0]).mul(&base);
    }
    let tint = if e.hurt_time > 0 || e.death_time > 0 { 0xFF8080 } else { 0xFFFFFF };
    let dye = mh.synced("color").map(|c| DYES[(c.num() as usize).min(15)]).filter(|c| *c != DYES[0]);
    let mut report = Vec::new();
    let (mut total, mut refused_all) = (0, 0);
    // Report every kind once (after 40 frames, when its state has settled), then every 2000 calls.
    let first_report = {
        static SEEN_KIND: Mutex<Option<std::collections::HashMap<String, u32>>> = Mutex::new(None);
        let mut g = SEEN_KIND.lock().unwrap_or_else(|p| p.into_inner());
        let m = g.get_or_insert_with(Default::default);
        // Looked up by &str first: the kind's String is made once, not every draw.
        if !m.contains_key(e.kind) {
            m.insert(e.kind.to_string(), 0);
        }
        let c = m.get_mut(e.kind).unwrap();
        *c = c.saturating_add(1);
        *c == 40
    };
    let log_now = calls % 2000 == 1 || first_report;
    let stencil_written = {
        // One key buffer for every material, not a `format!` each.
        let mut key = String::from("#");
        draws.iter().any(|dr| {
            dr.materials.iter().any(|(_, m)| {
                key.truncate(1);
                key.push_str(m);
                loaded.materials.get(&key).is_some_and(|s| s == "w")
            })
        })
    };
    // Non-black overlays as world-pass quads (`flash_quads`), once the masks are loaded.
    let masks = mob_masks(host);
    let flash = !*FLASH_OFF && masks.is_some() && draws.iter().any(|dr| flash_color(dr.overlay).is_some() || flash_color(dr.hurt).is_some());
    let mut flash_out: Vec<([[f64; 3]; 4], u32)> = Vec::new();
    let flash_light = flash_brightness(event.draw.light(), mh.time_of_day);
    for dr in draws.iter() {
        let Some(g) = loaded.pack.geometries.get(&dr.geometry).cloned() else { continue };
        let (n, refused) = draw_mob(&mut *event.draw, loaded, &g, &pose, dr, &|p| base.point(p), tint, dye, stencil_written, flash);
        if flash {
            let bright = if dr.full_bright { 1.0 } else { flash_light };
            let colors: Vec<u32> = [flash_color(dr.overlay), flash_color(dr.hurt)].into_iter().flatten().map(|c| flash_argb(c, bright)).collect();
            if !colors.is_empty() && n > 0 {
                let yaw = (e.body_yaw as f64).to_radians();
                let (cy, sy) = (yaw.cos(), yaw.sin());
                // The draw's frame (feet, +x the mob's left, +z ahead) to the world.
                let to_world = |p: [f32; 3]| -> [f64; 3] {
                    let l = base.point(p);
                    let (lx, ly, lz) = (l[0] as f64, l[1] as f64, l[2] as f64);
                    [p_lerp[0] + lx * cy - lz * sy, p_lerp[1] + ly, p_lerp[2] + lx * sy + lz * cy]
                };
                let mats = g.bone_matrices(&pose);
                flash_quads(loaded, masks.unwrap(), &g, &mats, dr, &to_world, &colors, mh.camera, &mut flash_out);
            }
        }
        total += n;
        refused_all += refused;
        if log_now {
            report.push(format!("{} {} {:?} {:?}: {n}/{refused}", dr.controller.rsplit('.').next().unwrap_or(""), dr.geometry.rsplit('.').next().unwrap_or(""), dr.textures, dr.materials.iter().map(|(p, m)| format!("{p}={m}:{}", loaded.materials.get(m).map_or("?", |k| k.as_str()))).collect::<Vec<_>>()));
        }
    }
    // Worn armour (zombies, skeletons, piglins...): the client knows each mob's equipment.
    // Drawn on the A&S-posed bones as the player's (`draw_armor`); hiding vanilla's model hid
    // vanilla's armour with it.
    if total > 0 {
        if let Some(x) = ent {
            let l = mod_api::LivingRef::new(x);
            let mut mv = crate::Moves::default();
            use mod_api::EquipmentSlot as Slot;
            let server = worn(e.id).unwrap_or_default();
            for (i, (slot, name)) in [(Slot::Head, "head"), (Slot::Chest, "chest"), (Slot::Legs, "legs"), (Slot::Feet, "feet")].into_iter().enumerate() {
                // The client's copy has no components for a mob (and can be empty): the integrated
                // server's stack has them; the server's NBT (synced) names it.
                let st = server[i].clone().or_else(|| l.equipment(host, slot));
                let synced = mh.synced(name).and_then(|v| v.as_str()).map(str::to_string);
                // The better of the client's copy and the server's NBT (either can be empty).
                let a = st.as_ref().map_or(-2.0, |st| crate::armor_texture_type(&crate::item_id(st)));
                let b = synced.as_deref().filter(|id| !id.is_empty()).map_or(-2.0, crate::armor_texture_type);
                mv.armor_ids[i] = a.max(b);
                mv.armor_glint[i] = st.as_ref().is_some_and(crate::has_foil);
                mv.armor_trim[i] = st.as_ref().and_then(crate::armor_trim);
                mv.armor_color[i] = st.as_ref().and_then(|st| {
                    let rgb = crate::dyed_color(st).or_else(|| crate::item_id(st).contains("leather_").then_some(0xA06540))?;
                    Some([((rgb >> 16) & 255) as f64 / 255.0, ((rgb >> 8) & 255) as f64 / 255.0, (rgb & 255) as f64 / 255.0])
                });
                if mv.armor_color[i].is_none() && synced.as_deref().is_some_and(|id| id.contains("leather_")) {
                    mv.armor_color[i] = Some([0xA0 as f64 / 255.0, 0x65 as f64 / 255.0, 0x40 as f64 / 255.0]);
                }
            }
            {
                static SEEN: Mutex<Option<std::collections::HashSet<i64>>> = Mutex::new(None);
                let mut g = SEEN.lock().unwrap_or_else(|p| p.into_inner());
                let set = g.get_or_insert_with(Default::default);
                if set.len() < 200 && mh.synced.as_ref().is_some_and(|m| !m.is_empty()) && set.insert(e.id as i64) {
                    let keys: Vec<String> = mh.synced.as_ref().map(|m| m.iter().map(|(k, v)| format!("{k}={v:?}")).collect()).unwrap_or_default();
                    debug(&format!("mob equipment {} #{}: armour {:?} synced [{}] det {}", e.kind, e.id, mv.armor_ids, keys.join(", "), HELD_DET.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1000.0));
                }
            }
            if mv.armor_ids.iter().any(|&t| t >= 0.0) {
                // A&S scales some vanilla-named mob bones to zero and draws its own; armour
                // hangs off those names, so keep their turns but not their zero scale.
                let mut apose = pose.clone();
                for k in ["root", "waist", "body", "head", "rightarm", "leftarm", "rightleg", "leftleg"] {
                    if let Some(t) = apose.bones.get_mut(k) {
                        t.scale = [1.0; 3];
                    }
                }
                apose.bones.retain(|k, _| !k.starts_with("armor_"));
                // The mob's own posed bones (first geometry that has a head).
                let rig_geo = draws.iter().filter_map(|dr| loaded.pack.geometries.get(&dr.geometry)).find(|g| g.bones.iter().any(|b| b.key == "head")).cloned();
                // A&S's 3D worn armour (its `minecraft:<tier>_<piece>` attachables, for wearers
                // that are not players), hung on the mob's bones as on the player
                // (`draw_worn_piece`). A slot that draws nothing that way (no such attachable,
                // or bones the mob lacks) keeps the flat Java piece below.
                let mut flat = mv;
                let mut worn3d = [0u32; 4];
                mh.armor_color = mv.armor_color;
                if let Some(g) = rig_geo.as_ref() {
                    let pmats = g.bone_matrices(&apose);
                    for s in 0..4 {
                        let Some(id) = crate::worn_armor_attachable(s, mv.armor_ids[s], false) else {
                            view.armor[s] = None;
                            continue;
                        };
                        if view.armor[s].as_ref().map_or(true, |(have, _)| *have != id) {
                            view.armor[s] = loaded.pack.attachables.get(&id).cloned().map(|def| (id.clone(), Runner::new(loaded.pack.clone(), def)));
                        }
                        let Some((_, r)) = view.armor[s].as_mut() else { continue };
                        r.eval_setup(view.runner.vars_mut(), &mut mh);
                        crate::set_worn_vars(r, s, &mv);
                        let apiece = r.frame(&mut mh, dt);
                        let adraws = r.render(&mut mh);
                        let n = crate::draw_worn_piece(&mut *event.draw, loaded, s, &mv, &apiece, &adraws, g, &pmats, &base, false, &mut |_, _, _, _, _| {});
                        worn3d[s] = n;
                        if n > 0 {
                            flat.armor_ids[s] = -2.0;
                            total += n;
                        }
                    }
                } else {
                    view.armor = Default::default();
                }
                let rig_mats = rig_geo.as_ref().map(|g| g.bone_matrices(&pose));
                let rig = |k: &str| -> Option<geo::Mat4> {
                    let g = rig_geo.as_ref()?;
                    let i = g.bones.iter().position(|b| b.key == k)?;
                    let m = rig_mats.as_ref()?[i];
                    // A bone A&S scaled away (it draws its own) can't carry armour.
                    ((0..3).any(|c| m.0[c][0].abs() > 1e-3 || m.0[c][1].abs() > 1e-3 || m.0[c][2].abs() > 1e-3)).then_some(m)
                };
                let rig_ref: Option<&dyn Fn(&str) -> Option<geo::Mat4>> = if rig_geo.is_some() { Some(&rig) } else { None };
                let (n, refused) = crate::draw_armor(&mut *event.draw, loaded, &flat, &apose, &base, rig_ref);
                {
                    static ARM_LOG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                    if ARM_LOG.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 12 {
                        let sc: Vec<String> = ["body", "head", "rightarm", "leftleg"].iter().map(|k| format!("{k}={:?}", pose.bones.get(*k).map(|t| t.scale))).collect();
                        let ids: Vec<&str> = view.armor.iter().map(|a| a.as_ref().map_or("-", |(id, _)| id.as_str())).collect();
                        debug(&format!("mob armour {} {:?}: 3d {:?} {:?} trim {:?}; flat {n} drawn {refused} refused; pose scale {}", e.kind, mv.armor_ids, ids, worn3d, mv.armor_trim, sc.join(" ")));
                    }
                }
                total += n;
                refused_all += refused;
            } else {
                view.armor = Default::default();
            }
        }
    }
    // Held items (the server's NBT names them): drawn as Java's `ItemInHandLayer` would, from
    // the arm A&S posed.
    let mut held_report = String::new();
    if total > 0 {
        let server = worn(e.id).unwrap_or_default();
        for (slot, left) in [("mainhand", false), ("offhand", true)] {
            let id = mh.synced(slot).and_then(|v| v.as_str()).unwrap_or("").to_string();
            if id.is_empty() {
                continue;
            }
            for dr in draws.iter() {
                let Some(g) = loaded.pack.geometries.get(&dr.geometry).cloned() else { continue };
                let stack = server[if left { 5 } else { 4 }].as_ref().filter(|st| crate::item_id(st) == id);
                if let Some(ok) = draw_held(host, &mut *event.draw, &g, &pose, &base, &id, stack, left) {
                    held_report = format!(" held {id}: {ok} mirrored {}", HELD_MIRROR.load(std::sync::atomic::Ordering::Relaxed));
                    break;
                }
            }
        }
    }
    // Cancelling vanilla's render also drops what its dispatcher draws after the model: the
    // flames, shadow, name tag and leash. The flames here, the rest in `draw_extras`.
    if total > 0 {
        let dims = ent.and_then(|x| x.dimensions(host)).unwrap_or([0.6, 1.8]);
        if mh.on_fire {
            if let Some(c) = cam.as_ref() {
                // The camera's direction from the mob, in the body's frame (+x its left, +z ahead).
                let d = [c.position[0] - p_lerp[0], c.position[2] - p_lerp[2]];
                let b = (e.body_yaw as f64).to_radians();
                let (lx, lz) = (d[0] * b.cos() + d[1] * b.sin(), -d[0] * b.sin() + d[1] * b.cos());
                draw_flames(&mut *event.draw, dims[0] as f32, dims[1] as f32, [lx as f32, lz as f32], c.yaw, e.body_yaw);
            }
        }
        let dist2 = mh.camera.map_or(0.0, |c| (c[0] - p_lerp[0]).powi(2) + (c[1] - p_lerp[1]).powi(2) + (c[2] - p_lerp[2]).powi(2));
        let mut extra = Extra { at: p_lerp, width: dims[0], height: dims[1], shadow: view.ground.filter(|_| dist2 < 48.0 * 48.0), name: None, leash: None, flash: std::mem::take(&mut flash_out) };
        if let Some(name) = e.custom_name.filter(|n| !n.is_empty()) {
            let shown = ent.and_then(|x| x.custom_name_visible(host)).unwrap_or(false)
                || mh.synced("sv_name_visible").is_some_and(|v| v.truthy())
                || matches!(host.crosshair_target(), Some(mod_api::CrosshairTarget::Entity { entity, .. }) if entity.id() == e.id);
            if shown && dist2 < 64.0 * 64.0 {
                extra.name = Some(name.to_string());
            }
        }
        if mh.leashed {
            // The client's own leash link first (it arrives with the leash packet), the server's
            // read (every 10 ticks) when the client has none.
            let client = ent.and_then(|x| x.leash_holder(host));
            let holder = match client {
                Some(mod_api::LeashHolder::Entity(h)) => Some(h),
                _ => mh.synced("sv_leash_to").map(|v| v.num() as u32).and_then(|id| host.entity(id)),
            };
            let to = holder.and_then(|h| rope_hold_position(host, h, e.partial));
            let knot = match client {
                Some(mod_api::LeashHolder::Knot(p)) => Some([p[0] as f64 + 0.5, p[1] as f64 + 0.5, p[2] as f64 + 0.5]),
                _ => None,
            };
            let knot = knot.or_else(|| mh.synced("sv_leash_knot").and_then(|v| v.as_str().map(str::to_string)).and_then(|k| {
                let v: Vec<f64> = k.split(',').filter_map(|x| x.parse().ok()).collect();
                (v.len() == 3).then(|| [v[0] + 0.5, v[1] + 0.5, v[2] + 0.5])
            }));
            // Java's `Entity.getLeashOffset`: eye height up, 0.4 of the width ahead, turned with the body.
            let eye = ent.and_then(|x| x.eye_height(host)).map(|v| v as f64).unwrap_or(dims[1] as f64 * 0.85);
            let b = (e.body_yaw as f64).to_radians();
            let ahead = dims[0] as f64 * 0.4;
            let from = [p_lerp[0] - b.sin() * ahead, p_lerp[1] + eye, p_lerp[2] + b.cos() * ahead];
            extra.leash = to.or(knot).map(|to| (from, to));
        }
        EXTRAS.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).insert(e.id, (Instant::now(), extra));
    }
    if log_now {
        debug(&format!("mob {} #{} ({} drawn, {} refused, scale {scale:.2}, pose {}, walk {:.2}{held_report}): {}", e.kind, e.id, total, refused_all, mh.pose, e.walk_speed, report.join(" | ")));
    }

    if calls % 6000 == 3000 {
        let mut v: Vec<_> = mobs.unknown.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1));
        let list: Vec<String> = v.iter().map(|(k, n)| format!("{k} {n}")).collect();
        debug(&format!("mob unanswered queries ({}): {}", list.len(), list.join(", ")));
    }
    if total == 0 {
        return Flow::Continue;
    }
    Flow::Cancel
}

/// What a mob's frame leaves for the world pass: its shadow, name tag and leash.
#[derive(Clone)]
struct Extra {
    at: [f64; 3],
    width: f64,
    height: f64,
    /// The ground's height under the mob, when there is a shadow to lay on it.
    shadow: Option<f64>,
    name: Option<String>,
    leash: Option<([f64; 3], [f64; 3])>,
    /// Colour-overlay flash quads (`flash_quads`): world corners and ARGB.
    flash: Vec<([[f64; 3]; 4], u32)>,
}

/// Kept a moment (not taken each frame): the world pass can come before a frame's mobs.
static EXTRAS: Mutex<Option<HashMap<u32, (Instant, Extra)>>> = Mutex::new(None);

/// Java's burning entity (`EntityRenderDispatcher.renderFlame`): `fire_0` and `fire_1` stacked
/// up the body, each 0.45 higher and 0.9 as wide, turned to the camera, lit fully.
fn draw_flames(d: &mut dyn mod_api::BlockEntityDrawContext, width: f32, height: f32, to_cam: [f32; 2], cam_yaw: f32, body_yaw: f32) {
    let s = width * 1.4;
    let mut h = height / s;
    // Turned to face the camera (Java turns by the camera's yaw; this draw is turned with the
    // body, so the camera's direction is taken in the body's frame).
    let len = (to_cam[0] * to_cam[0] + to_cam[1] * to_cam[1]).sqrt().max(1e-4);
    let (tx, tz) = (to_cam[0] / len, to_cam[1] / len);
    {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 600 == 0 {
            debug(&format!("flames: cam yaw {cam_yaw:.1} body yaw {body_yaw:.1} to cam {tx:.2},{tz:.2} size {width:.2}x{height:.2}"));
        }
    }
    // Across the view (Java's +x after its turn), and away from the camera (its +z).
    let (right, fwd) = ([tz, 0.0, -tx], [-tx, 0.0, -tz]);
    let at = |x: f32, y: f32, z: f32| [(right[0] * x + fwd[0] * z) * s, y * s, (right[2] * x + fwd[2] * z) * s];
    let light = d.light();
    d.set_light(240 | (240 << 8));
    let (mut x, mut y, mut z) = (0.5f32, 0.0f32, 0.3 - (h as i32) as f32 * 0.02);
    let mut i = 0;
    while h > 0.0 && i < 32 {
        let sprite = if i % 2 == 0 { "block/fire_0" } else { "block/fire_1" };
        // Top left, bottom left, bottom right, top right as the camera sees it (its left is +x).
        // Both windings, whichever way the quad's culling faces.
        let (a, b, c, e) = (at(x, 1.4 - y, z), at(x, -y, z), at(-x, -y, z), at(-x, 1.4 - y, z));
        d.quad(sprite, [a, b, c, e], [0.0, 0.0, 16.0, 16.0], 0xFFFFFF);
        d.quad(sprite, [e, c, b, a], [0.0, 0.0, 16.0, 16.0], 0xFFFFFF);
        h -= 0.45;
        y -= 0.45;
        x *= 0.9;
        z -= 0.03;
        i += 1;
    }
    d.set_light(light);
}

/// The world pass after the mobs: their shadows, name tags and leashes, which cancelling
/// vanilla's render took away with it.
pub fn draw_extras(host: &dyn ClientHost, draw: &mut dyn mod_api::WorldDrawContext) {
    use mod_api::{WorldDepth, WorldQuad, WorldText};
    let extras: Vec<Extra> = {
        let mut g = EXTRAS.lock().unwrap_or_else(|p| p.into_inner());
        let Some(m) = g.as_mut() else { return };
        m.retain(|_, (t, _)| t.elapsed().as_millis() < 100);
        m.values().map(|(_, x)| x.clone()).collect()
    };
    let _ = host;
    let mut quads = Vec::new();
    let lines: Vec<mod_api::WorldLine> = Vec::new();
    for x in &extras {
        if let Some(ground) = x.shadow {
            // Java's shadow is a soft disc (radius 0.5 for a zombie, 0.7 a cow, 1 a spider):
            // here three rings, darker inside.
            let r = (x.width * 0.5 + 0.2).clamp(0.25, 2.0);
            // Fainter the higher the mob is above it (Java fades it over the shadow's size).
            let fade = (1.0 - (x.at[1] - ground).max(0.0) / 3.0).clamp(0.0, 1.0);
            let y = ground + 0.015;
            const SEG: usize = 12;
            let ring = [(0.0, 0.55, 0x5A000000u32), (0.55, 0.8, 0x38000000), (0.8, 1.0, 0x18000000)];
            for k in (0..SEG).filter(|_| fade > 0.02) {
                let (a0, a1) = (k as f64 / SEG as f64 * std::f64::consts::TAU, (k + 1) as f64 / SEG as f64 * std::f64::consts::TAU);
                let p = |a: f64, f: f64| [x.at[0] + a.cos() * r * f, y, x.at[2] + a.sin() * r * f];
                for (fi, fo, col) in ring {
                    let col = ((((col >> 24) as f64 * fade) as u32) << 24) | (col & 0xFFFFFF);
                    quads.push(WorldQuad::new([p(a0, fi), p(a0, fo), p(a1, fo), p(a1, fi)], col, WorldDepth::Tested));
                }
            }
        }
        if let Some((from, to)) = x.leash {
            // Java's `LeashRenderer`: 24 steps from the mob to the holder, sagging as
            // `d.y * f^2` (holder above) or `d.y - d.y * (1-f)^2` (below), drawn as two crossed
            // ribbons 0.05 wide (one flat, one upright) in two alternating browns.
            let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
            let pt = |f: f64| {
                let y = if d[1] > 0.0 { d[1] * f * f } else { d[1] - d[1] * (1.0 - f) * (1.0 - f) };
                [from[0] + d[0] * f, from[1] + y, from[2] + d[2] * f]
            };
            let h = (d[0] * d[0] + d[2] * d[2]).sqrt().max(1e-6);
            let w = 0.025;
            let side = [d[2] / h * w, 0.0, -d[0] / h * w];
            let up = [0.0, w, 0.0];
            for k in 0..24 {
                let (a, b) = (pt(k as f64 / 24.0), pt((k + 1) as f64 / 24.0));
                let col = if k % 2 == 0 { 0xFF7F5A35 } else { 0xFF5C3F22 };
                for o in [side, up] {
                    let c = [[a[0] - o[0], a[1] - o[1], a[2] - o[2]], [a[0] + o[0], a[1] + o[1], a[2] + o[2]], [b[0] + o[0], b[1] + o[1], b[2] + o[2]], [b[0] - o[0], b[1] - o[1], b[2] - o[2]]];
                    quads.push(WorldQuad::new(c, col, WorldDepth::Tested));
                    quads.push(WorldQuad::new([c[3], c[2], c[1], c[0]], col, WorldDepth::Tested));
                }
            }
        }
    }
    // Flash quads after the shadows, up to the frame's share of the world pass.
    let mut flashes = 0;
    for x in &extras {
        for (c, argb) in &x.flash {
            // One batch: past the view's 4,096 quads it would be refused whole, shadows too.
            if flashes >= FLASH_FRAME_CAP || quads.len() >= 3800 {
                break;
            }
            quads.push(WorldQuad::new(*c, *argb, WorldDepth::Tested));
            flashes += 1;
        }
    }
    let rq = if quads.is_empty() { Ok(()) } else { draw.quads(&quads) };
    let rl = if lines.is_empty() { Ok(()) } else { draw.lines(&lines) };
    {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 900 == 0 || rq.is_err() || rl.is_err() {
            static ERRS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if ERRS.fetch_add((rq.is_err() || rl.is_err()) as u32, std::sync::atomic::Ordering::Relaxed) < 20 {
                debug(&format!("extras: {} mobs, {} quads {:?}, {} lines {:?}, names {}, grounded {}", extras.len(), quads.len(), rq, lines.len(), rl, extras.iter().filter(|x| x.name.is_some()).count(), extras.iter().filter(|x| x.shadow.is_some()).count()));
            }
        }
    }
    for x in &extras {
        if let Some(name) = &x.name {
            let at = [x.at[0], x.at[1] + x.height + 0.5, x.at[2]];
            // Java draws the tag faintly through walls, then whole where it is seen.
            let mut back = WorldText::new(at, name.clone(), 0x20FFFFFF, WorldDepth::ThroughWalls);
            back.background = true;
            let _ = draw.text(&back);
            let _ = draw.text(&WorldText::new(at, name.clone(), 0xFFFFFFFF, WorldDepth::Tested));
        }
    }
}

// ---- Colour overlays (`overlay_color`, `is_hurt_color`) as world-pass quads ----
//
// Bedrock mixes a mob's texture toward an overlay colour by its alpha: t*(1-a) + c*a. The entity
// draw has only a multiply tint, which can darken (black overlays: exact, and kept as a tint) but
// never lighten: a creeper's or enderman's white flash, the wither's spawn glow, the red hurt
// flash, the white death flash. A translucent quad of colour c and alpha a over the drawn face
// gives exactly that mix, so a non-black overlay becomes quads laid over the mob's faces in the
// world pass (`draw_extras`), cut to the texels each face really draws (`ans/mob_masks.json`,
// tools/bundle_pack.py) so gaps (a skeleton's ribs, a jacket's holes) stay clear, and dimmed by
// the mob's light as Bedrock lights the mixed texel. `ANS_FLASH=0` keeps the old tint.

/// Solid texels of a texture (tools/bundle_pack.py), one bool a texel, row by row.
struct TexMask {
    w: usize,
    h: usize,
    bits: Vec<bool>,
}

impl TexMask {
    fn solid(&self, x: i64, y: i64) -> bool {
        x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h && self.bits[y as usize * self.w + x as usize]
    }
}

static MOB_MASKS: std::sync::OnceLock<HashMap<String, TexMask>> = std::sync::OnceLock::new();
static MOB_MASKS_ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The masks once loaded (the file is read on the first call, parsed on a thread of its own).
fn mob_masks(host: &dyn ClientHost) -> Option<&'static HashMap<String, TexMask>> {
    if let Some(m) = MOB_MASKS.get() {
        return Some(m);
    }
    if !MOB_MASKS_ASKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        let bytes = mod_api::Identifier::from_parts(crate::NS, "ans/mob_masks.json").ok().and_then(|id| host.resource(mod_api::PackType::ClientResources, &id));
        std::thread::spawn(move || {
            let text = bytes.map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
            let mut out = HashMap::new();
            if let Ok(j) = crate::json::from_str(&text) {
                if let Some(m) = j.as_object() {
                    for (k, v) in m.iter() {
                        let Some(a) = v.as_array() else { continue };
                        let (Some(w), Some(h), Some(hex)) = (a.first().and_then(|x| x.as_f64()), a.get(1).and_then(|x| x.as_f64()), a.get(2).and_then(|x| x.as_str())) else { continue };
                        let (w, h) = (w as usize, h as usize);
                        let row = w.div_ceil(4);
                        let hb = hex.as_bytes();
                        if hb.len() != row * h {
                            continue;
                        }
                        let mut bits = vec![false; w * h];
                        for y in 0..h {
                            for x in 0..w {
                                let d = (hb[y * row + x / 4] as char).to_digit(16).unwrap_or(15);
                                bits[y * w + x] = (d >> (3 - x % 4)) & 1 == 1;
                            }
                        }
                        out.insert(k.clone(), TexMask { w, h, bits });
                    }
                }
            }
            debug(&format!("mob masks: {} textures with clear texels", out.len()));
            let _ = MOB_MASKS.set(out);
        });
    }
    None
}

/// An overlay colour the multiply tint can't give (anything but black), as a flash.
fn flash_color(c: Option<[f32; 4]>) -> Option<[f32; 4]> {
    c.filter(|[r, g, b, a]| *a > 0.004 && r.max(*g).max(*b) > 0.02)
}

static FLASH_OFF: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("ANS_FLASH").is_ok_and(|v| v == "0"));

/// Most flash quads one mob may add (a face cut to its texels can take several).
const FLASH_MOB_CAP: usize = 1200;
/// Most flash quads a frame (the world pass shares 4,096 quads with shadows and the like).
const FLASH_FRAME_CAP: usize = 2400;

/// The flash quads of one render controller's draw: every face it draws, cut to the solid texels
/// of its textures and laid a hair outside the face, in world space, once per colour (ARGB).
#[allow(clippy::too_many_arguments)]
fn flash_quads(
    loaded: &Loaded,
    masks: &HashMap<String, TexMask>,
    geo: &geo::Geometry,
    mats: &[geo::Mat4],
    draw: &runner::Draw,
    to_world: &dyn Fn([f32; 3]) -> [f64; 3],
    colors: &[u32],
    camera: Option<[f64; 3]>,
    out: &mut Vec<([[f64; 3]; 4], u32)>,
) {
    if colors.is_empty() {
        return;
    }
    let material_for = |bone: &str| -> &str {
        draw.materials.iter().rev().find(|(pat, _)| render::matches(pat, bone)).map(|(_, m)| m.as_str()).unwrap_or("entity_alphatest")
    };
    // Per bone: skipped (hidden, additive, stencil-only, translucent), and opaque (draws every texel).
    let info: Vec<(bool, bool)> = geo
        .bones
        .iter()
        .map(|b| {
            let kind = loaded.materials.get(material_for(&b.key)).map(String::as_str);
            let skip = draw.hidden.iter().any(|h| *h == b.key) || matches!(kind, Some("additive" | "hidden" | "blend"));
            (skip, matches!(kind, Some("opaque" | "opaque_emissive")))
        })
        .collect();
    // The layers' masks; a layer with none draws every texel.
    let layers: Vec<Option<&TexMask>> = draw
        .textures
        .iter()
        .enumerate()
        .filter(|(i, t)| *i == 0 || !t.ends_with("/bge"))
        .map(|(_, t)| masks.get(&t.to_ascii_lowercase()))
        .collect();
    let all_solid = layers.iter().any(|m| m.is_none());
    let grid = layers.iter().flatten().next().copied();
    let geo_size = [geo.texture_width.max(1.0), geo.texture_height.max(1.0)];
    let start = out.len();
    geo.mesh_with(mats, |b| info[b].0, |b, corners, uv| {
        if out.len() - start >= FLASH_MOB_CAP {
            return;
        }
        let w = corners.map(to_world);
        // Pushed 4 mm off the face toward the camera, over the drawn face.
        let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let (e1, e2) = (sub(w[1], w[0]), sub(w[3], w[0]));
        let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if !(len > 1e-12) {
            return;
        }
        let toward = camera.map_or(1.0, |c| { let d = sub(c, w[0]); if n[0] * d[0] + n[1] * d[1] + n[2] * d[2] < 0.0 { -1.0 } else { 1.0 } });
        let push = n.map(|c| c / len * 0.004 * toward);
        // The point at s along u and t along v of the face (TL is u0 v0, TR u1 v0, BL u0 v1).
        let at = |s: f64, t: f64| -> [f64; 3] {
            [0, 1, 2].map(|k| w[0][k] + (w[3][k] - w[0][k]) * s + (w[1][k] - w[0][k]) * t + push[k])
        };
        let mut emit = |s0: f64, s1: f64, t0: f64, t1: f64| {
            for &c in colors {
                out.push(([at(s0, t0), at(s0, t1), at(s1, t1), at(s1, t0)], c));
            }
        };
        let Some(m0) = grid.filter(|_| !all_solid && !info[b].1) else {
            emit(0.0, 1.0, 0.0, 1.0);
            return;
        };
        // The face in the first mask's texels; other layers are sampled at the same place.
        let (kx, ky) = (m0.w as f64 / geo_size[0] as f64, m0.h as f64 / geo_size[1] as f64);
        let (x0, x1, y0, y1) = (uv[0] as f64 * kx, uv[2] as f64 * kx, uv[1] as f64 * ky, uv[3] as f64 * ky);
        let solid = |x: i64, y: i64| {
            layers.iter().flatten().any(|m| {
                if std::ptr::eq(*m, m0) {
                    m.solid(x, y)
                } else {
                    m.solid((x as f64 * m.w as f64 / m0.w as f64) as i64, (y as f64 * m.h as f64 / m0.h as f64) as i64)
                }
            })
        };
        let (xa, xb) = (x0.min(x1), x0.max(x1));
        let (ya, yb) = (y0.min(y1), y0.max(y1));
        // A face under a texel wide or tall shows the texel it sits on.
        if xb - xa < 1.0 || yb - ya < 1.0 {
            if solid(((xa + xb) * 0.5).floor() as i64, ((ya + yb) * 0.5).floor() as i64) {
                emit(0.0, 1.0, 0.0, 1.0);
            }
            return;
        }
        let (cx0, cx1, cy0, cy1) = (xa.floor() as i64, xb.ceil() as i64, ya.floor() as i64, yb.ceil() as i64);
        if cx1 - cx0 > 64 || cy1 - cy0 > 64 {
            emit(0.0, 1.0, 0.0, 1.0);
            return;
        }
        let s_of = |x: f64| ((x.clamp(xa, xb) - x0) / (x1 - x0)).clamp(0.0, 1.0);
        let t_of = |y: f64| ((y.clamp(ya, yb) - y0) / (y1 - y0)).clamp(0.0, 1.0);
        // Runs of solid texels row by row; a row with the same runs as the one above extends it.
        let mut open: Vec<(i64, i64)> = Vec::new();
        let mut open_from = cy0;
        let mut flush = |runs: &[(i64, i64)], from: i64, to: i64| {
            for &(a, b) in runs {
                emit(s_of(a as f64), s_of(b as f64), t_of(from as f64), t_of(to as f64));
            }
        };
        for y in cy0..cy1 {
            let mut runs = Vec::new();
            let mut x = cx0;
            while x < cx1 {
                if solid(x, y) {
                    let a = x;
                    while x < cx1 && solid(x, y) {
                        x += 1;
                    }
                    runs.push((a, x));
                } else {
                    x += 1;
                }
            }
            if runs != open {
                flush(&open, open_from, y);
                open = runs;
                open_from = y;
            }
        }
        flush(&open, open_from, cy1);
    });
}

/// The light a flash is dimmed by, 0..1: the mob's block light or its sky light by daylight
/// (Bedrock mixes the overlay into the texel before lighting it).
fn flash_brightness(light: u32, time_of_day: f64) -> f32 {
    let sky = (light & 0xFF) as f32 / 16.0 / 15.0;
    let block = ((light >> 8) & 0xFF) as f32 / 16.0 / 15.0;
    // time_of_day: 0 midnight, 0.5 noon.
    let day = (((time_of_day - 0.5) * std::f64::consts::TAU).cos() * 2.0 + 0.5).clamp(0.2, 1.0) as f32;
    let l = block.max(sky * day).clamp(0.0, 1.0);
    0.15 + 0.85 * l
}

/// ARGB of a flash colour dimmed by `bright`.
fn flash_argb([r, g, b, a]: [f32; 4], bright: f32) -> u32 {
    let c = |v: f32| ((v * bright).clamp(0.0, 1.0) * 255.0).round() as u32;
    (((a.clamp(0.0, 1.0) * 255.0).round() as u32) << 24) | c(r) << 16 | c(g) << 8 | c(b)
}

// ---- Server side: the data Java keeps off the client, read from each drawn mob's NBT. ----

fn tag<'a>(c: &'a mod_api::Compound, k: &str) -> Option<&'a mod_api::Tag> {
    c.iter().find(|(key, _)| key.to_string_lossy() == k).map(|(_, v)| v)
}

fn tag_num(t: &mod_api::Tag) -> Option<f64> {
    use mod_api::Tag;
    Some(match t {
        Tag::Byte(v) => *v as f64,
        Tag::Short(v) => *v as f64,
        Tag::Int(v) => *v as f64,
        Tag::Long(v) => *v as f64,
        Tag::Float(v) => f32::from_bits(*v) as f64,
        Tag::Double(v) => f64::from_bits(*v),
        _ => return None,
    })
}

fn tag_str(t: &mod_api::Tag) -> Option<String> {
    match t {
        mod_api::Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}

fn sub<'a>(t: &'a mod_api::Tag, k: &str) -> Option<&'a mod_api::Tag> {
    match t {
        mod_api::Tag::Compound(c) => tag(c, k),
        _ => None,
    }
}

/// The index of `id` (without `minecraft:`) in Bedrock's order `names`, or 0.
fn index_of(id: &str, names: &[&str]) -> f64 {
    let id = id.rsplit(':').next().unwrap_or(id);
    names.iter().position(|n| *n == id).unwrap_or(0) as f64
}

const PROFESSIONS: [&str; 15] = [
    "none", "farmer", "fisherman", "shepherd", "fletcher", "librarian", "cartographer", "cleric", "armorer", "weaponsmith", "toolsmith",
    "butcher", "leatherworker", "mason", "nitwit",
];
const VILLAGER_TYPES: [&str; 7] = ["plains", "desert", "jungle", "savanna", "snow", "swamp", "taiga"];

/// A mob's NBT as Bedrock query values.
fn from_nbt(kind: &str, n: &mod_api::Compound) -> Synced {
    let mut s: Synced = HashMap::new();
    let num = |k: &str| tag(n, k).and_then(tag_num);
    let text = |k: &str| tag(n, k).and_then(tag_str);
    let set = |s: &mut Synced, k: &'static str, v: f64| {
        s.insert(k, Value::Num(v));
    };
    if let Some(h) = num("Health") {
        set(&mut s, "health", h);
    }
    // Equipment (26.x: one `equipment` compound by slot).
    if let Some(eq) = tag(n, "equipment") {
        for (slot, key) in [("mainhand", "mainhand"), ("offhand", "offhand"), ("head", "head"), ("chest", "chest"), ("legs", "legs"), ("feet", "feet")] {
            if let Some(id) = sub(eq, slot).and_then(|i| sub(i, "id")).and_then(tag_str) {
                s.insert(key, Value::str(id.as_str()));
            }
            // A loaded crossbow (`q.item_is_charged`): its `charged_projectiles` component.
            if slot == "mainhand" && sub(eq, slot).and_then(|i| sub(i, "components")).and_then(|c| sub(c, "minecraft:charged_projectiles")).is_some() {
                s.insert("item_is_charged", Value::Num(1.0));
            }
        }
        if sub(eq, "saddle").is_some() {
            set(&mut s, "is_saddled", 1.0);
        }
        if let Some(body) = sub(eq, "body").and_then(|i| sub(i, "id")).and_then(tag_str) {
            s.insert("body", Value::str(body.as_str()));
        }
    }
    if num("Saddle").unwrap_or(0.0) > 0.0 {
        set(&mut s, "is_saddled", 1.0);
    }
    if tag(n, "Owner").is_some() || num("Tame").unwrap_or(0.0) > 0.0 {
        set(&mut s, "is_tamed", 1.0);
    }
    for (k, q) in [
        ("Sitting", "is_sitting"),
        ("Sheared", "is_sheared"),
        ("ChestedHorse", "is_chested"),
        ("powered", "is_powered"),
        ("Sleeping", "is_sleeping_nbt"),
        ("Crouching", "is_stalking"),
        ("has_egg", "is_pregnant"),
        ("Pumpkin", "has_head_gear"),
    ] {
        if num(k).unwrap_or(0.0) > 0.0 {
            set(&mut s, q, 1.0);
        }
    }
    if num("AngerTime").unwrap_or(0.0) > 0.0 || tag(n, "angry_at").is_some() || tag(n, "anger_end_time").is_some() {
        set(&mut s, "is_angry", 1.0);
    }
    if tag(n, "carriedBlockState").is_some() {
        set(&mut s, "is_carrying_block", 1.0);
    }
    if num("RoarTick").unwrap_or(0.0) > 0.0 {
        set(&mut s, "is_roaring", 1.0);
    }
    if num("StunTick").unwrap_or(0.0) > 0.0 {
        set(&mut s, "is_stunned", 1.0);
    }
    if num("SpellTicks").unwrap_or(0.0) > 0.0 {
        set(&mut s, "is_casting", 1.0);
    }
    let kind = kind.strip_prefix("minecraft:").unwrap_or(kind);
    match kind {
        "horse" => {
            let v = num("Variant").unwrap_or(0.0) as i64;
            set(&mut s, "variant", (v & 0xFF) as f64);
            set(&mut s, "mark_variant", ((v >> 8) & 0xFF) as f64);
        }
        // Java: lucy, wild, gold, cyan, blue. A&S's textures: lucy, cyan, gold, wild, blue.
        "axolotl" => set(&mut s, "variant", match num("Variant").unwrap_or(0.0) as i64 {
            1 => 3.0,
            3 => 1.0,
            v => v as f64,
        }),
        "llama" | "trader_llama" | "parrot" => {
            set(&mut s, "variant", num("Variant").unwrap_or(0.0));
            // Bedrock marks the wandering trader's llamas with `mark_variant` 1 (their decor).
            if kind == "trader_llama" {
                set(&mut s, "mark_variant", 1.0);
            }
        }
        "rabbit" => set(&mut s, "variant", num("RabbitType").unwrap_or(0.0)),
        "fox" => set(&mut s, "variant", if text("Type").as_deref() == Some("snow") { 1.0 } else { 0.0 }),
        "mooshroom" => set(&mut s, "variant", if text("Type").as_deref() == Some("brown") { 1.0 } else { 0.0 }),
        "cat" => set(
            &mut s,
            "variant",
            index_of(&text("variant").unwrap_or_default(), &["white", "black", "red", "siamese", "british_shorthair", "calico", "persian", "ragdoll", "tabby", "all_black", "jellie"]),
        ),
        "wolf" => set(
            &mut s,
            "variant",
            index_of(&text("variant").unwrap_or_default(), &["pale", "ashen", "black", "chestnut", "rusty", "snowy", "spotted", "striped", "woods"]),
        ),
        "frog" => set(&mut s, "variant", index_of(&text("variant").unwrap_or_default(), &["temperate", "cold", "warm"])),
        "panda" => set(&mut s, "variant", index_of(&text("MainGene").unwrap_or_default(), &["normal", "lazy", "worried", "playful", "brown", "weak", "aggressive"])),
        "slime" | "magma_cube" => set(&mut s, "variant", num("Size").unwrap_or(0.0) + 1.0),
        "pufferfish" => set(&mut s, "variant", num("PuffState").unwrap_or(0.0)),
        "sheep" => set(&mut s, "color", num("Color").unwrap_or(0.0)),
        "shulker" => {
            let c = num("Color").unwrap_or(16.0);
            // A&S's shulker textures run black..white (Java's dye order reversed), then undyed.
            set(&mut s, "variant", if (0.0..16.0).contains(&c) { 15.0 - c } else { 16.0 });
            set(&mut s, "color", c);
        }
        "tropical_fish" => {
            let v = num("Variant").unwrap_or(0.0) as i64;
            set(&mut s, "variant", (v & 0xFF) as f64);
            set(&mut s, "mark_variant", ((v >> 8) & 0xFF) as f64);
            set(&mut s, "color", ((v >> 16) & 0xFF) as f64);
            set(&mut s, "color2", ((v >> 24) & 0xFF) as f64);
        }
        "villager" | "zombie_villager" => {
            if let Some(d) = tag(n, "VillagerData") {
                let prof = sub(d, "profession").and_then(tag_str).unwrap_or_default();
                let ty = sub(d, "type").and_then(tag_str).unwrap_or_default();
                set(&mut s, "variant", index_of(&prof, &PROFESSIONS));
                set(&mut s, "mark_variant", index_of(&ty, &VILLAGER_TYPES));
                set(&mut s, "trade_tier", (sub(d, "level").and_then(tag_num).unwrap_or(1.0) - 1.0).max(0.0));
            }
        }
        "pig" | "cow" | "chicken" => {
            let v = text("variant").unwrap_or_default();
            let v = v.rsplit(':').next().unwrap_or("temperate");
            s.insert("climate_variant", Value::str(if v.is_empty() { "temperate" } else { v }));
        }
        // Bedrock entity properties from Java's NBT (`q.property`).
        "armadillo" => {
            // Java: idle / rolling / scared / unrolling. Bedrock: unrolled / rolled_up /
            // rolled_up_peeking / rolled_up_relaxing / rolled_up_unrolling.
            let v = match text("state").as_deref() {
                Some("rolling") => "rolled_up",
                Some("scared") => "rolled_up_relaxing",
                Some("unrolling") => "rolled_up_unrolling",
                _ => "unrolled",
            };
            s.insert("prop:armadillo_state", Value::str(v));
        }
        "copper_golem" => {
            let v = match text("weather_state").as_deref() {
                Some("exposed") => "exposed",
                Some("weathered") => "weathered",
                Some("oxidized") => "oxidized",
                _ => "unoxidized",
            };
            s.insert("prop:oxidation_level", Value::str(v));
        }
        "bee" => {
            s.insert("prop:has_flower", Value::bool(tag(n, "flower_pos").is_some()));
        }
        "wolf_collar" => {}
        _ => {}
    }
    if matches!(kind, "wolf" | "cat") {
        if let Some(c) = num("CollarColor") {
            set(&mut s, "color", c);
        }
    }
    s
}

/// Who rides what, noted by each rider as it is read for drawing: vehicle id -> (rider id, kind,
/// when). `passengers` answers only on the server, `vehicle` on the client too.
static RIDERS: Mutex<Option<HashMap<u32, Vec<(u32, String, Instant)>>>> = Mutex::new(None);

/// `rider` (an entity of `kind`) is on `vehicle` this frame.
pub fn note_rider(vehicle: u32, rider: u32, kind: &str) {
    let mut g = RIDERS.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if m.len() > 256 {
        m.retain(|_, r| r.iter().any(|x| x.2.elapsed().as_secs_f64() < 0.5));
    }
    let r = m.entry(vehicle).or_default();
    match r.iter_mut().find(|x| x.0 == rider) {
        Some(x) => x.2 = Instant::now(),
        None => r.push((rider, kind.to_string(), Instant::now())),
    }
}

/// The kinds riding `vehicle`, as its riders last noted. A rider that got off (or is no longer
/// drawn) drops out after half a second.
fn riders_of(vehicle: u32) -> Vec<String> {
    let mut g = RIDERS.lock().unwrap();
    let Some(r) = g.as_mut().and_then(|m| m.get_mut(&vehicle)) else { return Vec::new() };
    r.retain(|x| x.2.elapsed().as_secs_f64() < 0.5);
    r.iter().map(|x| x.1.clone()).collect()
}

/// When each mob last landed a melee hit (server side, read by the client's draw).
static SWINGS: Mutex<Option<HashMap<u32, Instant>>> = Mutex::new(None);

/// A mob hit something in melee: Java swings its arm (`Mob.doHurtTarget`), over 6 ticks.
pub fn note_swing(id: u32) {
    let mut g = SWINGS.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if m.len() > 256 {
        m.retain(|_, t| t.elapsed().as_secs_f64() < 2.0);
    }
    m.insert(id, Instant::now());
}

/// Bedrock's `v.attack_time` for a mob: 0..1 across its swing, 0 when not swinging.
fn swing_progress(id: u32) -> f64 {
    let g = SWINGS.lock().unwrap();
    let t = g.as_ref().and_then(|m| m.get(&id)).map(|t| t.elapsed().as_secs_f64()).unwrap_or(1.0);
    if t < 0.3 { (t / 0.3).max(0.001) } else { 0.0 }
}

/// Mob states Java keeps in synced entity data or in its brain rather than in NBT, worked out
/// on the server from what it can read: the pose, timers, health and the target's distance.
/// Without them the animations A&S gates on them never play (a skeleton's bow, a creeper's
/// swell, a warden's roar).
fn derive_state(host: &mut dyn mod_api::ServerHost, e: mod_api::EntityRef, kind: &str, nbt: &mod_api::Compound, s: &mut Synced, tick: u64) {
    static SWELL: std::sync::Mutex<Option<HashMap<u32, (f64, u64)>>> = std::sync::Mutex::new(None);
    let kind = kind.strip_prefix("minecraft:").unwrap_or(kind);
    let num = |k: &str| tag(nbt, k).and_then(tag_num);
    let on = |s: &mut Synced, k: &'static str| {
        s.insert(k, Value::Num(1.0));
    };
    // The client reads these only for its own player: other entities' come from here.
    for (k, v) in [
        ("sv_in_water", e.is_in_water(&*host)),
        ("sv_in_lava", e.is_in_lava(&*host)),
        ("sv_under_water", e.is_under_water(&*host)),
        ("sv_on_fire", e.is_on_fire(&*host)),
        ("sv_invisible", e.is_invisible(&*host)),
        ("sv_crouching", e.is_crouching(&*host)),
        ("sv_sprinting", e.is_sprinting(&*host)),
        ("sv_name_visible", e.custom_name_visible(&*host)),
        ("sv_on_ground", e.on_ground(&*host)),
    ] {
        if v == Some(true) {
            on(s, k);
        }
    }
    match e.leash_holder(&*host) {
        Some(mod_api::LeashHolder::Entity(h)) => {
            on(s, "sv_leashed");
            s.insert("sv_leash_to", Value::Num(h.id() as f64));
        }
        Some(mod_api::LeashHolder::Knot(p)) => {
            on(s, "sv_leashed");
            s.insert("sv_leash_knot", Value::str(format!("{},{},{}", p[0], p[1], p[2]).as_str()));
        }
        _ => {}
    }
    let riders: Vec<String> = e.passengers(&*host).unwrap_or_default().into_iter().filter_map(|p| p.kind(&*host).map(|k| k.id(&*host).to_string())).collect();
    if !riders.is_empty() {
        s.insert("sv_riders", Value::str(riders.join(",").as_str()));
    }
    let pose = e.pose(&*host).unwrap_or("standing");
    if pose != "standing" {
        s.insert("sv_pose", Value::str(pose));
    }
    match pose {
        "roaring" => on(s, "is_roaring"),
        "sonic_booming" => on(s, "is_sonic_boom"),
        "using_tongue" => on(s, "is_eating_mob"),
        "sniffing" | "digging" if kind == "sniffer" => on(s, "is_searching"),
        "shooting" => on(s, "facing_target_to_range_attack"),
        _ => {}
    }
    if num("AttackTick").unwrap_or(0.0) > 0.0 {
        on(s, "is_delayed_attacking");
    }
    // Java's `isShaking`: frozen solid, or converting (a piglin or hoglin in the overworld, a
    // zombie villager being cured, a zombie drowning, a skeleton freezing into a stray).
    if num("TicksFrozen").unwrap_or(0.0) >= 140.0
        || ["TimeInOverworld", "ConversionTime", "DrownedConversionTime", "StrayConversionTime"].iter().any(|k| num(k).unwrap_or(-1.0) > 0.0)
    {
        on(s, "is_shaking");
    }
    // 26.x writes `anger_end_time` (a game time) even on a calm mob: angry only until then.
    if let Some(end) = num("anger_end_time") {
        let now = e.level(&*host).and_then(|l| l.game_time(&*host)).unwrap_or(i64::MAX) as f64;
        if end <= now && num("AngerTime").unwrap_or(0.0) <= 0.0 {
            s.remove("is_angry");
        }
    }
    let health = num("Health").unwrap_or(0.0);
    let target = host.mob(e).and_then(|m| m.target(&*host)).map(|t| t.entity());
    let target_dist = || target.and_then(|t| Some((t.position(&*host)?, e.position(&*host)?))).map(|(a, b)| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt());
    match kind {
        // Java: powered (its arrow shield) at half health or less.
        "wither" => {
            if health > 0.0 && health <= 150.0 {
                on(s, "is_shield_powered");
            }
            // The spawn charge: `Invul` counts down from 220.
            s.insert("swell_amount", Value::Num((num("Invul").unwrap_or(0.0) / 220.0).clamp(0.0, 1.0)));
        }
        // `Wolf.getTailAngle`: raised with health when tame, a fixed droop when wild.
        "wolf" => {
            let max = if tag(nbt, "Owner").is_some() { 40.0 } else { 8.0 };
            let a = if tag(nbt, "Owner").is_some() { (0.55 - (max - health).max(0.0) / max * 0.4) * std::f64::consts::PI } else { std::f64::consts::PI / 5.0 };
            s.insert("tail_angle", Value::Num(a));
        }
        // A vex glows red while it charges its target; ranged mobs that never raise the
        // aggressive flag face their target to shoot.
        "vex" if target.is_some() => on(s, "is_charging"),
        "blaze" | "witch" | "breeze" if target.is_some() => on(s, "facing_target_to_range_attack"),
        // `SwellGoal`: swell while the target is within 3 blocks, until it is 7 away; `Creeper`
        // adds one a tick up to 30 (the fuse), or keeps swelling once lit.
        // A piglin admires gold held in its off hand.
        "piglin" if tag(nbt, "equipment").and_then(|q| sub(q, "offhand")).and_then(|i| sub(i, "id")).and_then(tag_str).is_some_and(|id| id.contains("gold")) => {
            on(s, "is_admiring")
        }
        // `PolarBearMeleeAttackGoal` rears the bear up when its target is within reach.
        "polar_bear" if target_dist().is_some_and(|d| d < 3.0) => {
            s.insert("standing_scale", Value::Num(1.0));
        }
        "creeper" => {
            let dist = target_dist();
            let mut g = SWELL.lock().unwrap();
            let map = g.get_or_insert_with(HashMap::new);
            let (prev, last) = map.get(&e.id()).copied().unwrap_or((0.0, tick));
            let was = prev > 0.0;
            let lit = num("ignited").unwrap_or(0.0) > 0.0;
            let swelling = lit || dist.is_some_and(|d| d < 3.0 || (was && d < 7.0));
            let step = (tick.saturating_sub(last)).clamp(1, 20) as f64;
            let fuse = num("Fuse").unwrap_or(30.0).max(1.0);
            let now = (prev + if swelling { step } else { -step }).clamp(0.0, fuse);
            map.insert(e.id(), (now, tick));
            if map.len() > 512 {
                map.retain(|_, v| tick.saturating_sub(v.1) < 200);
            }
            s.insert("swell_amount", Value::Num(now / fuse));
            s.insert("swelling_dir", Value::Num(if swelling { 1.0 } else if now > 0.0 { -1.0 } else { 0.0 }));
        }
        _ => {}
    }
    mob_goal_states(host, e, kind, nbt, s, tick);
}

/// States Java keeps only in synced entity data, not NBT (a panda sitting or rolling, a sheep
/// grazing, a wolf begging or shaking off water, an axolotl playing dead, an allay or parrot
/// dancing): read from the mob's running goals, its effects and the blocks around it.
fn mob_goal_states(host: &mut dyn mod_api::ServerHost, e: mod_api::EntityRef, kind: &str, nbt: &mod_api::Compound, s: &mut Synced, tick: u64) {
    use mod_api::HostBlockStates;
    // When a state began, per mob: (entity id, state) -> tick.
    static SINCE: Mutex<Option<HashMap<(u32, &'static str), u64>>> = Mutex::new(None);
    static LOGGED: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
    let on = |s: &mut Synced, k: &'static str| {
        s.insert(k, Value::Num(1.0));
    };
    let since = |key: &'static str, active: bool| -> Option<u64> {
        let mut g = SINCE.lock().unwrap_or_else(|p| p.into_inner());
        let map = g.get_or_insert_with(HashMap::new);
        if map.len() > 2048 {
            map.retain(|_, t| tick.saturating_sub(*t) < 6000);
        }
        if active {
            Some(tick.saturating_sub(*map.entry((e.id(), key)).or_insert(tick)))
        } else {
            map.remove(&(e.id(), key));
            None
        }
    };
    let goals = if matches!(kind, "panda" | "sheep" | "wolf" | "wandering_trader") {
        host.mob(e).and_then(|m| m.goals(&*host)).unwrap_or_default()
    } else {
        Vec::new()
    };
    if !goals.is_empty() {
        let mut g = LOGGED.lock().unwrap_or_else(|p| p.into_inner());
        if g.get_or_insert_with(Default::default).insert(kind.to_string()) {
            debug(&format!("mobs: {kind} goals: {}", goals.iter().map(|g| g.id).collect::<Vec<_>>().join(",")));
        }
    }
    // Goal ids are snake_case (`eat_block`); a species goal keeps its vanilla name, so match
    // loosely: lower case, no underscores.
    let running = |pat: &str| goals.iter().any(|g| g.running && g.id.to_ascii_lowercase().replace('_', "").contains(pat));
    match kind {
        // `EatBlockGoal`: Java's `eatAnimationTick` is entity data only.
        "sheep" if running("eatblock") => on(s, "is_grazing"),
        "wandering_trader" if running("avoid") => on(s, "is_avoiding_mobs"),
        "wolf" => {
            if running("beg") {
                on(s, "is_interested");
            }
            // `Wolf.aiStep`: a wet wolf back on dry ground shakes for 40 ticks.
            let wet = e.is_in_water(&*host) == Some(true);
            let dry_ground = !wet && e.on_ground(&*host) == Some(true);
            let mut g = SINCE.lock().unwrap_or_else(|p| p.into_inner());
            let map = g.get_or_insert_with(HashMap::new);
            if wet {
                map.insert((e.id(), "wolf_wet_mark"), tick);
                map.remove(&(e.id(), "wolf_shake"));
            } else if dry_ground && map.remove(&(e.id(), "wolf_wet_mark")).is_some() {
                map.insert((e.id(), "wolf_shake"), tick);
            }
            if map.get(&(e.id(), "wolf_shake")).is_some_and(|t| tick.saturating_sub(*t) < 40) {
                on(s, "is_shaking_wetness");
            }
        }
        "panda" => {
            if running("sit") {
                s.insert("sit_amount", Value::Num(1.0));
                on(s, "is_sitting");
                // A panda sits down to eat what it holds.
                if s.get("mainhand").and_then(|v| v.as_str()).is_some_and(|i| !i.is_empty() && !i.ends_with("air")) {
                    on(s, "is_eating");
                }
            }
            if running("lie") {
                s.insert("lie_amount", Value::Num(1.0));
            }
            if let Some(t) = since("panda_roll", running("roll")) {
                s.insert("roll_counter", Value::Num(t as f64 + 1.0));
            }
        }
        // `PlayDead` gives the axolotl Regeneration for its 200 ticks of playing dead.
        "axolotl" => {
            let regen = match tag(nbt, "active_effects") {
                Some(mod_api::Tag::List(l)) => l.iter().any(|t| sub(t, "id").and_then(tag_str).is_some_and(|id| id.ends_with("regeneration"))),
                _ => false,
            };
            if regen && e.is_in_water(&*host) == Some(true) {
                on(s, "is_playing_dead");
            }
        }
        // `Parrot.setRecordPlayingNearby` (within 3.46 blocks) and the allay's jukebox
        // listener (within 10): a jukebox with a record in it.
        "allay" | "parrot" => {
            let r = if kind == "allay" { 10 } else { 4 };
            let level = e.level(&*host);
            let pos = e.position(&*host);
            if let (Some(level), Some(p)) = (level, pos) {
                let c = [p[0].floor() as i32, p[1].floor() as i32, p[2].floor() as i32];
                let found = level.block_entities(&*host, [c[0] - r, c[1] - r, c[2] - r], [c[0] + r + 1, c[1] + r + 1, c[2] + r + 1]).unwrap_or_default();
                let states = host.block_states();
                let playing = found.iter().any(|b| {
                    b.id.ends_with("jukebox")
                        && level.block_state(&*host, b.pos).and_then(|st| st.property(&states, "has_record").ok().flatten().map(|v| v == "true")).unwrap_or(false)
                });
                if playing {
                    on(s, "is_dancing");
                }
            }
        }
        _ => {}
    }
}

/// What only the server can tell about the local player (the client's own calls answer None).
#[derive(Clone, Default)]
pub(crate) struct LocalFacts {
    pub in_rain: bool,
    pub on_ground: Option<bool>,
    pub spectator: bool,
    pub ticks_frozen: i32,
    pub damage_cooldown: i32,
    pub bed: Option<mod_api::Direction>,
    /// Each waiting cooldown group, its ticks left and the share left (1 just started).
    pub cooldowns: Vec<(String, i32, f32)>,
}

/// The local player's entity id and UUID, for the server tick to read.
static LOCAL_PLAYER: Mutex<Option<(u32, u128)>> = Mutex::new(None);
static LOCAL_FACTS: Mutex<Option<LocalFacts>> = Mutex::new(None);

/// The local player's facts as `server_tick` last read them; None on another server.
pub(crate) fn local_facts(id: u32, uuid: u128) -> Option<LocalFacts> {
    let mut me = LOCAL_PLAYER.lock().unwrap();
    if *me != Some((id, uuid)) {
        *me = Some((id, uuid));
        *LOCAL_FACTS.lock().unwrap() = None;
    }
    let fresh = LAST_SERVER_TICK.lock().unwrap().is_some_and(|t| t.elapsed().as_secs_f64() < 5.0);
    if fresh { LOCAL_FACTS.lock().unwrap().clone() } else { None }
}

fn read_local_facts(host: &dyn mod_api::ServerHost) {
    let Some((id, uuid)) = *LOCAL_PLAYER.lock().unwrap() else { return };
    let facts = host.entity(id).map(|e| LocalFacts {
        in_rain: crate::rained_on(host, e),
        on_ground: e.on_ground(host),
        spectator: e.spectator(host).unwrap_or(false),
        ticks_frozen: e.ticks_frozen(host).unwrap_or(0),
        damage_cooldown: e.damage_cooldown_time(host).unwrap_or(0),
        bed: mod_api::LivingRef::new(e).bed_orientation(host),
        cooldowns: host.player(uuid).map_or_else(Vec::new, |p| {
            let waiting = p.item_cooldowns(host).unwrap_or_default();
            waiting.into_iter().map(|c| { let pct = p.item_cooldown_percent(host, &c.group).unwrap_or(0.0); (c.group, c.ticks_left, pct) }).collect()
        }),
    });
    *LOCAL_FACTS.lock().unwrap() = facts;
}

/// `server_tick` (integrated server): reads the drawn mobs' NBT every 10 ticks, a new one at once.
pub fn server_tick(host: &mut dyn mod_api::ServerHost) {
    *LAST_SERVER_TICK.lock().unwrap() = Some(Instant::now());
    static TICKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = TICKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Each mob is read every 10 ticks as before, but on its own tick (`id % 10`), so a crowd's
    // reads spread over the 10 ticks instead of landing on one.
    let phase = n % 10;
    read_local_facts(&*host);
    let mut worn_out = Vec::new();
    let ids = WANTED.lock().unwrap().clone();
    let mut out = HashMap::new();
    let mut gone = Vec::new();
    let known: std::collections::HashSet<u32> = SYNCED.lock().unwrap().as_ref().map(|m| m.keys().copied().collect()).unwrap_or_default();
    for id in ids.iter().copied() {
        // A mob not read yet is read at once: until then it wears its default look.
        if id as u64 % 10 != phase && known.contains(&id) {
            continue;
        }
        let Some(e) = host.entity(id) else { gone.push(id); continue };
        let kind = e.kind(&*host).map(|k| k.id(&*host).to_string()).unwrap_or_default();
        let Some(nbt) = e.nbt(host) else { gone.push(id); continue };
        worn_out.push((id, read_worn(&*host, e)));
        let mut s = from_nbt(&kind, &nbt);
        derive_state(host, e, &kind, &nbt, &mut s, n);
        if crate::rained_on(&*host, e) {
            s.insert("sv_in_rain", Value::Num(1.0));
        }
        if let Some(m) = host.mob(e) {
            if m.target(&*host).is_some() {
                s.insert("has_target", Value::Num(1.0));
            }
            // Java's synced `aggressive` mob flag: a skeleton drawing its bow, a piglin or
            // pillager aiming its crossbow, a zombie raising its arms. Bedrock's ranged mobs ask
            // `q.facing_target_to_range_attack`, its melee ones `q.is_aggressive`.
            if m.is_aggressive(&*host) == Some(true) {
                let ranged = s.get("mainhand").and_then(|v| v.as_str()).is_some_and(|i| i.ends_with("bow") || i.ends_with("trident"));
                if ranged {
                    s.insert("facing_target_to_range_attack", Value::Num(1.0));
                }
                s.insert("is_aggressive", Value::Num(1.0));
            }
            if kind.ends_with("creaking") {
                s.insert("prop:creaking_state", Value::str(creaking_state(&*host, e, m.target(&*host).map(|t| t.entity()), &nbt)));
            }
        }
        out.insert(id, std::sync::Arc::new(s));
    }
    let mut guard = SYNCED.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    for id in gone {
        map.remove(&id);
    }
    map.extend(out);
    if phase == 0 {
        // Mobs no longer drawn drop out, as when the whole table was rebuilt.
        map.retain(|id, _| ids.contains(id));
    }
    if n % 1200 == 0 {
        debug(&format!("mobs: server read {} mobs", map.len()));
    }
    drop(guard);
    let mut g = WORN.lock().unwrap_or_else(|p| p.into_inner());
    let worn = g.get_or_insert_with(HashMap::new);
    worn.extend(worn_out);
    if phase == 0 {
        worn.retain(|id, _| ids.contains(id));
    }
}


/// Bedrock's `minecraft:creaking_state` for a Java creaking. Java's own flags (`IS_ACTIVE`,
/// `CAN_MOVE`, `IS_TEARING_DOWN`) aren't readable, so they are worked out as Java does: dying
/// (no health left) twitches; with no target it is `neutral`; with one it is
/// `hostile_observed` while its target looks at it (Java `Creaking.checkCanMove` ->
/// `isLookingAtMe(player, 0.5, ...)`: the look within 60 degrees of its feet, middle or top;
/// line of sight not checked) and `hostile_unobserved` otherwise.
fn creaking_state(host: &dyn mod_api::Host, e: mod_api::EntityRef, target: Option<mod_api::EntityRef>, nbt: &mod_api::Compound) -> &'static str {
    if tag(nbt, "Health").and_then(tag_num).is_some_and(|h| h <= 0.0) {
        return "twitching";
    }
    let Some(t) = target else { return "neutral" };
    let looking = (|| {
        let is_player = t.kind(host).is_some_and(|k| k.id(host).trim_start_matches("minecraft:") == "player");
        if !is_player {
            return Some(false);
        }
        let (tp, ep) = (t.position(host)?, e.position(host)?);
        let eye = [tp[0], tp[1] + t.eye_height(host).unwrap_or(1.62), tp[2]];
        let [yaw, pitch] = t.rotation(host)?;
        let (f, g) = ((pitch as f64).to_radians(), -(yaw as f64).to_radians());
        let look = [g.sin() * f.cos(), -f.sin(), g.cos() * f.cos()];
        let height = e.dimensions(host).map_or(2.7, |d| d[1]);
        Some([0.0, height * 0.5, height].iter().any(|dy| {
            let d = [ep[0] - eye[0], ep[1] + dy - eye[1], ep[2] - eye[2]];
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            len > 1e-6 && (d[0] * look[0] + d[1] * look[1] + d[2] * look[2]) / len > 0.5
        }))
    })()
    .unwrap_or(false);
    if looking { "hostile_observed" } else { "hostile_unobserved" }
}

/// Where a leash holder holds the rope (Java `Entity.getRopeHoldPosition`): a player at its main
/// hand (`Player.getRopeHoldPosition`: 0.22 to the arm's side, bounding-box height - 1 up, 0.07
/// ahead (-0.2 crouching), turned with the body; swimming and gliding lean with the look),
/// anything else at 0.7 of its eye height. The position is slid between the holder's last two
/// tick positions by `partial`, as Java's `getPosition(partialTick)`. Java's main arm isn't
/// readable here: the right one, as by default.
fn rope_hold_position(host: &dyn ClientHost, h: mod_api::EntityRef, partial: f32) -> Option<[f64; 3]> {
    static LAST: Mutex<Option<HashMap<u32, ([f64; 3], [f64; 3])>>> = Mutex::new(None);
    let mut now = h.position(host)?;
    // The local player in first person: the camera is its eye, placed smoothly every frame
    // (the entity position moves only on ticks, which made the rope's end step).
    let local = host.local_player().is_some_and(|p| mod_api::EntityRef::from(p).id() == h.id());
    if local && host.camera_type().is_first_person() {
        if let Some(c) = host.camera() {
            now = [c.position[0], c.position[1] - c.eye_height as f64, c.position[2]];
        }
    }
    let p = {
        let mut g = LAST.lock().unwrap_or_else(|p| p.into_inner());
        let m = g.get_or_insert_with(Default::default);
        if m.len() > 256 {
            m.clear();
        }
        let e = m.entry(h.id()).or_insert((now, now));
        if local && host.camera_type().is_first_person() {
            *e = (now, now);
        } else if e.1 != now {
            *e = (e.1, now);
        }
        let (a, b) = *e;
        let t = partial.clamp(0.0, 1.0) as f64;
        if (b[0] - a[0]).abs() + (b[1] - a[1]).abs() + (b[2] - a[2]).abs() > 4.0 { b } else { [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t] }
    };
    let is_player = h.kind(host).is_some_and(|k| k.id(host).trim_start_matches("minecraft:") == "player");
    if !is_player {
        let eye = h.eye_height(host).unwrap_or(1.6);
        return Some([p[0], p[1] + eye * 0.7, p[2]]);
    }
    // Java's Vec3 turns (radians): yRot, xRot, zRot.
    let y_rot = |v: [f64; 3], a: f64| [v[0] * a.cos() + v[2] * a.sin(), v[1], v[2] * a.cos() - v[0] * a.sin()];
    let x_rot = |v: [f64; 3], a: f64| [v[0], v[1] * a.cos() + v[2] * a.sin(), v[2] * a.cos() - v[1] * a.sin()];
    let z_rot = |v: [f64; 3], a: f64| [v[0] * a.cos() + v[1] * a.sin(), v[1] * a.cos() - v[0] * a.sin(), v[2]];
    let side = -0.22; // HumanoidArm.RIGHT
    let [yaw, pitch] = h.rotation(host).unwrap_or([0.0, 0.0]);
    let body = (h.body_yaw(host).unwrap_or(yaw) as f64).to_radians();
    let pitch = (pitch as f64).to_radians();
    let pose = h.pose(host);
    let living = mod_api::LivingRef::new(h);
    let off = if living.is_gliding(host) == Some(true) || pose == Some("spin_attack") {
        // The roll between the look and the motion, as Java's.
        let look = { let (f, g) = (pitch, -(yaw as f64).to_radians()); [g.sin() * f.cos(), -f.sin(), g.cos() * f.cos()] };
        let v = h.velocity(host).unwrap_or([0.0; 3]);
        let (e, i) = (v[0] * v[0] + v[2] * v[2], look[0] * look[0] + look[2] * look[2]);
        let k = if e > 0.0 && i > 0.0 {
            let j = ((v[0] * look[0] + v[2] * look[2]) / (e * i).sqrt()).clamp(-1.0, 1.0);
            (v[0] * look[2] - v[2] * look[0]).signum() * j.acos()
        } else {
            0.0
        };
        y_rot(x_rot(z_rot([side, -0.11, 0.85], -k), -pitch), -body)
    } else if pose == Some("swimming") {
        y_rot(x_rot([side, 0.2, -0.15], -pitch), -body)
    } else {
        let height = h.bounding_box(host).map(|b| b[1][1] - b[0][1]).or_else(|| h.dimensions(host).map(|d| d[1])).unwrap_or(1.8);
        let crouching = pose == Some("crouching") || h.is_crouching(host) == Some(true);
        y_rot([side, height - 1.0, if crouching { -0.2 } else { 0.07 }], -body)
    };
    Some([p[0] + off[0], p[1] + off[1], p[2] + off[2]])
}

/// The size Bedrock's behaviour pack gives a baby of `kind` (`minecraft:scale` in its
/// `minecraft:baby` component group).
/// Bedrock behaviour-pack scales of adults that are not 1 (A&S's rabbit script scales by 1.8
/// on top of the rabbit's 0.6).
fn adult_scale(kind: &str) -> f32 {
    match kind.trim_start_matches("minecraft:") {
        "rabbit" => 0.6,
        _ => 1.0,
    }
}

fn baby_scale(kind: &str) -> f32 {
    match kind.trim_start_matches("minecraft:") {
        "rabbit" => 0.4,
        "turtle" => 0.16,
        "panda" => 0.4,
        _ => 0.5,
    }
}
