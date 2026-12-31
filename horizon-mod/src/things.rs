//! Entities that are not mobs (arrows, thrown potions, minecarts, experience orbs, end crystals,
//! cushions...). No hook draws them in the game's place, so its own draws are made invisible
//! (empty textures, and `hidden` for the thrown items) and the pack's are drawn into the world.
//! A client's search leaves some out: those are noted as the client is told of them (`note`).
//! Each bone is a model of its own, baked by the mod's loader (`bake`) and placed every frame.

use crate::fx::Space;
use crate::geo::{Geometry, Mat4};
use crate::glow;
use crate::json;
use crate::mobs::{self, sub, tag, tag_num, tag_str, MobHost};
use crate::molang::Value;
use crate::render;
use crate::runner::{self, Runner};
use mod_api::{ClientHost, HostBlockStates, Identifier, LevelRef, LightCoords, LightLayer, MobRender, ModelInstance, ModelLoaderQuad, ModelRef, Overlay, PackType, Tag};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Instant;

/// How a kind's direction is known.
#[derive(Clone, Copy, PartialEq)]
enum Turn {
    /// It has none (or only its animations turn it).
    None,
    /// Java keeps it as it flies, also when stuck.
    Rotation,
    /// The way it moves.
    Motion,
    /// Its whole body turns.
    Body,
}

struct Kind {
    java: &'static str,
    bedrock: &'static str,
    turn: Turn,
    /// The game draws it as its item (`hidden`).
    item: bool,
}

const fn k(java: &'static str, bedrock: &'static str, turn: Turn, item: bool) -> Kind {
    Kind { java, bedrock, turn, item }
}

/// The boats' woods: a boat's place here is its `q.variant` (`BOATS` in tools/bundle_pack.py).
const WOODS: [&str; 11] = ["oak", "spruce", "birch", "jungle", "acacia", "dark_oak", "mangrove", "bamboo", "cherry", "pale_oak", "poplar"];

const fn boat(java: &'static str) -> Kind {
    k(java, "minecraft:boat", Turn::Body, false)
}

const fn chest_boat(java: &'static str) -> Kind {
    k(java, "minecraft:chest_boat", Turn::Body, false)
}

/// A boat's place in `WOODS`, by its Java name.
fn wood(java: &str) -> Option<usize> {
    let name = ["_chest_boat", "_chest_raft", "_boat", "_raft"].iter().find_map(|end| java.strip_suffix(end))?;
    WOODS.iter().position(|w| *w == name)
}

const KINDS: [Kind; 52] = [
    k("experience_orb", "minecraft:xp_orb", Turn::None, false),
    k("arrow", "minecraft:arrow", Turn::Rotation, false),
    k("spectral_arrow", "minecraft:arrow", Turn::Rotation, false),
    k("end_crystal", "minecraft:ender_crystal", Turn::None, false),
    k("shulker_bullet", "minecraft:shulker_bullet", Turn::Motion, false),
    k("fireball", "minecraft:fireball", Turn::Motion, true),
    k("small_fireball", "minecraft:small_fireball", Turn::Motion, true),
    k("dragon_fireball", "minecraft:dragon_fireball", Turn::Motion, false),
    k("firework_rocket", "minecraft:fireworks_rocket", Turn::Rotation, true),
    k("fishing_bobber", "minecraft:fishing_hook", Turn::None, false),
    k("wind_charge", "minecraft:wind_charge_projectile", Turn::Motion, false),
    k("breeze_wind_charge", "minecraft:wind_charge_projectile", Turn::Motion, false),
    k("cushion", "minecraft:cushion", Turn::Body, false),
    k("snowball", "minecraft:snowball", Turn::Motion, true),
    k("egg", "minecraft:egg", Turn::Motion, true),
    k("ender_pearl", "minecraft:ender_pearl", Turn::Motion, true),
    k("eye_of_ender", "minecraft:eye_of_ender_signal", Turn::Motion, true),
    k("splash_potion", "minecraft:splash_potion", Turn::Motion, true),
    k("lingering_potion", "minecraft:lingering_potion", Turn::Motion, true),
    k("experience_bottle", "minecraft:xp_bottle", Turn::Motion, true),
    // The blocks these carry stay the game's.
    k("minecart", "minecraft:minecart", Turn::Body, false),
    k("chest_minecart", "minecraft:minecart", Turn::Body, false),
    k("furnace_minecart", "minecraft:minecart", Turn::Body, false),
    k("hopper_minecart", "minecraft:minecart", Turn::Body, false),
    k("tnt_minecart", "minecraft:minecart", Turn::Body, false),
    k("spawner_minecart", "minecraft:minecart", Turn::Body, false),
    k("command_block_minecart", "minecraft:minecart", Turn::Body, false),
    k("wither_skull", "minecraft:wither_skull", Turn::Motion, false),
    k("trident", "minecraft:thrown_trident", Turn::Rotation, false),
    // `render_living_pre` leaves it out. What it holds stays the game's.
    k("armor_stand", "minecraft:armor_stand", Turn::Body, false),
    boat("oak_boat"),
    boat("spruce_boat"),
    boat("birch_boat"),
    boat("jungle_boat"),
    boat("acacia_boat"),
    boat("dark_oak_boat"),
    boat("mangrove_boat"),
    boat("bamboo_raft"),
    boat("cherry_boat"),
    boat("pale_oak_boat"),
    boat("poplar_boat"),
    chest_boat("oak_chest_boat"),
    chest_boat("spruce_chest_boat"),
    chest_boat("birch_chest_boat"),
    chest_boat("jungle_chest_boat"),
    chest_boat("acacia_chest_boat"),
    chest_boat("dark_oak_chest_boat"),
    chest_boat("mangrove_chest_boat"),
    chest_boat("bamboo_chest_raft"),
    chest_boat("cherry_chest_boat"),
    chest_boat("pale_oak_chest_boat"),
    chest_boat("poplar_chest_boat"),
];

/// An armour stand's parts: Java's name in its data and the model's bone.
const PARTS: [(&str, &str); 6] = [("Head", "head"), ("Body", "waist"), ("LeftArm", "leftarm"), ("RightArm", "rightarm"), ("LeftLeg", "leftleg"), ("RightLeg", "rightleg")];
/// Where `facts_of` keeps the turns a stand was given.
const TURNS: [[&str; 3]; 6] = [
    ["head_x", "head_y", "head_z"],
    ["waist_x", "waist_y", "waist_z"],
    ["leftarm_x", "leftarm_y", "leftarm_z"],
    ["rightarm_x", "rightarm_y", "rightarm_z"],
    ["leftleg_x", "leftleg_y", "leftleg_z"],
    ["rightleg_x", "rightleg_y", "rightleg_z"],
];

/// The game's own first turns for them (`ArmorStand`).
const REST: [[f32; 3]; 6] = [[0.0; 3], [0.0; 3], [-10.0, 0.0, -10.0], [-15.0, 0.0, 10.0], [-1.0, 0.0, -1.0], [1.0, 0.0, 1.0]];

/// The things about, by entity id, as of the last tick.
static SEEN: Mutex<Vec<(u32, usize)>> = Mutex::new(Vec::new());
/// Those no search finds, by entity id: their kind and how many ticks they have been missing.
static TOLD: Mutex<Option<HashMap<u32, (String, u32)>>> = Mutex::new(None);
/// The kinds the game draws as items, which it must not.
static HIDDEN: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
/// What the server knows of each: query answers.
type Facts = Vec<(&'static str, Value)>;
static FACTS: Mutex<Option<HashMap<u32, Facts>>> = Mutex::new(None);
/// What the stands wear and hold as the server has it, trims and dyes and all: head, chest, legs,
/// feet, main hand, off hand.
static WORN: Mutex<Option<HashMap<u32, Vec<Option<mod_api::ItemStack>>>>> = Mutex::new(None);
/// How the client itself has the stands: turns in `PARTS`' order, and invisible, small, no plate.
/// Something in flight: ticks it was seen for, its place a tick ago and now.
#[derive(Clone, Copy)]
struct Flight {
    age: i64,
    was: [f64; 3],
    now: [f64; 3],
}

static FLIGHTS: Mutex<Option<HashMap<u32, Flight>>> = Mutex::new(None);
static STANDS: Mutex<Option<HashMap<u32, ([[f32; 3]; 6], [bool; 3])>>> = Mutex::new(None);
static STAGE: Mutex<Option<Stage>> = Mutex::new(None);

/// A blow to a boat, a cart or a stand: how the game rocks it (`VehicleEntity`).
struct Hit {
    at: Instant,
    /// Ten times the blows it took, one less each tick.
    damage: f64,
    /// Turns round with each blow.
    dir: f64,
}
static HITS: Mutex<Option<HashMap<u32, Hit>>> = Mutex::new(None);
/// The one a player is hitting, until the game says how hard.
static STRUCK: Mutex<Option<u32>> = Mutex::new(None);

impl Hit {
    fn ticks(&self) -> f64 {
        self.at.elapsed().as_secs_f64() * 20.0
    }
    /// The ticks of rocking and the damage left.
    fn left(&self) -> [f64; 2] {
        [(10.0 - self.ticks()).max(0.0), (self.damage - self.ticks()).max(0.0)]
    }
}

/// A player attacks an entity (integrated server).
pub fn attacked(id: i32, kind: &str) {
    let vehicle = kind.ends_with("boat") || kind.ends_with("raft") || kind.ends_with("minecart");
    *STRUCK.lock().unwrap() = if vehicle { u32::try_from(id).ok() } else { None };
}

/// The blow just told of lands on a boat or a cart.
pub fn vehicle_hit(damage: f32) {
    if let Some(id) = STRUCK.lock().unwrap().take() {
        hit(id, damage);
    }
}

pub fn hit(id: u32, damage: f32) {
    let mut g = HITS.lock().unwrap();
    let h = g.get_or_insert_with(HashMap::new).entry(id).or_insert(Hit { at: Instant::now(), damage: 0.0, dir: 1.0 });
    *h = Hit { at: Instant::now(), damage: h.left()[1] + damage as f64 * 10.0, dir: -h.dir };
}

struct View {
    kind: usize,
    bedrock: &'static str,
    runner: Runner,
    pivots: HashMap<String, [f64; 3]>,
    last: Instant,
    /// Yaw and pitch on its last two ticks, and the tick.
    turn: [[f32; 2]; 2],
    tick: i64,
    /// How far a bubble column has a boat rocking, 0 to 1.
    bubble: f32,
    /// A stand's armour, each piece the pack's.
    armor: [Option<(String, Runner)>; 4],
    /// What a stand holds that A&S draws (main hand, off hand), and whether it shines.
    held: [Option<(mobs::HeldItem, bool)>; 2],
    /// Where its model was last drawn: its feet, turn and base.
    place: ([f64; 3], f32, Mat4),
}

#[derive(Default)]
struct Stage {
    /// "geometry|bone|texture" to its model.
    models: HashMap<String, ModelRef>,
    views: HashMap<u32, View>,
    logged: HashSet<String>,
}

const LOADER: &str = "bone";
const THROWN: &str = "thrown";

fn name(n: &str) -> String {
    format!("{}:{n}", crate::NS)
}

fn is(id: &str, ours: &str) -> bool {
    id.strip_prefix(crate::NS).and_then(|n| n.strip_prefix(':')) == Some(ours)
}

pub fn loaders(out: &mut Vec<String>) {
    out.push(name(LOADER));
}

pub fn item_nodes(out: &mut Vec<String>) {
    out.push(name(THROWN));
}

/// The bone models the bundler made, which nothing else in the game names.
pub fn models(out: &mut Vec<String>) {
    let n = crate::settings::registered().get("things").and_then(|n| n.as_f64()).unwrap_or(0.0) as usize;
    out.extend((0..n).map(|i| name(&format!("thing/m{i:04}"))));
}

/// Bakes one bone, unposed: 16 of its pixels to the block.
pub fn bake(loader: &str, model: &str, config: &Tag, out: &mut Vec<ModelLoaderQuad>) {
    if !is(loader, LOADER) {
        return;
    }
    let size = match config.get("size") {
        Some(Tag::List(l)) if l.len() == 2 => [0, 1].map(|i| tag_num(&l[i]).unwrap_or(16.0) as f32),
        Some(Tag::IntArray(l)) if l.len() == 2 => [l[0] as f32, l[1] as f32],
        other => return crate::debug(&format!("thing model {model}: size {other:?}")),
    };
    let geo = config.get("geo").and_then(tag_str).and_then(|t| json::from_str(&t).ok()).and_then(|j| Geometry::parse_file(&j).into_iter().next());
    let held = config.get("held").is_some();
    let up = config.get("up").and_then(tag_num).and_then(|n| glow::UPS.get(n as usize));
    let Some(mut geo) = geo else { return crate::debug(&format!("thing model {model}: no geometry")) };
    for b in &mut geo.bones {
        b.rotation = [0.0; 3];
    }
    let geo_size = [geo.texture_width, geo.texture_height];
    let tiled = size[0] > crate::TILE || size[1] > crate::TILE;
    let mut parts = Vec::new();
    // Seen from both sides, as Bedrock draws cut-out entities.
    let mut quad = |corners: [[f32; 3]; 4], uv: [f32; 4], one_side: bool| {
        parts.clear();
        crate::split_at_tiles(corners, crate::scale_uv(uv, size, geo_size), &mut parts);
        for (c, px) in parts.iter() {
            let (mut key, mut at, mut side) = ("t".to_string(), [0.0; 2], size);
            if tiled {
                let t = [0, 1].map(|i| (px[i].min(px[i + 2]) / crate::TILE).floor().clamp(0.0, (size[i] / crate::TILE).ceil() - 1.0));
                key = format!("t{}_{}", t[0] as u32, t[1] as u32);
                at = t.map(|t| t * crate::TILE);
                side = [0, 1].map(|i| (size[i] - at[i]).min(crate::TILE));
            }
            let [u0, v0, u1, v1] = [0, 1, 2, 3].map(|i| ((px[i] - at[i % 2]) / side[i % 2]).clamp(0.0, 1.0));
            let mut p = c.map(|p| p.map(|n| n / 16.0));
            if held {
                // As the game holds a trident: hung from its entity model's top, turned over.
                p = p.map(|[x, y, z]| [x, y - 1.5, -z]);
            }
            let uvs = [[u0, v0], [u0, v1], [u1, v1], [u1, v0]];
            for (positions, uvs) in [(p, uvs), ([p[3], p[2], p[1], p[0]], [uvs[3], uvs[2], uvs[1], uvs[0]])].into_iter().take(if one_side { 1 } else { 2 }) {
                let mut face = |c: [glow::Corner; 4]| {
                    out.push(ModelLoaderQuad { positions: c.map(|c| c.0), uvs: c.map(|c| c.1), texture: key.clone(), cull: None, tint_index: 0, shade: true })
                };
                let c = [0, 1, 2, 3].map(|i| (positions[i], uvs[i]));
                if let Some(up) = up {
                    glow::upward(c, *up).into_iter().for_each(&mut face);
                } else {
                    face(c);
                }
            }
        }
    };
    let still = crate::pose::Pose::default();
    geo.mesh_with(&geo.bone_matrices(&still), |_| false, |b, c, uv| quad(c, uv, geo.bones[b].inside_out));
    geo.texture_meshes(&still, |_, c, uv, _, _| quad(c, uv, false));
}

/// Finds the models again: every resource reload makes the old handles stale.
pub fn resolve(host: &dyn ClientHost) {
    let read = Identifier::from_parts(crate::NS, "ans/things.json").ok().and_then(|id| host.resource(PackType::ClientResources, &id));
    let index = read.and_then(|b| json::from_str(&String::from_utf8_lossy(&b)).ok());
    let mut models = HashMap::new();
    let (mut n, mut why) = (0, String::new());
    for (key, v) in index.as_ref().and_then(|j| j.as_object()).into_iter().flat_map(|m| m.iter()) {
        n += 1;
        let Some(id) = v.as_str().and_then(|v| Identifier::from_parts(crate::NS, &format!("thing/{v}")).ok()) else { continue };
        match host.render_assets().model(&id) {
            Ok(m) => {
                models.insert(key.to_ascii_lowercase(), m);
            }
            Err(e) => why = format!(", the last: {e:?}"),
        }
    }
    crate::debug(&format!("thing models: {} of {n}{why}", models.len()));
    STAGE.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Stage::default).models = models;
}

/// The client was told of a new entity.
pub fn note(id: u32, kind: &str) {
    let kind = kind.strip_prefix("minecraft:").unwrap_or(kind);
    // A client's search leaves some kinds out (crystals, tridents, stands, bottles o' enchanting).
    if KINDS.iter().any(|k| k.java == kind) {
        TOLD.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, (kind.to_string(), 0));
    }
}

/// Once a tick: which things there are.
pub fn tick(host: &dyn ClientHost) {
    let ready = STAGE.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|s| !s.models.is_empty());
    // A client lists only what is in a box.
    let eye = host.camera().filter(|_| ready).map(|c| c.position);
    let near = eye.and_then(|p| host.level(host.dimension())?.entities_in(host, p.map(|c| c - 128.0), p.map(|c| c + 128.0)));
    let all = near.unwrap_or_default();
    let mut seen = Vec::new();
    for e in all {
        let Some(kind) = e.kind(host) else { continue };
        let id = kind.id(host).to_string();
        let id = id.strip_prefix("minecraft:").unwrap_or(&id);
        if let Some(i) = KINDS.iter().position(|k| k.java == id && !(k.item && crate::mod_off())) {
            seen.push((e.id(), i));
        }
    }
    if let Some(told) = TOLD.lock().unwrap().as_mut() {
        told.retain(|id, (kind, missing)| {
            let found = host.entity(*id).and_then(|e| e.position(host));
            *missing = if found.is_some() { 0 } else { *missing + 1 };
            if *missing == 1 || (found.is_some() && !seen.iter().any(|(s, _)| s == id)) {
                static LOGGED: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());
                let mut logged = LOGGED.lock().unwrap();
                let line = (kind.clone(), found.is_some());
                if !logged.contains(&line) {
                    crate::debug(&format!("told of a {kind}: at {found:.1?}"));
                    logged.push(line);
                }
            }
            if let (Some(_), Some(i)) = (found.filter(|_| ready), KINDS.iter().position(|k| k.java == *kind && !(k.item && crate::mod_off()))) {
                if !seen.iter().any(|(s, _)| s == id) {
                    seen.push((*id, i));
                }
            }
            *missing < 100
        });
    }
    // Not just those seen: a new one's flat item would show until the next tick.
    *HIDDEN.lock().unwrap() = Some(KINDS.iter().filter(|k| k.item && ready && !crate::mod_off()).map(|k| k.java).collect());
    *SEEN.lock().unwrap() = seen;
}

/// Whether the game must draw the item under one of the mod's own item nodes: not when it is a
/// thrown thing's, of a kind the mod draws. `owner` is the type of what the item is drawn for.
pub fn shows_item(node: &str, owner: Option<&str>) -> bool {
    is(node, THROWN) && !owner.is_some_and(hides)
}

/// Whether the mod draws things of a kind itself, so the game must not.
pub fn hides(kind: &str) -> bool {
    let kind = kind.strip_prefix("minecraft:").unwrap_or(kind);
    HIDDEN.lock().unwrap().as_ref().is_some_and(|h| h.contains(kind))
}

const COLOURS: [&str; 16] = ["white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "black"];

fn colour(t: &Tag) -> Option<f64> {
    match tag_str(t) {
        Some(s) => COLOURS.iter().position(|c| *c == s.trim_start_matches("minecraft:")).map(|i| i as f64),
        None => tag_num(t),
    }
}

/// The integrated server: what each thing's looks depend on that the client can't read.
pub fn server_tick(host: &mut dyn mod_api::ServerHost) {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let seen = SEEN.lock().unwrap().clone();
    let known: HashSet<u32> = FACTS.lock().unwrap().as_ref().map(|f| f.keys().copied().collect()).unwrap_or_default();
    let mut read: Vec<(u32, Facts)> = Vec::new();
    let mut worn = Vec::new();
    for (id, i) in &seen {
        let java = KINDS[*i].java;
        // Orbs grow as they merge, cushions are dyed and stands posed; the rest never change.
        let due = match java {
            "experience_orb" | "cushion" | "armor_stand" => !known.contains(id) || (n + *id as u64) % 10 == 0,
            "wither_skull" | "splash_potion" | "lingering_potion" | "egg" | "arrow" | "spectral_arrow" | "trident" => !known.contains(id),
            _ => false,
        };
        if !due {
            continue;
        }
        let Some(e) = host.entity(*id) else { continue };
        let Some(nbt) = e.nbt(host) else { continue };
        if java == "armor_stand" {
            worn.push((*id, mobs::read_worn(&*host, e).to_vec()));
        }
        read.push((*id, facts_of(java, &nbt)));
    }
    let mut g = FACTS.lock().unwrap();
    let facts = g.get_or_insert_with(HashMap::new);
    facts.extend(read);
    let mut w = WORN.lock().unwrap();
    let stands = w.get_or_insert_with(HashMap::new);
    stands.extend(worn);
    if n % 40 == 0 {
        stands.retain(|id, _| seen.iter().any(|(s, _)| s == id));
        facts.retain(|id, _| seen.iter().any(|(s, _)| s == id));
    }
}

fn facts_of(java: &str, nbt: &mod_api::Compound) -> Facts {
    match java {
        "experience_orb" => {
            let v = tag(nbt, "Value").and_then(tag_num).unwrap_or(1.0);
            // `ExperienceOrb.getIcon`.
            let steps = [3.0, 7.0, 17.0, 37.0, 73.0, 149.0, 307.0, 617.0, 1237.0, 2477.0];
            vec![("texture_frame_index", Value::Num(steps.iter().filter(|s| v >= **s).count() as f64))]
        }
        "arrow" | "spectral_arrow" | "trident" => match tag(nbt, "Rotation") {
            Some(Tag::List(l)) if l.len() == 2 => {
                let [yaw, pitch] = [0, 1].map(|i| Value::Num(tag_num(&l[i]).unwrap_or(0.0)));
                vec![("stuck_yaw", yaw), ("stuck_pitch", pitch)]
            }
            _ => Vec::new(),
        },
        "armor_stand" => {
            let on = |k: &str| Value::Num(tag(nbt, k).and_then(tag_num).unwrap_or(0.0));
            let mut f = vec![("unseen", on("Invisible")), ("small", on("Small")), ("no_plate", on("NoBasePlate"))];
            // Only the parts it was given a turn for are in its data.
            for ((java, _), names) in PARTS.iter().zip(TURNS) {
                if let Some(Tag::List(l)) = tag(nbt, "Pose").and_then(|p| sub(p, java)) {
                    f.extend(names.into_iter().zip(l).map(|(n, t)| (n, Value::Num(tag_num(t).unwrap_or(0.0)))));
                }
            }
            f
        }
        "wither_skull" => vec![("dangerous", Value::Num(tag(nbt, "dangerous").and_then(tag_num).unwrap_or(0.0)))],
        "cushion" => {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| crate::debug(&format!("a cushion's data: {nbt:?}")));
            let c = ["color", "Color", "variant"].iter().find_map(|k| tag(nbt, k)).and_then(colour);
            vec![("variant", Value::Num(c.unwrap_or(0.0)))]
        }
        "egg" => {
            let item = tag(nbt, "Item").and_then(|i| sub(i, "id")).and_then(tag_str).unwrap_or_default();
            let climate = if item.ends_with("brown_egg") { "warm" } else if item.ends_with("blue_egg") { "cold" } else { "temperate" };
            vec![("prop:climate_variant", Value::str(climate))]
        }
        _ => {
            let c = tag(nbt, "Item").and_then(|i| sub(i, "components")).and_then(|c| sub(c, "minecraft:potion_contents"));
            let potion = c.and_then(|c| tag_str(c).or_else(|| sub(c, "potion").and_then(tag_str)));
            vec![("variant", Value::Num(potion.and_then(|p| crate::pack::bedrock_potion_id(&p)).unwrap_or(0) as f64))]
        }
    }
}

/// Yaw and pitch (up) of a direction, as Java counts a projectile's.
fn heading(v: [f64; 3]) -> Option<[f32; 2]> {
    let flat = v[0].hypot(v[2]);
    (flat + v[1].abs() > 1e-4).then(|| [v[0].atan2(v[2]).to_degrees() as f32, v[1].atan2(flat).to_degrees() as f32])
}

fn between(a: f32, b: f32, t: f32) -> f32 {
    a + ((b - a + 540.0).rem_euclid(360.0) - 180.0) * t
}

/// How steep the rail under a cart is, along the cart's own length, in degrees; `None` off the rails.
fn slope(host: &dyn ClientHost, level: Option<LevelRef>, pos: [f64; 3], yaw: f32) -> Option<f64> {
    let level = level?;
    let at = pos.map(|c| c.floor() as i32);
    for down in 0..2 {
        let Some(shape) = level.block_state(host, [at[0], at[1] - down, at[2]]).and_then(|s| s.property(&host.block_states(), "shape").ok().flatten().map(str::to_string)) else { continue };
        let up = match shape.as_str() {
            "ascending_east" => [1.0, 0.0],
            "ascending_west" => [-1.0, 0.0],
            "ascending_south" => [0.0, 1.0],
            "ascending_north" => [0.0, -1.0],
            _ => return Some(0.0),
        };
        let (s, c) = (yaw as f64).to_radians().sin_cos();
        return Some(if c * up[0] + s * up[1] >= 0.0 { 45.0 } else { -45.0 });
    }
    None
}

/// A thrown trident flies prongs first, hung by them. No animation turns it: the game does
/// (`ThrownTridentRenderer`), and its model stands upside down to Bedrock's.
fn trident_base(yaw: f32, pitch: f32) -> Mat4 {
    let s = 1.0 / 16.0;
    Mat4::scale([s, s, s])
        .mul(&Mat4::euler_zyx([0.0, yaw - 90.0, 0.0]))
        .mul(&Mat4::euler_zyx([180.0, 0.0, pitch + 90.0]))
        .mul(&Mat4::translate([0.0, -24.0, 0.0]))
}

/// Copies of each model to draw, by its key.
type Copies<'m> = HashMap<&'m str, (ModelRef, Vec<ModelInstance>)>;

/// The game's own stands (src/mixins/stands.rs), once a tick.
pub fn stands(all: impl Iterator<Item = (u32, [[f32; 3]; 6], [bool; 3])>) {
    let mut g = STANDS.lock().unwrap_or_else(|p| p.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    map.clear();
    map.extend(all.map(|(id, turns, flags)| (id, (turns, flags))));
}

/// What flies that a mod can't look up (src/mixins/stands.rs), once a tick.
pub fn flights(all: impl Iterator<Item = (u32, [f64; 3], [f64; 3])>) {
    let mut g = FLIGHTS.lock().unwrap_or_else(|p| p.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    let before = std::mem::take(map);
    // One not given its id yet has none.
    map.extend(all.filter(|(id, ..)| *id != 0).map(|(id, was, now)| (id, Flight { age: before.get(&id).map_or(0, |f| f.age + 1), was, now })));
}

/// Draws the things, after the world's solid blocks.
pub fn draw(host: &dyn ClientHost, d: &mut dyn mod_api::WorldDrawContext) {
    let seen = SEEN.lock().unwrap().clone();
    let mut stage = STAGE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(Stage { models, views, logged }) = stage.as_mut() else { return };
    views.retain(|id, _| seen.iter().any(|(s, _)| s == id));
    if let Some(h) = HITS.lock().unwrap().as_mut() {
        h.retain(|id, h| h.ticks() < 200.0 || seen.iter().any(|(s, _)| s == id));
    }
    let Some(cam) = host.camera() else { return };
    if seen.is_empty() || models.is_empty() {
        return;
    }
    let guard = crate::LOADED.lock().unwrap();
    let Some(loaded) = guard.as_ref() else { return };
    let level = host.level(host.dimension());
    let mut copies: Copies<'_> = HashMap::new();
    let ahead = [-cam.view[2] as f64, -cam.view[6] as f64, -cam.view[10] as f64];
    let partial = cam.partial_tick as f32;
    for (id, i) in seen {
        let kind = &KINDS[i];
        let Some(e) = host.entity(id) else { continue };
        let flight = FLIGHTS.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|f| f.get(&id).copied());
        let Some(pos) = flight.map(|f| f.now).or_else(|| e.position(host)) else { continue };
        let at = match flight {
            Some(f) => [0, 1, 2].map(|i| f.was[i] + (f.now[i] - f.was[i]) * partial as f64),
            None => crate::fx::smooth(id, pos, partial as f64),
        };
        let to = [0, 1, 2].map(|i| at[i] - cam.position[i]);
        let far = to.iter().map(|n| n * n).sum::<f64>();
        let behind = far > 25.0 && (0..3).map(|i| to[i] * ahead[i]).sum::<f64>() < -4.0;
        let stand = kind.java == "armor_stand";
        let hidden = mobs::hidden(host, e);
        if far > 128.0 * 128.0 || behind || (hidden == Some(true) && !stand) {
            continue;
        }
        let mut facts = FACTS.lock().unwrap().as_ref().and_then(|f| f.get(&id).cloned()).unwrap_or_default();
        if stand && facts.is_empty() {
            // Not the user's own world: what the client was told.
            if let Some((turns, flags)) = STANDS.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|s| s.get(&id)) {
                facts.extend(["unseen", "small", "no_plate"].into_iter().zip(flags.map(|f| Value::Num(f as u8 as f64))));
                for ((names, now), rest) in TURNS.into_iter().zip(turns).zip(REST) {
                    // One in its first place is left to the pack, as when its data is read.
                    if *now != rest {
                        facts.extend(names.into_iter().zip(now.map(|n| Value::Num(n as f64))));
                    }
                }
            }
        }
        let fact = |name: &str| facts.iter().find(|(k, _)| *k == name).map(|(_, v)| v.num());
        // Maps hang their floating texts on unseen stands: one is drawn only when it is known to be
        // seen. What it wears always is.
        let unseen = stand && (hidden == Some(true) || fact("unseen") == Some(1.0) || (fact("unseen").is_none() && hidden.is_none()));
        let mut wear = crate::Moves::default();
        let mut hands: [Option<mod_api::ItemStack>; 2] = [None, None];
        if stand {
            use mod_api::EquipmentSlot as Slot;
            let server = WORN.lock().unwrap().as_ref().and_then(|w| w.get(&id).cloned()).or_else(|| mobs::told(host, e).map(|t| t.to_vec()));
            for (i, slot) in [Slot::Head, Slot::Chest, Slot::Legs, Slot::Feet].into_iter().enumerate() {
                let st = match &server {
                    Some(s) => s[i].clone(),
                    None => mod_api::LivingRef::new(e).equipment(host, slot),
                };
                mobs::wear(&mut wear, i, st.as_ref(), None);
            }
            for (i, slot) in [Slot::MainHand, Slot::OffHand].into_iter().enumerate() {
                let st = match &server {
                    Some(s) => s.get(4 + i).cloned().flatten(),
                    None => mod_api::LivingRef::new(e).equipment(host, slot),
                };
                hands[i] = st.filter(|s| !matches!(crate::item_id(s).as_str(), "" | "minecraft:air"));
                if let Some(s) = &hands[i] {
                    mobs::note_held(id, i == 1, s);
                }
            }
        }
        let armoured = stand && crate::wears_armor(&wear);
        if unseen && !armoured && hands.iter().all(Option::is_none) {
            continue;
        }
        // Only what is in view gets here: the fireballs' trails and a stand's poses ask.
        facts.push(("is_on_screen", Value::Num(1.0)));
        let fact = |name: &str| facts.iter().find(|(k, _)| *k == name).map(|(_, v)| v.num());
        let small = fact("small").map_or_else(|| stand && e.dimensions(host).is_some_and(|d| d[1] > 0.0 && d[1] < 1.2), |v| v == 1.0);
        let no_plate = fact("no_plate") == Some(1.0);
        let posed: Vec<(&str, [f64; 3])> = PARTS.iter().zip(TURNS).filter_map(|((_, bone), n)| Some((*bone, [fact(n[0])?, fact(n[1])?, fact(n[2])?]))).collect();
        let boat = wood(kind.java);
        if let Some(w) = boat {
            facts.push(("variant", Value::Num(w as f64)));
        }
        let mut rock = 0.0;
        if let Some(h) = HITS.lock().unwrap().as_ref().and_then(|h| h.get(&id)) {
            // The pack takes the part of the tick off again.
            let [hurt, damage] = h.left();
            rock = (hurt.sin() * hurt * damage / 10.0 * h.dir) as f32;
            facts.push(("hurt_direction", Value::Num(h.dir)));
            facts.push(("hurt_time", Value::Num(if hurt > 0.0 { hurt + partial as f64 } else { 0.0 })));
            facts.push(("structural_integrity", Value::Num(40.0 - damage - partial as f64)));
        }
        let dangerous = facts.iter().any(|(k, v)| *k == "dangerous" && v.truthy());
        let bedrock = if dangerous { "minecraft:wither_skull_dangerous" } else { kind.bedrock };
        let mut vel = match flight {
            Some(f) => [0, 1, 2].map(|i| f.now[i] - f.was[i]),
            None => e.velocity(host).unwrap_or([0.0; 3]),
        };
        // Java keeps pulling down what already lies on the ground.
        if vel[1] < 0.0 && vel[1] > -0.1 && e.on_ground(host) == Some(true) {
            vel[1] = 0.0;
        }
        let spin = e.rotation(host).unwrap_or([0.0; 2]);
        let tick = e.tick_count(host).map(|t| t as i64).or(flight.map(|f| f.age)).unwrap_or(0);
        let given = [spin[0] as f32, spin[1] as f32];
        // How it was stuck in a block before the world was opened.
        let stuck = ["stuck_yaw", "stuck_pitch"].map(|n| facts.iter().find(|(k, _)| *k == n).map_or(0.0, |(_, v)| v.num() as f32));
        let heading_now = |before: [f32; 2]| match kind.turn {
            Turn::Motion => heading(vel).unwrap_or(before),
            // One the client was given no turn for goes by its motion too.
            Turn::Rotation if given == [0.0; 2] => heading(vel).unwrap_or(if before == [0.0; 2] { stuck } else { before }),
            _ => given,
        };
        if !views.get(&id).is_some_and(|v| v.kind == i && v.bedrock == bedrock) {
            let Some(runner) = Runner::for_entity(loaded.pack.clone(), bedrock) else {
                if logged.insert(bedrock.to_string()) {
                    crate::debug(&format!("thing {bedrock} is not in the pack"));
                }
                continue;
            };
            let mut pivots = HashMap::new();
            for b in runner.def().geometry.values().filter_map(|g| loaded.pack.geometries.get(g)).flat_map(|g| &g.bones) {
                pivots.entry(b.key.clone()).or_insert(b.pivot.map(|n| n as f64));
            }
            views.insert(id, View { kind: i, bedrock, runner, pivots, last: Instant::now(), turn: [heading_now([0.0; 2]); 2], tick, bubble: 0.0, armor: Default::default(), held: Default::default(), place: (at, 0.0, Mat4::translate([0.0; 3])) });
        }
        let view = views.get_mut(&id).unwrap();
        if view.tick != tick {
            view.tick = tick;
            view.turn = [view.turn[1], heading_now(view.turn[1])];
        }
        let [yaw, pitch] = [0, 1].map(|i| between(view.turn[0][i], view.turn[1][i], partial));
        let dt = view.last.elapsed().as_secs_f64().min(0.25);
        view.last = Instant::now();
        let body = if kind.turn == Turn::Body { yaw } else { 0.0 };
        let flies = matches!(kind.turn, Turn::Rotation | Turn::Motion);
        let r = MobRender {
            id,
            kind: kind.java,
            custom_name: None,
            baby: false,
            partial,
            age: tick as f32 + partial,
            body_yaw: body,
            head_yaw: if flies { yaw } else { 0.0 },
            pitch: if flies { pitch } else { 0.0 },
            walk_position: 0.0,
            walk_speed: 0.0,
            hurt_time: 0,
            death_time: 0,
            on_ground: e.on_ground(host).unwrap_or(false),
        };
        let mut mh = MobHost::of_thing(host, &r, e, at, vel, facts, std::mem::take(&mut view.pivots));
        let run = &mut view.runner;
        let cart = bedrock == "minecraft:minecart";
        let rail = if cart { slope(host, level, pos, yaw) } else { None };
        if cart {
            run.set_var("rail_rotation.z", rail.unwrap_or(0.0));
        }
        let mut pose = run.frame(&mut mh, dt);
        for (bone, turn) in &posed {
            pose.bones.entry(bone.to_string()).or_default().rotation = *turn;
        }
        let fired = crate::queue_sounds(run, Some(at));
        run.burning = mh.on_fire;
        let mut draws = run.render(&mut mh);
        if no_plate {
            draws.iter_mut().for_each(|d| d.hidden.push("baseplate".into()));
        }
        let scale = run.def().scale.clone().map(|p| run.eval(&mut mh, &p).num()).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0) as f32;
        // A cart's wheels hang under the model's floor: on the rail, or sunk in the ground.
        let lift = if rail.is_some() { 2.0 / 16.0 } else { 0.0 };
        let scale = if small { scale * 0.5 } else { scale };
        let mut base = Mat4::translate([0.0, lift, 0.0]).mul(&mobs::body_base([scale; 3], 0.0, 0.0, 0.0));
        if boat.is_some() {
            // Rocked by a blow, or by a bubble column under it.
            let feet = [at[0], at[1] + 0.05, at[2]].map(|c| c.floor() as i32);
            let bubbles = level.and_then(|l| l.block(host, feet)).is_some_and(|b| b.id(host).ends_with("bubble_column"));
            view.bubble = (view.bubble + if bubbles { 2.0 } else { -2.0 } * dt as f32).clamp(0.0, 1.0);
            let sway = 10.0 * (0.5 * (tick as f32 + partial)).sin() * view.bubble;
            if rock != 0.0 || sway != 0.0 {
                let mid = [0.0, 0.375, 0.0];
                base = Mat4::translate(mid).mul(&Mat4::euler_zyx([rock + sway, 0.0, sway])).mul(&Mat4::translate(mid.map(|m| -m))).mul(&base);
            }
            // Its model lies along x, 18 pixels up (`AbstractBoatRenderer`).
            base = base.mul(&Mat4::euler_zyx([0.0, 90.0, 0.0])).mul(&Mat4::translate([0.0, -18.0, 0.0]));
        }
        let space = Space::body(at, body as f64);
        let base = if kind.java == "trident" { trident_base(yaw, pitch) } else { base };
        let drawn: Vec<&str> = draws.iter().map(|d| d.geometry.as_str()).collect();
        crate::fx::run(host, run, (id as u64) << 4, fired, &pose, &drawn, &base, &space, None, &mut mh, dt);

        let block = [at[0], at[1] + 0.1, at[2]].map(|c| c.floor() as i32);
        let of = |l: LightLayer| level.and_then(|x| x.brightness(host, l, block)).unwrap_or(15).clamp(0, 15) as u8;
        let light = LightCoords::new(of(LightLayer::Block), of(LightLayer::Sky)).unwrap_or(LightCoords::FULL_BRIGHT);
        glow::begin(Some(space), None);
        for dr in draws.iter().filter(|_| !unseen) {
            let Some(geo) = loaded.pack.geometries.get(&dr.geometry) else { continue };
            for miss in place(loaded, models, geo, &geo.bone_matrices(&pose), dr, &base, &space, light, &mut copies) {
                if !logged.contains(&miss) {
                    crate::debug(&format!("thing part not drawn: {miss}"));
                    logged.insert(miss);
                }
            }
        }
        let rig = draws.iter().filter_map(|dr| loaded.pack.geometries.get(&dr.geometry)).find(|g| g.by_key.contains_key("head"));
        if let Some(rig) = rig.filter(|_| armoured) {
            let mats = rig.bone_matrices(&pose);
            for slot in 0..4 {
                let Some(piece) = crate::worn_armor_attachable(slot, wear.armor_ids[slot], false) else {
                    view.armor[slot] = None;
                    continue;
                };
                if view.armor[slot].as_ref().is_none_or(|(have, _)| *have != piece) {
                    view.armor[slot] = loaded.pack.attachables.get(&piece).cloned().map(|def| (piece.clone(), Runner::new(loaded.pack.clone(), def)));
                }
                let Some((_, r)) = view.armor[slot].as_mut() else { continue };
                r.eval_setup(run.vars_mut(), &mut mh);
                crate::set_worn_vars(r, slot, &wear);
                let worn = r.frame(&mut mh, dt);
                for dr in &r.render(&mut mh) {
                    let Some(geo) = loaded.pack.geometries.get(&dr.geometry) else { continue };
                    let (layers, trim) = crate::worn_layers(loaded, slot, &wear, dr);
                    for part in crate::worn_parts(geo, &worn, rig, &mats, &base) {
                        for l in &layers {
                            if trim {
                                lay_trim(geo, &part, l, light);
                                continue;
                            }
                            // The second texture is the shine, laid below.
                            let mut solid = l.clone();
                            solid.textures.truncate(1);
                            for miss in place(loaded, models, geo, &part.mats, &solid, &part.base, &space, light, &mut copies) {
                                if !logged.contains(&miss) {
                                    crate::debug(&format!("worn part not drawn: {miss}"));
                                    logged.insert(miss);
                                }
                            }
                            if wear.armor_glint[slot] {
                                lay_glint(loaded, geo, &part, l, &space);
                            }
                        }
                    }
                }
            }
        }
        if stand {
            view.place = (at, body, base);
            for (i, stack) in hands.iter().enumerate() {
                let bone = if i == 1 { "leftitem" } else { "rightitem" };
                let hand = draws.iter().filter_map(|dr| loaded.pack.geometries.get(&dr.geometry)).find_map(|g| g.by_key.get(bone).map(|b| (&**g, *b)));
                let (Some(stack), Some(hand)) = (stack, hand) else {
                    view.held[i] = None;
                    continue;
                };
                let item = crate::item_id(stack);
                if view.held[i].as_ref().is_none_or(|(h, _)| h.id != item) {
                    let def = if crate::held_by_player(&item) { None } else { loaded.pack.attachable_of(&item, bedrock) };
                    view.held[i] = Some((mobs::HeldItem::new(loaded, &item, def), false));
                }
                let Some((h, shines)) = view.held[i].as_mut() else { continue };
                *shines = crate::foil(stack).unwrap_or_else(|| crate::foil_by_default(&item));
                h.step(host, loaded, &mut mh, run, hand, &pose, Some(stack), i == 1, &space, &base, dt);
            }
        }
        view.pivots = mh.take_pivots();
        glow::begin(None, None);
        if tick > 30 && kind.turn == Turn::Rotation && logged.insert(format!("turn {}", kind.java)) {
            crate::debug(&format!("thing {} after a while: given {given:?}, motion {vel:.2?}, drawn at {yaw:.0} {pitch:.0}", kind.java));
        }
        if logged.insert(format!("drawn {}", kind.java)) {
            crate::debug(&format!("thing {}: {} at {at:.1?} yaw {yaw:.0} pitch {pitch:.0} scale {scale} {:?} light {light:?}", kind.java, drawn.join(","), draws.first().map(|d| &d.textures)));
        }
    }
    for (key, (model, list)) in &copies {
        if let Err(e) = d.draw_model_instances(*model, list) {
            if logged.insert(format!("{key} {e:?}")) {
                crate::debug(&format!("thing model {key} refused: {e:?}"));
            }
        }
    }
}

/// The turn of stand `id`, when it holds something the mod draws.
pub fn stand_turn(id: u32) -> Option<f32> {
    let g = STAGE.lock().unwrap_or_else(|p| p.into_inner());
    let v = g.as_ref()?.views.get(&id)?;
    v.held.iter().flatten().any(|(h, _)| h.is_ready()).then_some(v.place.1)
}

/// Draws what stand `id` holds, where the game would (src/mixins/stand_items.rs): which hands.
pub fn stand_hands(id: u32, d: &mut dyn mod_api::BlockEntityDrawContext) -> [bool; 2] {
    let g = STAGE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(v) = g.as_ref().and_then(|s| s.views.get(&id)) else { return [false; 2] };
    let guard = crate::LOADED.lock().unwrap();
    let Some(loaded) = guard.as_ref() else { return [false; 2] };
    let (at, turn, base) = &v.place;
    glow::begin(Some(Space::body(*at, *turn as f64)), None);
    let drawn = [0, 1].map(|i| match &v.held[i] {
        Some((h, shines)) if h.is_ready() => {
            h.draw(&mut *d, loaded, base, *shines);
            true
        }
        _ => false,
    });
    glow::begin(None, None);
    drawn
}

/// A face's place on its texture, in fractions.
fn fraction(geo: &Geometry, uv: [f32; 4]) -> [f32; 4] {
    [uv[0] / geo.texture_width, uv[1] / geo.texture_height, uv[2] / geo.texture_width, uv[3] / geo.texture_height]
}

/// One shade of a stand's armour trim, over the piece.
fn lay_trim(geo: &Geometry, part: &crate::WornPart, l: &runner::Draw, light: LightCoords) {
    let Some(texture) = l.textures.first() else { return };
    let light = (light.sky as u32) << 4 | (light.block as u32) << 12;
    geo.mesh_with(&part.mats, |b| l.hidden.iter().any(|h| *h == geo.bones[b].key), |_, corners, uv| {
        glow::relay(corners.map(|p| part.at(p, true)), fraction(geo, uv), texture, l.color.unwrap_or([1.0; 4]), light);
    });
}

/// The enchantment's shine over a stand's armour.
fn lay_glint(loaded: &crate::Loaded, geo: &Geometry, part: &crate::WornPart, l: &runner::Draw, space: &Space) {
    let Some(texture) = l.textures.first() else { return };
    let flags: Vec<glow::Flags> = geo.bones.iter().map(|b| {
        let mat = l.materials.iter().rev().find(|(pat, _)| render::matches(pat, &b.key)).map_or("", |(_, m)| m.as_str());
        glow::flags(&loaded.materials, mat)
    }).collect();
    let peak = if flags.iter().any(|f| f.glint) { glow::peak(&loaded.materials, l.textures.get(1)) } else { Some([0.80, 0.60, 1.0]) };
    let (Some(peak), Some(mask)) = (peak, loaded.masks.get(&texture.to_ascii_lowercase())) else { return };
    let skip = |b: usize| flags[b].add || flags[b].blend || flags[b].outline || flags[b].mark || l.hidden.iter().any(|h| *h == geo.bones[b].key);
    geo.mesh_with(&part.mats, skip, |_, corners, uv| {
        glow::sheen(space, corners.map(|p| part.base.point(p)), fraction(geo, uv), Some(mask), peak);
    });
}

/// Adds a draw's bones to `copies`, and its glows and see-through parts to the world's layers.
/// Returns the parts it could not.
#[allow(clippy::too_many_arguments)]
fn place<'m>(
    loaded: &crate::Loaded,
    models: &'m HashMap<String, ModelRef>,
    geo: &Geometry,
    mats: &[Mat4],
    draw: &runner::Draw,
    base: &Mat4,
    space: &Space,
    light: LightCoords,
    copies: &mut Copies<'m>,
) -> Vec<String> {
    let mut missing = Vec::new();
    let Some((tint, lit)) = crate::rc_tint(draw, 0xFFFFFF) else { return missing };
    let c = |t: u32, s: u32| (t >> s & 0xFF) as f32 / 255.0;
    // Bedrock mixes a colour into the texture; a tint can only darken it. So where the sheets have
    // its shape in white, the colour is laid over instead.
    let plain = tint;
    let mixed = mobs::flash_color(draw.overlay).filter(|_| draw.textures.first().is_some_and(|t| crate::fx::has(&format!("{}|v", t.to_ascii_lowercase()))));
    let tint = match draw.overlay {
        Some([r, g, b, a]) if a > 0.004 => {
            let mix = |s: u32, to: f32| ((((c(tint, s) * (1.0 - a) + to * a).clamp(0.0, 1.0)) * 255.0).round() as u32) << s;
            mix(16, r) | mix(8, g) | mix(0, b)
        }
        _ => tint,
    };
    let light = if lit { LightCoords::FULL_BRIGHT } else { light };
    let geo_size = [geo.texture_width, geo.texture_height];
    let anim_uv = crate::uv_anim(draw, geo_size);
    let moved = draw.uv_anim.is_some_and(|a| a != [0.0, 0.0, 1.0, 1.0]);
    let color = [c(tint, 16), c(tint, 8), c(tint, 0), draw.color.map_or(1.0, |c| c[3])];
    let bare = [c(plain, 16), c(plain, 8), c(plain, 0)];
    // What a solid part is tinted with.
    let tint = if mixed.is_some() { plain } else { tint };
    let shine = (!lit).then_some((light.sky as u32) << 4 | (light.block as u32) << 12);
    for (b, bone) in geo.bones.iter().enumerate() {
        let m = &mats[b].0;
        let nothing = (0..3).all(|c| (0..3).all(|r| m[c][r].abs() < 1e-6));
        if nothing || (bone.cubes.is_empty() && bone.texture_meshes.is_empty()) || draw.hidden.iter().any(|h| *h == bone.key) {
            continue;
        }
        let mat = draw.materials.iter().rev().find(|(pat, _)| render::matches(pat, &bone.key)).map_or("entity_alphatest", |(_, m)| m.as_str());
        let kind = loaded.materials.get(mat).map(String::as_str);
        let f = glow::flags(&loaded.materials, mat);
        let moving = moved && f.moves;
        if f.mark {
            geo.mesh_placed(&mats, |x| x != b, |p| base.point(p), |_, placed, _| glow::mark(placed));
        }
        if kind == Some("hidden") && !f.outline {
            continue;
        }
        for (layer, texture) in draw.textures.iter().enumerate() {
            let low = texture.to_ascii_lowercase();
            // The pack's blank, and a glint texture.
            if low.ends_with("/bge") || (layer > 0 && f.glint) {
                continue;
            }
            if f.add || f.blend || f.outline || moving {
                let mut shown = true;
                geo.mesh_placed(&mats, |x| x != b, |p| base.point(p), |_, placed, uv| {
                    let mut turned = (placed, uv);
                    if bone.inside_out {
                        let Some(t) = glow::inner(&f, placed, uv) else { return };
                        turned = t;
                    }
                    let (placed, uv) = turned;
                    // An outline is a shell round the model: only its far side shows.
                    if f.outline && !bone.inside_out && !glow::seen_from_behind(placed) {
                        return;
                    }
                    let uv = if moving { anim_uv(uv) } else { uv };
                    let part = [uv[0] / geo_size[0], uv[1] / geo_size[1], uv[2] / geo_size[0], uv[3] / geo_size[1]];
                    let shade = (!f.add).then_some((light.sky as u32) << 4 | (light.block as u32) << 12);
                    match mixed.filter(|_| f.blend && !f.add && !f.outline && layer == 0 && crate::fx::has(&format!("{low}|w"))) {
                        Some([r, g, b, a]) => {
                            let left = [bare[0] * (1.0 - a), bare[1] * (1.0 - a), bare[2] * (1.0 - a), color[3]];
                            shown &= glow::face(placed, part, &low, left, shade, f, bone.inside_out);
                            glow::wash(placed, part, &low, [r * a, g * a, b * a, color[3]], shade, true, f.cull);
                        }
                        None => shown &= glow::face(placed, part, &low, color, shade, f, bone.inside_out),
                    }
                });
                if shown && bone.texture_meshes.is_empty() {
                    continue;
                }
                if f.add || f.outline {
                    missing.push(format!("{}|{} glow {low}", geo.id, bone.key));
                    continue;
                }
            }
            // As on mobs: what an outline may not cover is laid over the frame's outlines again.
            if !f.add && !bone.inside_out && loaded.materials.get(&format!("#{mat}")).is_some_and(|s| s == "w") {
                geo.mesh_with(&mats, |x| x != b, |_, corners, uv| {
                    let uv = if moving { anim_uv(uv) } else { uv };
                    glow::relay(corners.map(|p| base.point(p)), fraction(geo, uv), &low, [color[0], color[1], color[2], 1.0], (light.sky as u32) << 4 | (light.block as u32) << 12);
                });
            }
            if let (Some(over), 0) = (mixed, layer) {
                geo.mesh_with(&mats, |x| x != b, |_, corners, uv| {
                    glow::wash(corners.map(|p| base.point(p)), fraction(geo, uv), &low, over, shine, false, true);
                });
            }
            let key = format!("{}|{}|{low}", geo.id, bone.key).to_ascii_lowercase();
            let turned = space.turned(&base.mul(&mats[b]));
            // What is as bright from every side has a model for each of its ways up: the one that
            // stands upright now is lit in full (`glow::upward`).
            let at = base.mul(&mats[b]);
            let rise = |u: [f32; 3]| (0..3).map(|k| at.0[k][1] * u[k]).sum::<f32>();
            let up = (0..6).max_by(|&i, &j| rise(glow::UPS[i]).total_cmp(&rise(glow::UPS[j]))).unwrap_or(0);
            let mut push = |key: &str, light: LightCoords, glows: bool| {
                let even = models.get_key_value(format!("{key}#{up}").as_str());
                let tint = if even.is_some() && !glows { [16, 8, 0].iter().fold(0, |t, s| t | ((c(tint, *s) * glow::LIGHT * 255.0).round() as u32) << s) } else { tint };
                let Some((k, model)) = even.or_else(|| models.get_key_value(key)) else { return false };
                let copy = ModelInstance::new(space.origin(), turned, 0xFF00_0000 | tint, light, Overlay::NONE);
                copies.entry(k.as_str()).or_insert_with(|| (*model, Vec::new())).1.push(copy);
                true
            };
            // As on mobs (`draw_mob`): glowing texels have their own copy, else all of it glows.
            let glows = format!("{key}__g");
            let has_glow = matches!(kind, Some("emissive_alpha" | "opaque_emissive" | "cutout_glow")) && models.contains_key(&glows);
            let whole = lit || kind == Some("emissive_alpha") && !has_glow;
            let own = if whole { LightCoords::FULL_BRIGHT } else { light };
            let opaque = matches!(kind, Some("opaque" | "opaque_emissive")) && layer == 0 && bone.texture_meshes.is_empty();
            if !(opaque && push(&format!("{key}__o"), own, whole)) && !push(&key, own, whole) {
                missing.push(key.clone());
            }
            if has_glow {
                push(&glows, LightCoords::FULL_BRIGHT, true);
            }
        }
    }
    missing
}
