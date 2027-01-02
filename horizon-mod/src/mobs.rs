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
use crate::{debug, draw_face, geo, render, tex_for, Kind, Loaded};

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

/// Seconds on a clock both the server's reads and the draws use.
fn clock() -> f64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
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

/// Other players and mannequins drawn lately: the server reads only their gear.
static PLAYERS: Mutex<Option<HashMap<u32, Instant>>> = Mutex::new(None);

/// What the game's arm poses said a humanoid holds (main hand, off hand) and when. It asks on
/// any server, once a tick for each hand that isn't empty.
static HELD: Mutex<Option<HashMap<u32, [Option<(Instant, mod_api::ItemStack)>; 2]>>> = Mutex::new(None);

pub fn note_held(id: u32, off: bool, stack: &mod_api::ItemStack) {
    let mut g = HELD.lock().unwrap_or_else(|p| p.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    if map.len() > 512 {
        map.retain(|_, h| h.iter().flatten().any(|(t, _)| t.elapsed().as_secs_f64() < 5.0));
    }
    let slot = &mut map.entry(id).or_default()[off as usize];
    match slot {
        Some((t, have)) if have == stack => *t = Instant::now(),
        _ => *slot = Some((Instant::now(), stack.clone())),
    }
}

/// Entity `id`'s held stacks as `note_held` last heard them; a hand not told of for a few ticks is empty.
fn held(id: u32) -> [Option<mod_api::ItemStack>; 2] {
    let g = HELD.lock().unwrap_or_else(|p| p.into_inner());
    let Some(h) = g.as_ref().and_then(|m| m.get(&id)) else { return [None, None] };
    [0, 1].map(|i| h[i].as_ref().filter(|(t, _)| t.elapsed().as_secs_f64() < 0.3).map(|(_, s)| s.clone()))
}

/// Entity `e`'s stacks as any server tells its clients, in `WORN`'s order; looked up anew every
/// tenth of a second.
pub fn told(host: &dyn ClientHost, e: mod_api::EntityRef) -> Option<[Option<mod_api::ItemStack>; 6]> {
    type Told = HashMap<u32, (Instant, Option<[Option<mod_api::ItemStack>; 6]>)>;
    static TOLD: Mutex<Option<Told>> = Mutex::new(None);
    use mod_api::EquipmentSlot as Slot;
    if let Some((t, have)) = TOLD.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|m| m.get(&e.id())) {
        if t.elapsed().as_secs_f64() < 0.1 {
            return have.clone();
        }
    }
    let now = host.client_living_snapshot(e).and_then(|s| s.equipment).map(|q| {
        [Slot::Head, Slot::Chest, Slot::Legs, Slot::Feet, Slot::MainHand, Slot::OffHand].map(|s| q[s as usize].clone())
    });
    let mut g = TOLD.lock().unwrap_or_else(|p| p.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    if map.len() > 512 {
        map.retain(|_, (t, _)| t.elapsed().as_secs_f64() < 1.0);
    }
    map.insert(e.id(), (Instant::now(), now.clone()));
    now
}

/// Another player's (or a mannequin's) gear, in `WORN`'s order: the integrated server's stacks,
/// or on someone else's server what it told this client, or its hands were heard to hold.
pub fn gear(host: &dyn ClientHost, e: mod_api::EntityRef) -> [Option<mod_api::ItemStack>; 6] {
    let id = e.id();
    PLAYERS.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).insert(id, Instant::now());
    worn(id).or_else(|| told(host, e)).unwrap_or_else(|| {
        let [main, off] = held(id);
        [None, None, None, None, main, off]
    })
}

/// Notes the piece worn in slot `i` (head, chest, legs, feet) by its stack or, if better, its name.
pub fn wear(mv: &mut crate::Moves, i: usize, st: Option<&mod_api::ItemStack>, named: Option<&str>) {
    // Either can be empty.
    let a = st.map_or(-2.0, |st| crate::armor_texture_type(&crate::item_id(st)));
    let b = named.filter(|id| !id.is_empty()).map_or(-2.0, crate::armor_texture_type);
    mv.armor_ids[i] = a.max(b);
    mv.armor_glint[i] = st.is_some_and(crate::has_foil);
    mv.armor_trim[i] = st.and_then(crate::armor_trim);
    let leather = st.is_some_and(|st| crate::item_id(st).contains("leather_")) || named.is_some_and(|id| id.contains("leather_"));
    let rgb = st.and_then(crate::dyed_color).or(leather.then_some(0xA06540));
    mv.armor_color[i] = rgb.map(|rgb| [16, 8, 0].map(|s| ((rgb >> s) & 255) as f64 / 255.0));
}

pub fn read_worn(host: &dyn mod_api::Host, e: mod_api::EntityRef) -> [Option<mod_api::ItemStack>; 6] {
    use mod_api::EquipmentSlot as Slot;
    let l = mod_api::LivingRef::new(e);
    [Slot::Head, Slot::Chest, Slot::Legs, Slot::Feet, Slot::MainHand, Slot::OffHand].map(|s| l.equipment(host, s))
}
static SYNCED: Mutex<Option<HashMap<u32, std::sync::Arc<Synced>>>> = Mutex::new(None);

/// A held item's A&S attachable, if it has one, and its last frame: its pose, its draws, and its
/// place in the mob's model.
pub(crate) struct HeldItem {
    pub id: String,
    run: Option<Runner>,
    last: Option<(crate::pose::Pose, Vec<runner::Draw>, geo::Mat4)>,
}

impl HeldItem {
    pub fn new(loaded: &crate::Loaded, id: &str, def: Option<std::sync::Arc<crate::pack::EntityDef>>) -> Self {
        HeldItem { id: id.to_string(), run: def.map(|d| Runner::new(loaded.pack.clone(), d)), last: None }
    }

    /// Whether A&S draws it, and it has run.
    pub fn is_ready(&self) -> bool {
        self.last.is_some()
    }

    /// Runs it a frame further on its holder `owner`: on bone `b` of `g`, posed by `pose`.
    #[allow(clippy::too_many_arguments)]
    pub fn step(&mut self, host: &dyn ClientHost, loaded: &crate::Loaded, mh: &mut MobHost, owner: &mut Runner, (g, b): (&geo::Geometry, usize), pose: &crate::pose::Pose, stack: Option<&mod_api::ItemStack>, left: bool, space: &crate::fx::Space, base: &geo::Mat4, dt: f64) {
        let Some(r) = self.run.as_mut() else { return };
        let foil = stack.and_then(crate::foil).unwrap_or_else(|| crate::foil_by_default(&self.id));
        mh.slot = Some(if left { "off_hand" } else { "main_hand" });
        r.eval_setup(owner.vars_mut(), mh);
        r.set_var("is_enchanted", foil as u8 as f64);
        mh.owner = std::mem::take(owner.vars_mut());
        let mut ipose = r.frame(mh, dt);
        if let Some(a) = stack.and_then(crate::potion_aux) {
            r.set_var("ggcegi", a);
        }
        let fired = crate::queue_sounds(r, Some(mh.pos));
        let idraws = crate::item_draws(r, mh);
        // Hung on the item bone as in a player's hand (`run_view`).
        let model = idraws.iter().find_map(|dr| loaded.pack.geometries.get(&dr.geometry));
        let top = model.and_then(|g| g.bones.iter().find(|b| b.binding.is_some())).is_none_or(|b| b.parent.is_none());
        let pv = g.bones[b].pivot;
        let root = g.bone_matrices(pose)[b].mul(&geo::Mat4::translate(if top { [pv[0], pv[1] - 24.0, pv[2]] } else { pv }));
        ipose.entity_root = Some(root);
        r.set_entity_root(Some(root));
        let names: Vec<&str> = idraws.iter().map(|d| d.geometry.as_str()).collect();
        crate::fx::run(host, r, (mh.r.id as u64) << 4 | (1 + left as u64), fired, &ipose, &names, &base.mul(&root), space, None, mh, dt);
        *owner.vars_mut() = std::mem::take(&mut mh.owner);
        mh.slot = None;
        self.last = Some((ipose, idraws, root));
    }

    /// Draws it as it last ran: the faces drawn, and of how many draws.
    pub fn draw(&self, d: &mut dyn mod_api::BlockEntityDrawContext, loaded: &crate::Loaded, base: &geo::Mat4, foil: bool) -> (u32, usize) {
        let Some((ipose, idraws, root)) = &self.last else { return (0, 0) };
        let tf = base.mul(root);
        let mut n = 0;
        for dr in idraws {
            let Some(g) = loaded.pack.geometries.get(&dr.geometry) else { continue };
            n += crate::draw_model(&mut *d, loaded, g, &g.bone_matrices(ipose), dr, &|p| tf.point(p), foil).0;
        }
        (n, idraws.len())
    }
}

/// Draws what a head wears as Java does (`CustomHeadLayer`).
pub(crate) fn draw_java_hat(d: &mut dyn mod_api::BlockEntityDrawContext, st: &mod_api::ItemStack, g: &geo::Geometry, mats: &[geo::Mat4], base: &geo::Mat4) -> bool {
    let Some(&b) = g.by_key.get("head") else { return false };
    let pv = g.bones[b].pivot;
    // A skull stands on the neck and is a little larger than the head; the rest sits about its
    // middle.
    let id = crate::item_id(st);
    let (up, size, turn) = if id.ends_with("_head") || id.ends_with("_skull") { (9.5, 1.1875, 180.0) } else { (4.0, 0.625, 0.0) };
    let m = base.mul(&mats[b]).mul(&geo::Mat4::translate([pv[0], pv[1] + up, pv[2]])).mul(&geo::Mat4::euler_zyx([0.0, turn, 0.0]));
    draw_java(d, st, &m, size, mod_api::ItemDisplayContext::Head)
}

/// Draws what A&S has no model of in a player's hand as Java does; `at`: the item bone's pivot.
pub(crate) fn draw_java_held(d: &mut dyn mod_api::BlockEntityDrawContext, st: &mod_api::ItemStack, at: &geo::Mat4, left: bool) -> bool {
    // As `draw_held`, from a standard arm's item bone.
    let m = at
        .mul(&geo::Mat4::scale([-1.0, -1.0, 1.0]))
        .mul(&geo::Mat4::euler_zyx([-90.0, 0.0, 0.0]))
        .mul(&geo::Mat4::euler_zyx([0.0, 180.0, 0.0]))
        .mul(&geo::Mat4::translate([0.0, 3.0, -3.0]));
    draw_java(d, st, &m, 1.0, if left { mod_api::ItemDisplayContext::ThirdPersonLeftHand } else { mod_api::ItemDisplayContext::ThirdPersonRightHand })
}

/// Draws a stack with the game's own model at `m` (pixels), `size` blocks large.
fn draw_java(d: &mut dyn mod_api::BlockEntityDrawContext, st: &mod_api::ItemStack, m: &geo::Mat4, size: f32, ctx: mod_api::ItemDisplayContext) -> bool {
    let m = m.0;
    let len = |v: [f32; 4]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let k = len(m[0]);
    if k < 1e-6 {
        return false;
    }
    let (axis, angle) = crate::glow::axis_angle([0, 1, 2].map(|i| {
        let l = len(m[i]).max(1e-9);
        [m[i][0] / l, m[i][1] / l, m[i][2] / l]
    }));
    d.push();
    d.translate([m[3][0], m[3][1], m[3][2]]);
    d.rotate_about(axis, angle, [0.0; 3]);
    d.scale([k * 16.0 * size; 3]);
    crate::spoil_tape();
    let ok = d.item(st, ctx, None, 0);
    d.pop();
    ok
}

/// A worn piece's attachable, as it last ran.
struct Worn {
    id: String,
    run: Runner,
    last: Option<(crate::pose::Pose, Vec<runner::Draw>)>,
    /// The time since then.
    due: f64,
}

/// What a mob's last whole draw sent, drawn again until its animation moves on.
struct Taped {
    parts: Vec<crate::Sent>,
    /// The layers that went to the world pass, and where the mob stood.
    layers: (Vec<crate::fx::Layer>, [f64; 3]),
    light: u32,
    tint: u32,
    fire: bool,
    total: u32,
}

struct MobView {
    tape: Option<Taped>,
    kind: String,
    runner: Runner,
    last: Instant,
    seen: f64,
    /// Its geometries' bone pivots (built once; lent to each frame's `MobHost`).
    pivots: HashMap<String, [f64; 3]>,
    /// The last animated frame (pose, draws, scale), reused between updates of a far mob.
    cache: Option<(crate::pose::Pose, Vec<runner::Draw>, [f32; 3])>,
    /// The riders last logged: as drawn, and as the server read them.
    riders: (Vec<String>, Vec<String>),
    /// Draws since the last animation update, and the time they spanned.
    skipped: u32,
    skipped_dt: f64,
    /// A creeper's swell: the game's own, else run on smoothly between the server's reads (every
    /// half second).
    swell: f64,
    /// Whether it grows (1) or shrinks (-1).
    swell_dir: f64,
    /// The block it was last seen in and that block's biome.
    biome: Option<([i32; 3], Option<std::sync::Arc<crate::Biome>>)>,
    /// Its body yaw at the last animation update, and its smoothed turn (degrees a second).
    yaw: (f64, f64),
    /// Where it was at the last tick `ground` was looked up for.
    p_cur: [f64; 3],
    /// Its worn armour's A&S attachables (head .. feet), with the id each runs.
    armor: [Option<Worn>; 4],
    /// What each hand holds (main, off).
    held: [Option<HeldItem>; 2],
    /// The top of the ground under `p_cur` (within 3 blocks), looked up when the mob moves.
    ground: Option<f64>,
    body_x: f64,
    /// Java's hurt timer when last drawn, and which way the last hit rocked it (-1 or 1).
    hurt: (f64, f64),
    /// It was swinging when last drawn, and stood on the ground.
    swung: bool,
    /// How far a horse is reared up or a cat lies down (0 to 1).
    rise: f64,
    swim: Swim,
    flight: Flight,
}

/// How a squid rolls about its length as it swims, as both games' code does it (`Squid.aiStep`).
#[derive(Default)]
struct Swim {
    phase: f64,
    turn: f64,
    spin: f64,
}

impl Swim {
    fn step(&mut self, id: u32, in_water: bool, dt: f64) -> f64 {
        use std::f64::consts::PI;
        let ticks = (dt * 20.0).clamp(0.0, 20.0);
        // Each beats its arms at its own pace.
        let pace = 0.2 / (1.0 + (id.wrapping_mul(2_654_435_769) >> 16) as f64 / 65536.0);
        self.phase = (self.phase + pace * ticks) % (2.0 * PI);
        if in_water {
            self.turn = match self.phase / PI {
                f if f > 1.0 => self.turn * 0.99f64.powf(ticks),
                f if f > 0.75 => 1.0,
                _ => self.turn * 0.8f64.powf(ticks),
            };
            self.spin += PI * self.turn * 1.5 * ticks;
        }
        self.spin
    }
}

/// A dragon's height and heading over the last half second: its neck and tail follow them.
#[derive(Default)]
struct Flight(std::collections::VecDeque<[f64; 3]>);

impl Flight {
    fn note(&mut self, t: f64, y: f64, yaw: f64) {
        if self.0.back().is_some_and(|l| t < l[0] || t - l[0] > 1.0) {
            self.0.clear();
        }
        let near = self.0.len() > 1 && t - self.0[self.0.len() - 2][0] < 0.02;
        // The heading goes on past 360, so that the way between two is the short one.
        let yaw = self.0.back().map_or(yaw, |l| l[2] + (yaw - l[2] + 180.0).rem_euclid(360.0) - 180.0);
        if near {
            self.0.pop_back();
        }
        self.0.push_back([t, y, yaw]);
        while self.0.len() > 2 && t - self.0[1][0] > 0.6 {
            self.0.pop_front();
        }
    }

    /// Height and heading `ticks` ago.
    fn ago(&self, ticks: usize) -> [f64; 2] {
        let Some(last) = self.0.back() else { return [0.0; 2] };
        let t = last[0] - ticks as f64 * 0.05;
        let after = self.0.iter().position(|p| p[0] >= t).unwrap_or(self.0.len() - 1);
        let (a, b) = (self.0[after.saturating_sub(1)], self.0[after]);
        let f = if b[0] > a[0] { ((t - a[0]) / (b[0] - a[0])).clamp(0.0, 1.0) } else { 1.0 };
        [a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f]
    }
}

/// The side a shulker clings with, where no server says: the first with a block to hold, as Java
/// picks it (`Shulker.findAttachableSurface`).
fn clings(mh: &MobHost) -> f64 {
    let at = mh.pos.map(|c| c.floor() as i32);
    let sides = [[0, -1, 0], [0, 1, 0], [0, 0, -1], [0, 0, 1], [-1, 0, 0], [1, 0, 0]];
    sides.iter().position(|d| !mh.host.block_collision([at[0] + d[0], at[1] + d[1], at[2] + d[2]]).is_empty()).unwrap_or(0) as f64
}

/// The variables that Bedrock's own code sets on its mobs; no pack file does.
fn engine_vars(r: &mut Runner, kind: &str, id: u32, mh: &MobHost, rise: &mut f64, dt: f64) {
    let h = |e: &[&str]| crate::voices::heard(id, e);
    let within = |e: &[&str], s: f64| h(e).is_some_and(|t| t < s);
    let known = |k: &str| mh.synced(k).is_some_and(|v| v.num() != 0.0);
    let flag = |b: bool| Value::Num(if b { 1.0 } else { 0.0 });
    r.set_var("has_target", flag(known("has_target")));
    match kind.trim_start_matches("minecraft:") {
        // Java counts 10 ticks down from the hit.
        "iron_golem" => {
            r.set_var("attack_animation_tick", Value::Num(h(&["attack"]).map_or(0.0, |t| (10.0 - t * 20.0).max(0.0))));
            r.set_var("offer_flower_tick", flag(known("sv_flower")));
        }
        // A horse rears for a second, with its angry sound.
        "horse" | "donkey" | "mule" | "skeleton_horse" | "zombie_horse" => {
            let to = if within(&["angry"], 1.0) { 1.0 } else { 0.0 };
            *rise += (to - *rise).clamp(-dt * 3.0, dt * 5.0);
            r.set_var("stand_anim", Value::Num(*rise));
            // One tick in 200.
            r.set_var("shake_tail", flag((mh.t * 20.0) as u64 % 200 == id as u64 % 200));
        }
        "cat" => {
            let to = if known("sv_lying") { 1.0 } else { 0.0 };
            *rise += (to - *rise).clamp(-dt * 4.0, dt * 3.0);
            r.set_var("liedownamount", Value::Num(*rise));
            r.set_var("lieonplayer", flag(known("sv_lying_on_player")));
        }
        "goat" => {
            // On other servers nothing tells: most have both.
            r.set_var("goat_has_left_horn", flag(mh.synced("sv_no_left_horn").is_none()));
            r.set_var("goat_has_right_horn", flag(mh.synced("sv_no_right_horn").is_none()));
            r.set_var("should_bow_head", flag(within(&["prepare_ram"], 1.5)));
        }
        // They lift what they hold: a trade, or a trader's drink.
        "villager" | "wandering_trader" => r.set_var("raise_arms", flag(!mh.held(None).is_empty())),
        "tropical_fish" => {
            let n = |k: &str| mh.synced(k).map_or(0.0, |v| v.num());
            let base = n("variant").clamp(0.0, 1.0);
            r.set_var("tropicalfish.base", Value::Num(base));
            r.set_var("tropicalfish.pattern", Value::Num(base * 6.0 + n("mark_variant").clamp(0.0, 5.0)));
        }
        "shulker" => {
            // What it clings to (down, up, north, south, west, east: both games count alike) and
            // how far its lid is up, which takes a second to rise (`Shulker.updatePeekAmount`).
            let side = mh.synced("sv_clings").map(|v| v.num()).unwrap_or_else(|| clings(mh));
            let to = mh.synced("sv_peek").map_or_else(
                // On other servers only the lid's sounds tell.
                || h(&["open"]).is_some_and(|o| h(&["close"]).is_none_or(|c| o < c)) as u8 as f64,
                |v| v.num(),
            );
            *rise += (to - *rise).clamp(-dt, dt);
            r.set_var("shulker.facingdirection", Value::Num(side));
            r.set_var("shulker.peekamount", Value::Num(*rise));
        }
        "ghast" => r.set_var("ischarging", flag(within(&["warn"], 0.5))),
        "glow_squid" => r.set_var("glow_alpha", Value::Num(mh.synced("sv_dark").map_or(0.0, |v| (v.num() / 100.0).clamp(0.0, 1.0)))),
        _ => {}
    }
}

/// What a mob's own sounds tell of it: states Java sends no client in any other way.
fn heard_states(id: u32, kind: &str) -> Vec<(&'static str, Value)> {
    let h = |e: &[&str]| crate::voices::heard(id, e);
    let within = |e: &[&str], s: f64| h(e).is_some_and(|t| t < s);
    let mut out: Vec<(&'static str, Value)> = Vec::new();
    match kind.trim_start_matches("minecraft:") {
        "sniffer" => {
            // Digging lasts 6 to 9 s, until `digging_stop`.
            let stop = h(&["digging_stop"]).unwrap_or(f64::MAX);
            let digging = h(&["digging"]).is_some_and(|t| t < 9.0 && t < stop);
            out.push(("is_digging", Value::bool(digging)));
            out.push(("is_searching", Value::bool(!digging && within(&["searching"], 1.5))));
            out.push(("timer_flag_1", Value::bool(within(&["happy"], 2.0))));
            out.push(("timer_flag_2", Value::bool(stop < 1.0)));
            out.push(("timer_flag_3", Value::bool(within(&["scenting"], 1.0))));
        }
        "warden" => {
            // `heartAnimation` and `tendrilAnimation` run 10 ticks from the sound.
            out.push(("heartbeat_phase", Value::Num(h(&["heartbeat"]).map_or(1.0, |t| (t / 0.5).min(1.0)))));
            if let Some(t) = h(&["tendril_clicks"]) {
                out.push(("time_since_last_vibration_detection", Value::Num(t)));
            }
            // `SonicBoom` runs 60 ticks from the charge's sound; no pose tells of it.
            out.push(("is_sonic_boom", Value::bool(within(&["sonic_charge"], 3.0))));
        }
        k @ ("camel" | "camel_husk" | "nautilus" | "zombie_nautilus") => {
            let wait = if k.starts_with("camel") { 2.75 } else { 2.0 };
            out.push(("has_dash_cooldown", Value::bool(within(&["dash", "dash_land"], wait))));
        }
        "panda" => {
            if let Some(t) = h(&["pre_sneeze"]).filter(|t| *t < 1.0) {
                out.push(("sneeze_counter", Value::Num(1.0 + t * 20.0)));
            }
        }
        "copper_golem" => {
            let kinds = [("item_drop", "put"), ("item_no_drop", "put_fail"), ("no_item_get", "take"), ("no_item_no_get", "take_fail")];
            if let Some((t, v)) = kinds.iter().filter_map(|(e, v)| Some((h(&[e])?, *v))).min_by(|a, b| a.0.total_cmp(&b.0)) {
                if t < 2.6 {
                    out.push(("prop:chest_interaction", Value::str(v)));
                }
            }
        }
        "creaking" => {
            if let Some(t) = h(&["sway"]).filter(|t| *t < 0.4) {
                out.push(("prop:creaking_swaying_ticks", Value::Num(8.0 - t * 20.0)));
            }
        }
        _ => {}
    }
    out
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

/// Mobs with one look and no gear or saddle the client can't see: these can be the pack's on a
/// server that tells the client nothing more, too. (Of a creeper it can't see the charge.)
const PLAIN: [&str; 21] = [
    "minecraft:creeper",
    "minecraft:spider", "minecraft:cave_spider", "minecraft:silverfish", "minecraft:endermite", "minecraft:blaze",
    "minecraft:witch", "minecraft:evoker", "minecraft:ravager", "minecraft:iron_golem", "minecraft:polar_bear",
    "minecraft:hoglin", "minecraft:zoglin", "minecraft:squid", "minecraft:glow_squid", "minecraft:dolphin",
    "minecraft:cod", "minecraft:tadpole", "minecraft:sniffer", "minecraft:warden", "minecraft:breeze",
];

/// Mobs with one look but for the gear any server tells its clients of (`told`). What such a
/// server keeps to itself they do without: a skeleton doesn't aim before it shoots.
const GEARED: [&str; 14] = [
    "minecraft:zombie", "minecraft:husk", "minecraft:drowned", "minecraft:skeleton", "minecraft:stray",
    "minecraft:bogged", "minecraft:parched", "minecraft:wither_skeleton", "minecraft:pillager", "minecraft:vindicator",
    "minecraft:illusioner", "minecraft:piglin", "minecraft:piglin_brute", "minecraft:zombified_piglin",
];

/// The gear of a mob on a server elsewhere, as `from_nbt` would name it.
fn told_gear(host: &dyn ClientHost, e: mod_api::EntityRef) -> Option<std::sync::Arc<Synced>> {
    let gear = told(host, e)?;
    let mut s: Synced = HashMap::new();
    for (key, st) in ["head", "chest", "legs", "feet", "mainhand", "offhand"].into_iter().zip(&gear) {
        if let Some(st) = st {
            s.insert(key, Value::str(crate::item_id(st).as_str()));
        }
    }
    if gear[4].as_ref().is_some_and(crate::is_loaded) {
        s.insert("item_is_charged", Value::Num(1.0));
    }
    Some(std::sync::Arc::new(s))
}

/// Whether an entity is invisible. `is_invisible` answers only on the server; a client has the
/// flag any server sends it.
pub(crate) fn hidden(host: &dyn ClientHost, e: mod_api::EntityRef) -> Option<bool> {
    e.is_invisible(host).or_else(|| host.client_entity_flags(e).map(|f| f.invisible))
}

/// Whether A&S draws this mob: any while the integrated server ticks (singleplayer, or hosting a
/// LAN world), whose data gives the variants, professions, saddles and collars. On a remote
/// server most mobs would wear their default look, so only the `PLAIN` and `GEARED` ones are drawn there. A
/// paused game stops the integrated server, so the last answer holds while paused. `ANS_MOBS=0`:
/// never.
fn mobs_on(host: &dyn ClientHost, e: &mod_api::MobRender<'_>) -> bool {
    // An invisible mob must stay so, also when the client can't tell.
    let plain = || (PLAIN.contains(&e.kind) || GEARED.contains(&e.kind)) && host.entity(e.id).and_then(|x| hidden(host, x)) == Some(false);
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static AUTO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if *OFF.get_or_init(|| std::env::var("ANS_MOBS").is_ok_and(|v| v == "0")) {
        return false;
    }
    if host.is_paused() {
        return AUTO.load(std::sync::atomic::Ordering::Relaxed) || plain();
    }
    let on = LAST_SERVER_TICK.lock().unwrap().is_some_and(|t| t.elapsed().as_secs_f64() < 5.0);
    if AUTO.swap(on, std::sync::atomic::Ordering::Relaxed) != on {
        debug(if on { "mobs: integrated server ticking, A&S mobs on" } else { "mobs: no integrated server, only the plain mobs on" });
    }
    on || plain()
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
pub(crate) struct MobHost<'a> {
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
    pub(crate) on_fire: bool,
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
    /// The camera's pitch and yaw.
    camera_rot: [f64; 2],
    /// Its body's pitch (`q.body_x_rotation`: what swims leans with its motion).
    body_x: f64,
    hurt_dir: f64,
    ride_yaw: Option<f64>,
    /// Java's `minecraft:scale` attribute, and Bedrock's own size for a baby.
    size: f64,
    /// States worked out on this frame, over what the server's last read said.
    signals: Vec<(&'static str, Value)>,
    /// While an item or armour piece runs on it: the slot (`c.item_slot`) and the mob's own
    /// variables (`c.owning_entity -> v.x`).
    slot: Option<&'static str>,
    owner: crate::molang::Vars,
}

impl<'a> MobHost<'a> {
    /// For an entity that is no mob (`things.rs`): `facts` answer first.
    pub(crate) fn of_thing(host: &'a dyn ClientHost, r: &'a mod_api::MobRender<'a>, e: mod_api::EntityRef, pos: [f64; 3], vel: [f64; 3], facts: Vec<(&'static str, Value)>, pivots: HashMap<String, [f64; 3]>) -> Self {
        let cam = host.camera();
        let time = host.clock();
        let is = |v: Option<bool>| v.unwrap_or(false);
        MobHost {
            host,
            level: host.level(host.dimension()),
            kind: r.kind,
            r,
            t: clock(),
            pos,
            vel,
            in_water: is(e.is_in_water(host)),
            in_lava: is(e.is_in_lava(host)),
            under_water: is(e.is_under_water(host)),
            on_fire: is(e.is_on_fire(host)),
            invisible: false,
            crouching: false,
            sprinting: false,
            pose: "standing",
            vehicle: String::new(),
            riders: e.passengers(host).into_iter().flatten().filter_map(|p| Some(p.kind(host)?.id(host).to_string())).collect(),
            leashed: false,
            camera: cam.as_ref().map(|c| [c.position[0], c.position[1], c.position[2]]),
            time_of_day: time.map_or(0.5, |c| (c.day_time + 6000).rem_euclid(24000) as f64 / 24000.0),
            moon_phase: time.map_or(0.0, |c| ((c.day_time / 24000) % 8) as f64),
            biome: None,
            in_rain: false,
            yaw_speed: 0.0,
            synced: None,
            pivots,
            swell: None,
            armor_color: [None; 4],
            camera_rot: cam.as_ref().map_or([0.0; 2], |c| [c.pitch as f64, c.yaw as f64]),
            body_x: 0.0,
            hurt_dir: 0.0,
            ride_yaw: None,
            size: 1.0,
            signals: facts,
            slot: None,
            owner: Default::default(),
        }
    }

    pub(crate) fn take_pivots(&mut self) -> HashMap<String, [f64; 3]> {
        std::mem::take(&mut self.pivots)
    }
}

impl MobHost<'_> {
    /// Seconds its held item has been in use, by the server's last read.
    fn use_secs(&self) -> Option<f64> {
        let left = self.synced("sv_use_left")?.num();
        let max = self.synced("sv_use_max").map_or(72000.0, |v| v.num());
        Some((max - left) / 20.0 + self.since_read())
    }
    /// The held item's longest use, in ticks: a crossbow's is its loading time.
    fn use_longest(&self) -> f64 {
        if self.held(None) == "minecraft:crossbow" {
            return crate::use_max("minecraft:crossbow", 0.0);
        }
        self.synced("sv_use_max").map_or(72000.0, |v| v.num())
    }
    fn since_read(&self) -> f64 {
        self.synced("sv_at").map_or(0.0, |v| (clock() - v.num()).clamp(0.0, 1.0))
    }
    fn living(&self) -> Option<mod_api::LivingRef> {
        self.host.entity(self.r.id).map(mod_api::LivingRef::new)
    }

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
            Some(Value::Str(s)) if s.starts_with("slot.armor.") => match &s["slot.armor.".len()..] {
                "head" => "head",
                "chest" => "chest",
                "legs" => "legs",
                "feet" => "feet",
                _ => "body",
            },
            _ => "mainhand",
        };
        match (self.synced(key).and_then(|v| v.as_str()), key) {
            (Some(id), _) => id.to_string(),
            // A server elsewhere tells of no mob's NBT: what the game's arm poses said.
            (None, "mainhand" | "offhand") if self.synced.is_none() => held(self.r.id)[(key == "offhand") as usize].as_ref().map(crate::item_id).unwrap_or_default(),
            _ => String::new(),
        }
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
        if let Some((_, v)) = self.signals.iter().find(|(k, _)| *k == name) {
            return Some(v.clone());
        }
        Some(match name {
            // A bone's default pivot (model px); A&S reads it for offsets within one frame.
            "bone_origin" | "get_default_bone_pivot" => {
                let bone = args.first().and_then(|a| a.as_str()).unwrap_or("").to_ascii_lowercase();
                let p = self.pivots.get(&bone);
                if name == "bone_origin" {
                    Value::Vec3(p.map_or([0.0; 3], crate::origin))
                } else {
                    Value::Num(p.map_or(0.0, |p| p[arg(1).clamp(0.0, 2.0) as usize]))
                }
            }
            "swell_amount" if self.swell.is_some() => Value::Num(self.swell.unwrap_or(0.0)),
            "is_alive" => Value::bool(r.death_time == 0),
            // The block it stands on, for the bits its feet throw up.
            "surface_particle_texture_coordinate" | "surface_particle_texture_size" | "surface_particle_color" => {
                let bits = self.level.and_then(|l| crate::fx::ground(self.host, l, self.pos));
                Value::Rgba(match (bits, name) {
                    (None, _) => [0.0; 4],
                    (Some(b), "surface_particle_texture_coordinate") => [b.at, 0.0, 0.0, 0.0],
                    (Some(_), "surface_particle_texture_size") => [1.0, 1.0, 0.0, 0.0],
                    (Some(b), _) => b.color,
                })
            }
            // Whole ticks: A&S adds `q.frame_alpha` itself.
            "death_ticks" => Value::Num(r.death_time as f64),
            "health" => self.synced("health").cloned().unwrap_or_else(|| Value::Num(if r.death_time > 0 { 0.0 } else { self.living().and_then(|l| l.health(self.host)).map_or(20.0, |h| h as f64) })),
            "max_health" => self.synced("max_health").cloned().unwrap_or_else(|| Value::Num(self.living().and_then(|l| l.max_health(self.host)).map_or(20.0, |h| h as f64))),
            "is_on_ground" => Value::bool(r.on_ground),
            "is_in_water" => Value::bool(self.in_water),
            "is_in_water_or_rain" => Value::bool(self.in_water || self.in_rain),
            "is_in_contact_with_water" => Value::bool(self.in_water),
            "is_in_lava" => Value::bool(self.in_lava),
            "head_is_in_water" | "is_underwater" => Value::bool(self.under_water),
            "is_on_fire" => Value::bool(self.on_fire),
            "is_invisible" => Value::bool(self.invisible),
            // Bedrock's small sulfur cube is a baby; Java's may be one by its size alone.
            "is_baby" => Value::bool(r.baby || (self.kind.trim_start_matches("minecraft:") == "sulfur_cube" && self.query("max_health", &[]).is_some_and(|h| h.num() == 4.0))),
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
            // Bedrock's counts the way up and down too: A&S takes `asin(vertical_speed / ground_speed)`
            // for a slope and `ground_speed - abs(vertical_speed)` for the way along.
            "ground_speed" => Value::Num((ground * ground + self.vel[1] * self.vel[1] * 400.0).sqrt()),
            "vertical_speed" => Value::Num(self.vel[1] * 20.0),
            "yaw_speed" => Value::Num(self.yaw_speed),
            "head_x_rotation" | "target_x_rotation" => Value::Num(r.pitch as f64),
            "target_y_rotation" => Value::Num(r.head_yaw as f64),
            // Bedrock's `head_y_rotation(n)` is the head's yaw in the world, as the player's.
            "head_y_rotation" => Value::Num(r.body_yaw as f64 + r.head_yaw as f64),
            "ride_body_y_rotation" => Value::Num(self.ride_yaw.unwrap_or(0.0)),
            "body_y_rotation" => Value::Num(r.body_yaw as f64),
            "body_x_rotation" => Value::Num(self.body_x),
            "hurt_time" => Value::Num(r.hurt_time as f64),
            "hurt_direction" => Value::Num(self.hurt_dir),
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
            "camera_rotation" => Value::Num(self.camera_rot[if arg(0) >= 1.0 { 1 } else { 0 }]),
            "get_root_locator_offset" => Value::Num(0.0),
            "is_attached" => Value::bool(self.slot.is_some()),
            "is_first_person" | "is_local_player" | "is_in_ui" | "is_emoting" | "is_persona_or_premium_skin" => Value::Num(0.0),
            "is_owner_identifier_any" => Value::bool(args.iter().any(|a| matches!(a, Value::Str(s) if **s == *crate::mobs::bedrock_id(self.kind) || s.trim_start_matches("minecraft:") == self.kind.trim_start_matches("minecraft:")))),
            "graphics_mode_is_any" => Value::bool(args.iter().any(|a| matches!(a, Value::Str(s) if &**s == "fancy"))),
            "is_pack_setting_selected" => {
                let name = args.first().and_then(|a| a.as_str()).unwrap_or("");
                Value::bool(crate::settings::selected(name, Some(args.get(1).and_then(|a| a.as_str()).unwrap_or(""))))
            }
            "is_pack_setting_enabled" => Value::bool(crate::settings::selected(args.first().and_then(|a| a.as_str()).unwrap_or(""), None)),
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
            "has_any_leashed_entity_of_type" => {
                let led = self.synced("sv_leads").and_then(|v| v.as_str()).unwrap_or("");
                Value::bool(led.split(',').any(|k| !k.is_empty() && args.iter().any(|a| matches!(a, Value::Str(s) if **s == *k))))
            }
            // The held crossbow's texture frame, as the player's: pulling 1-3, loaded 4.
            "get_animation_frame" => Value::Num(if self.held(None) != "minecraft:crossbow" {
                0.0
            } else if self.flag("item_is_charged").truthy() {
                4.0
            } else {
                self.use_secs().map_or(0.0, |s| 1.0 + (s * 20.0 / (25.0 / 3.0)).floor().min(2.0))
            }),
            // Bedrock counts the use time down from the item's longest.
            "main_hand_item_use_duration" => Value::Num(self.use_secs().map_or(0.0, |s| (self.use_longest() - s * 20.0).max(1.0))),
            "main_hand_item_max_duration" => Value::Num(if self.synced("sv_use_left").is_some() { self.use_longest() } else { 0.0 }),
            "is_using_item" => Value::bool(self.synced("sv_use_left").is_some()),
            // Its charged spear's hits reach a client only as their sound.
            "ticks_since_last_kinetic_weapon_hit" => Value::Num(crate::voices::heard(r.id, &["spear_hit"]).map_or(1000.0, |t| (t * 20.0).floor())),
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
            // A full-size mob reads 1/16 (A&S: `1+(0.0625-q.model_scale)*16` is 1 for an adult).
            "model_scale" => Value::Num(self.size / 16.0),
            // Held items and armour, from the server's NBT.
            "is_item_name_any" => {
                let held = self.held(args.first());
                // An empty slot's name is '' (the armour stand asks for it).
                let held = crate::pack::bedrock_item(&held);
                Value::bool(args.iter().skip(1).any(|a| matches!(a, Value::Str(s) if **s == *held)))
            }
            "get_equipped_item_name" => Value::Str(crate::pack::bedrock_item(&self.held(args.first())).rsplit(':').next().unwrap_or("").into()),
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
                            "is_spear" => id.ends_with("_spear"),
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
                if let Some((_, v)) = self.signals.iter().find(|(k, _)| k.strip_prefix("prop:") == Some(short)) {
                    return Some(v.clone());
                }
                match short {
                    "armadillo_state" => return Some(Value::str("unrolled")),
                    "chest_interaction" | "sulfur_cube_archetype" => return Some(Value::str("none")),
                    "sound_variant" => return Some(Value::str("default")),
                    "can_move" => return Some(Value::Num(1.0)),
                    _ => {}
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
            "has_property" => Value::bool(args.first().and_then(|a| a.as_str()).is_some_and(|p| {
                p.ends_with("climate_variant") || self.synced(&format!("prop:{}", p.rsplit(':').next().unwrap_or(p))).is_some()
            })),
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
                        "time_since_last_vibration_detection" => Value::Num(-1.0),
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
            "item_slot_to_bone_name" => Value::Str(if matches!(args.first(), Some(Value::Str(s)) if s.contains("off")) { "leftitem" } else { "rightitem" }.into()),
            _ => return None,
        })
    }
    fn context(&mut self, name: &str) -> Option<Value> {
        let slot = self.slot?;
        match name {
            "is_first_person" => Some(Value::Num(0.0)),
            "item_slot" => Some(Value::Str(slot.into())),
            "owning_entity" => Some(Value::Entity(1)),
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
        let slot = self.slot.take();
        let r = self.query(name, args);
        self.slot = slot;
        r
    }
    fn random(&mut self) -> f64 {
        crate::random()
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
    coats: Option<[u32; 2]>,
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
    let look = crate::looks(loaded, geo, &draw.materials);
    let geo_size = [geo.texture_width, geo.texture_height];
    let anim_uv = crate::uv_anim(draw, geo_size);
    let (mut n, mut refused) = (0, 0);
    let mut flags: Vec<crate::glow::Flags> = Vec::new();
    // Per bone, once per draw (not per face): skipped, opaque, dyed and see-through.
    let info: Vec<(bool, bool, bool, bool)> = geo.bones.iter().zip(look.iter()).map(|(b, l)| {
        // Bedrock's stencil: a NotEqual part (an outline shell) shows only round what an
        // earlier stencil-writing part drew; drawn whole it would cover the mob.
        flags.push(crate::glow::Flags { outline: l.flags.outline || stencil_written && l.round, ..l.flags });
        let skip = b.cubes.is_empty() || (l.kind == Kind::Hidden && !l.flags.outline) || draw.hidden.iter().any(|h| *h == b.key);
        (skip, matches!(l.kind, Kind::Opaque | Kind::OpaqueEmissive), l.dyed, l.kind == Kind::Blend)
    }).collect();
    // Glow: `emissive_alpha` bones (an enderman's eyes) are lit fully; `entity_emissive` ones
    // (a cat's eyes) get their low-alpha texels again, fully lit, from the `__g` texture.
    // Bedrock's own materials (`spider`, `husk`, unknown to the pack) glow where alpha is low.
    let glow: Vec<u8> = look.iter().map(|l| match l.kind {
        Kind::EmissiveAlpha => 1,
        Kind::OpaqueEmissive | Kind::CutoutGlow => 2,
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
    crate::begin_batch();
    for (layer, texture) in draw.textures.iter().enumerate() {
        // A tropical fish's body and its pattern each have their own dye.
        let tint = coats.map_or(tint, |c| mul_rgb(tint, c[layer.min(1)]));
        // A&S's blank placeholder layers.
        if layer > 0 && texture.ends_with("/bge") {
            continue;
        }
        let pics = crate::sprites(loaded, texture);
        // `entity_alphatest_change_color`: undyed and dyed texels apart (a sheep's face and wool).
        let (low, split) = (&pics.low, pics.split.as_ref());
        let has_g = pics.glows.is_some();
        // Translucent parts (a slime's outer cube) as a checker of their see-through texels,
        // since the draw has no translucent pass: what is inside still shows.
        let dither = pics.checker.as_ref();
        geo.mesh_placed(&mats, |b| info[b].0, place, |b, placed, uv| {
            let (_, opaque, dyed, blend) = info[b];
            let f = flags[b];
            let inside = geo.bones[b].inside_out;
            let mut turned = (placed, uv);
            if inside {
                let Some(t) = crate::glow::inner(&f, placed, uv) else { return };
                turned = t;
            }
            let (placed, uv) = turned;
            let uv = if f.moves { anim_uv(uv) } else { uv };
            if f.outline || f.add || f.blend {
                // An outline is a shell round the mob: only its far side shows round the edge.
                if f.outline && !inside && !crate::glow::seen_from_behind(placed) {
                    return;
                }
                if f.add || f.blend {
                    let part = [uv[0] / geo_size[0], uv[1] / geo_size[1], uv[2] / geo_size[0], uv[3] / geo_size[1]];
                    let c = |s: u32| (tint >> s & 0xFF) as f32 / 255.0;
                    let color = [c(16), c(8), c(0), draw.color.map_or(1.0, |c| c[3])];
                    let lit = (!f.add).then_some(light);
                    if crate::glow::face(placed, part, low, color, lit, f, inside) {
                        n += 1;
                        return;
                    }
                }
                if f.add && !f.outline {
                    return;
                }
            }
            // A sub-texel face on a translucent part is a flat tint from inside (the slime's
            // inside-out jelly cube): dithered it would be solid and hide what is inside.
            if blend && dither.is_some() && (uv[2] - uv[0]).abs() < 1.0 && (uv[3] - uv[1]).abs() < 1.0 {
                return;
            }
            use crate::glow::Shade;
            crate::glow::shade(if over_light || glow[b] == 1 && !has_g { Shade::Full } else if f.flat { Shade::Flat } else { Shade::Turned });
            if look[b].marks {
                let part = [uv[0] / geo_size[0], uv[1] / geo_size[1], uv[2] / geo_size[0], uv[3] / geo_size[1]];
                let c = |s: u32| (tint >> s & 0xFF) as f32 / 255.0;
                crate::glow::relay(placed, part, low, [c(16), c(8), c(0), 1.0], light);
            }
            let tex = match dither {
                Some(dt) if blend => dt,
                _ if layer == 0 && opaque => &pics.opaque,
                _ => &pics.cutout,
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
            if let (true, Some((undyed, wool))) = (dyed, split) {
                let (a, ma, _) = draw_face(&mut *d, undyed, placed, uv, geo_size, tint);
                let (w, mw, _) = draw_face(&mut *d, wool, placed, uv, geo_size, dyed_tint);
                n += a + w;
                refused += ma + mw;
                return;
            }
            let (drawn, miss, _) = draw_face(&mut *d, tex, placed, uv, geo_size, dyed_tint);
            n += drawn;
            refused += miss;
        });
        if let Some(gtex) = pics.glows.as_ref().filter(|_| any_glow) {
            {
                d.set_light(FULL);
                crate::glow::shade(crate::glow::Shade::Full);
                geo.mesh_placed(&mats, |b| info[b].0 || glow[b] == 0, place, |b, placed, uv| {
                    let mut turned = (placed, uv);
                    if geo.bones[b].inside_out {
                        let Some(t) = crate::glow::inner(&flags[b], placed, uv) else { return };
                        turned = t;
                    }
                    let (placed, uv) = turned;
                    let uv = if flags[b].moves { anim_uv(uv) } else { uv };
                    let (drawn, _, _) = draw_face(&mut *d, gtex, placed, uv, geo_size, tint);
                    n += drawn;
                });
            }
        }
        if any_glow {
            d.set_light(light);
        }
    }
    crate::flush_batch(&mut *d);
    if over_light {
        d.set_light(entry_light);
    }
    (n, refused)
}

/// Draws item `id` in a mob's hand. Java (`ItemInHandLayer`) takes the posed arm, turns -90
/// about x and 180 about y and moves (±1, 2, -10) px to the hand; Java's model space is
/// this geometry's with x and y flipped (`D`) about the 24 px line. Bedrock starts from the
/// `rightItem` bone instead, which a standard arm has 7 px down, 1 px out and 1 px back: the same
/// place, but the right one for short arms (allay, vex) and noses (witch). `block`: a sulfur
/// cube's swallowed block, which fills the cube. None when the geometry has no such bone.
/// The last held item's matrix was mirrored (for the log).
static HELD_MIRROR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static HELD_DET: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// From a fox's `held_item` bone, its own quarter turn taken out, to its item, measured in Bedrock: a sprite lies level under the
/// nose, 3/8 of a block wide and turned 27 degrees, its tip out to the fox's left; a block hangs
/// upright from the snout. Takes out Java's own lift of an item on the ground (2 px, a block 3).
fn in_mouth(cube: bool) -> geo::Mat4 {
    let (at, turn, size, lift) = if cube { ([-1.4, 0.0, -2.2], geo::Mat4::euler_zyx([0.0, 180.0, 0.0]), 14.0, 3.0) } else { ([-2.9, 1.15, -2.2], mouth_turn(), 12.0, 2.0) };
    geo::Mat4::translate(at).mul(&turn).mul(&geo::Mat4::scale([size; 3])).mul(&geo::Mat4::translate([0.0, -lift / 16.0, 0.0]))
}

/// A sprite's right, up and front as the mouth holds it: left, ahead and down, turned 27 degrees.
fn mouth_turn() -> geo::Mat4 {
    let (s, c) = 27.0f32.to_radians().sin_cos();
    geo::Mat4([[-c, 0.0, s, 0.0], [-s, 0.0, -c, 0.0], [0.0, -1.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]])
}

/// Whether item `id` is drawn as a block, not as a flat sprite like a plant's or a door's.
fn is_cube(host: &dyn ClientHost, id: &str) -> bool {
    static KNOWN: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
    let mut g = KNOWN.lock().unwrap_or_else(|p| p.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    if let Some(&c) = map.get(id) {
        return c;
    }
    let c = {
        const FLAT: [&str; 26] = [
            "sapling", "propagule", "flower", "tulip", "orchid", "allium", "bluet", "daisy", "dandelion", "poppy", "rose", "lily_of_the_valley", "torch", "rail",
            "ladder", "vine", "lever", "door", "sign", "lantern", "chain", "bars", "grass", "fern", "roots", "coral",
        ];
        let path = id.rsplit(':').next().unwrap_or(id);
        let block = !FLAT.iter().any(|f| path.ends_with(f)) || path.ends_with("trapdoor");
        block && host.block_key(id).is_some()
    };
    map.insert(id.to_string(), c);
    c
}

fn draw_held(
    host: &dyn ClientHost,
    d: &mut dyn mod_api::BlockEntityDrawContext,
    g: &geo::Geometry,
    pose: &crate::pose::Pose,
    base: &geo::Mat4,
    id: &str,
    stack: Option<&mod_api::ItemStack>,
    left: bool,
    block: bool,
) -> Option<bool> {
    let names: &[&str] = if left { &["leftitem", "leftarm", "left_arm"] } else { &["rightitem", "rightarm", "right_arm"] };
    // A fox carries its item in its mouth (`held_item`).
    let mouth = if left { None } else { g.by_key.get("held_item").copied().filter(|_| !g.by_key.contains_key("rightitem")) };
    let (b, on_item) = mouth.map(|b| (b, true)).or_else(|| names.iter().enumerate().find_map(|(i, n)| g.by_key.get(*n).map(|b| (*b, i == 0))))?;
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
    let hand = if on_item { [0.0, 3.0, -3.0] } else { [side, 2.0, -10.0] };
    let f = if mouth.is_some() {
        base.mul(&arm).mul(&geo::Mat4::translate(pivot)).mul(&geo::Mat4::euler_zyx(g.bones[b].rotation).inverse_affine()).mul(&in_mouth(is_cube(host, id)))
    } else if block {
        base.mul(&arm).mul(&geo::Mat4::translate(pivot)).mul(&geo::Mat4::translate([0.0, 8.0, 0.0])).mul(&geo::Mat4::scale([16.0, 16.0, 16.0]))
    } else {
        base.mul(&arm)
            .mul(&geo::Mat4::translate(pivot))
            .mul(&d_flip)
            .mul(&geo::Mat4::euler_zyx([turn[0], 0.0, 0.0]))
            .mul(&geo::Mat4::euler_zyx([0.0, turn[1], 0.0]))
            .mul(&geo::Mat4::translate(hand))
            .mul(&geo::Mat4::scale([16.0, 16.0, 16.0]))
    };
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
    let ctx = if block { mod_api::ItemDisplayContext::None } else if mouth.is_some() { mod_api::ItemDisplayContext::Ground } else if left { mod_api::ItemDisplayContext::ThirdPersonLeftHand } else { mod_api::ItemDisplayContext::ThirdPersonRightHand };
    d.push();
    d.translate([m[3][0], m[3][1], m[3][2]]);
    d.rotate_about(axis, angle.to_degrees(), [0.0; 3]);
    // Not mirrored back: a negative scale turns the item's normals inside out (drawn black);
    // an item drawn unmirrored differs only in handedness.
    d.scale([k, k, k]);
    crate::spoil_tape();
    let ok = d.item(&stack, ctx, None, 0);
    d.pop();
    Some(ok)
}

/// The draw context stands at the feet, turned with the body (+z ahead, +x the mob's left,
/// blocks); A&S's models face -z in pixels, so they are turned half round. Java tips a dying
/// mob onto its side over its first 20 death ticks (`LivingEntityRenderer.setupRotations`).
pub(crate) fn body_base(scale: [f32; 3], death_time: f32, partial: f32, flip: f32) -> geo::Mat4 {
    let base = geo::Mat4::scale(scale.map(|s| s / 16.0)).mul(&geo::Mat4::euler_zyx([0.0, 180.0, 0.0]));
    base.mul(&death_tip(death_time, partial, flip))
}

/// The engines' own fall of a dying mob, in the model's space. A&S plays its own death over it:
/// its root turns this back (`v.gfqqvj`, about a point 0.125 px under the feet). `flip`: how far
/// it goes over, in degrees.
pub(crate) fn death_tip(death_time: f32, partial: f32, flip: f32) -> geo::Mat4 {
    if death_time <= 0.0 {
        return geo::Mat4::IDENTITY;
    }
    let f = ((death_time + partial - 1.0) / 20.0 * 1.6).max(0.0).sqrt().min(1.0);
    geo::Mat4::translate([0.0, -0.125, 0.0]).mul(&geo::Mat4::euler_zyx([0.0, 0.0, f * flip])).mul(&geo::Mat4::translate([0.0, 0.125, 0.0]))
}

/// How far a dying mob falls over in Bedrock (A&S's `t.syj`): only the spider ends on its back,
/// and the dragon doesn't fall.
fn flip(kind: &str) -> f32 {
    match kind.trim_start_matches("minecraft:") {
        "spider" => 180.0,
        "ender_dragon" => 0.0,
        _ => 90.0,
    }
}

/// `render_living_pre`: draws an A&S mob in vanilla's place. `Flow::Continue` leaves vanilla's.
pub fn render_living(host: &dyn ClientHost, event: &mut mod_api::RenderLivingPreEvent<'_>) -> Flow {
    let e = event.entity;
    let mut stage = Instant::now();
    // Books the time since the last call under stage `i` (`Timed`'s names).
    let mut booked = |i: usize| {
        crate::add_time(i, stage);
        stage = Instant::now();
    };
    // Any rider drawn, players and mobs A&S doesn't cover too, tells its mount.
    if let Some(v) = host.entity(e.id).and_then(|x| x.vehicle(host)) {
        note_rider(v.id(), e.id, bedrock_id(e.kind));
    }
    if e.kind == "minecraft:player" || !mobs_on(host, e) {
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
    let synced = synced.or_else(|| ent.filter(|_| GEARED.contains(&e.kind)).and_then(|x| told_gear(host, x)));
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
        invisible: get(&|x| hidden(host, x)) || sv("sv_invisible"),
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
        camera_rot: cam.as_ref().map_or([0.0; 2], |c| [c.pitch as f64, c.yaw as f64]),
        body_x: 0.0,
        hurt_dir: 0.0,
        ride_yaw: None,
        size: 1.0,
        signals: Vec::new(),
        slot: None,
        owner: Default::default(),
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
            mobs.views.insert(e.id, MobView { tape: None, kind: e.kind.to_string(), runner, last: Instant::now(), seen: now, pivots, cache: None, riders: Default::default(), skipped: 0, skipped_dt: 0.0, swell: 0.0, swell_dir: 0.0, biome: None, yaw: (f64::NAN, 0.0), p_cur: [f64::NAN; 3], armor: Default::default(), held: Default::default(), ground: None, body_x: 0.0, hurt: (0.0, 0.0), swung: false, rise: 0.0, swim: Default::default(), flight: Default::default() });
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
    // faintly to spectators): vanilla's own draw does that. Its armour is empty (`EQUIPMENT` in
    // tools/bundle_pack.py), so a mob that wears some is drawn here.
    let armoured = mh.invisible && ent.is_some_and(|x| {
        use mod_api::EquipmentSlot as Slot;
        let l = mod_api::LivingRef::new(x);
        let mut mv = crate::Moves::default();
        let server = worn(e.id).or_else(|| told(host, x)).unwrap_or_default();
        for (i, (slot, name)) in [(Slot::Head, "head"), (Slot::Chest, "chest"), (Slot::Legs, "legs"), (Slot::Feet, "feet")].into_iter().enumerate() {
            wear(&mut mv, i, server[i].clone().or_else(|| l.equipment(host, slot)).as_ref(), mh.synced(name).and_then(|v| v.as_str()));
        }
        crate::wears_armor(&mv)
    });
    if mh.invisible {
        view.cache = None;
        if let Some(m) = EXTRAS.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
            m.remove(&e.id);
        }
    }
    if mh.invisible && !armoured {
        return Flow::Continue;
    }
    if mh.pos != view.p_cur {
        view.p_cur = mh.pos;
        // Java's shadow lies on the blocks below, whether or not the mob stands on them.
        let [x, y, z] = mh.pos;
        let r = 0.2;
        view.ground = ent.and_then(|x| x.level(&*host)).and_then(|l| l.collision_boxes(&*host, [x - r, y - 3.0, z - r, x + r, y + 0.05, z + r])).and_then(|b| {
            b.iter().map(|b| b[4]).filter(|t| *t <= y + 0.05).fold(None, |m: Option<f64>, t| Some(m.map_or(t, |m| m.max(t))))
        });
    }
    // Where the game draws the body, a teleport's slide too: the glass shells drawn apart from it
    // must not run ahead.
    let p_lerp = ent.and_then(|x| x.position_at(host, e.partial)).unwrap_or(mh.pos);
    if let Some(now) = ent.filter(|_| e.kind == "minecraft:creeper").and_then(|x| x.creeper_swelling(host, e.partial)) {
        // The game's own fuse, on any server.
        let now = (now as f64).clamp(0.0, 1.0);
        let dir = if now > view.swell { 1.0 } else if now < view.swell { -1.0 } else if now > 0.0 { view.swell_dir } else { 0.0 };
        view.swell = now;
        view.swell_dir = dir;
        mh.swell = Some(now);
    } else if let Some(dir) = mh.synced("swelling_dir").map(|v| v.num()) {
        // One fuse tick a game tick (a 30-tick fuse), held within the half second the
        // server's last read can lag.
        let target = mh.synced("swell_amount").map(|v| v.num()).unwrap_or(0.0);
        view.swell = (view.swell + dir * dt * 20.0 / 30.0).clamp((target - 0.34).max(0.0), (target + 0.34).min(1.0));
        mh.swell = Some(view.swell);
    }
    booked(11);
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
    // And never more often than a screen shows: at 500 FPS nobody sees every step.
    let least = if dist2 < 8.0 * 8.0 { 1.0 / 144.0 } else if dist2 < 16.0 * 16.0 { 1.0 / 100.0 } else if dist2 < 32.0 * 32.0 { 1.0 / 72.0 } else { 1.0 / 48.0 };
    view.skipped += 1;
    view.skipped_dt += dt;
    let due = view.skipped >= every && (LOD_OFF.load(std::sync::atomic::Ordering::Relaxed) || view.skipped_dt + dt * 0.5 >= least);
    // The time this draw's animation update spans, when it has one: what it holds moves with it.
    let mut stepped = None;
    if view.cache.is_none() || due {
        let dt = view.skipped_dt.min(0.25);
        view.skipped = 0;
        view.skipped_dt = 0.0;
        stepped = Some(dt);
        mh.vel = ent.and_then(|x| x.velocity(host)).unwrap_or([0.0; 3]);
        // Java pulls what stands on the ground down all the time; Bedrock says 0.
        if e.on_ground && mh.vel[1].abs() < 0.1 {
            mh.vel[1] = 0.0;
        }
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
        let mount = ent.and_then(|x| x.vehicle(host));
        mh.ride_yaw = mount.and_then(|v| v.body_yaw(host).map(|y| y as f64).or_else(|| v.rotation(host).map(|r| r[0] as f64)));
        mh.vehicle = mount.map(kind_of).unwrap_or_default();
        let attribute = ent.and_then(|x| mod_api::LivingRef::new(x).attribute_value(host, "minecraft:scale")).or_else(|| mh.synced("sv_scale").map(|v| v.num()));
        mh.size = attribute.unwrap_or(1.0) * if e.baby { baby_scale(e.kind) } else { adult_scale(e.kind) } as f64;
        // What swims leans with its motion: a squid's mantle leads (`Squid.aiStep`), a fish and
        // a dolphin point where they go.
        let flat = (mh.vel[0] * mh.vel[0] + mh.vel[2] * mh.vel[2]).sqrt();
        let lean = match e.kind.trim_start_matches("minecraft:") {
            _ if !mh.in_water => 0.0,
            "squid" | "glow_squid" if flat + mh.vel[1].abs() > 1e-3 => -flat.atan2(mh.vel[1]).to_degrees(),
            "squid" | "glow_squid" => view.body_x,
            "cod" | "salmon" | "pufferfish" | "tropical_fish" if flat > 0.01 => -mh.vel[1].atan2(flat).to_degrees(),
            "dolphin" | "axolotl" => e.pitch as f64,
            _ => 0.0,
        };
        view.body_x += (lean - view.body_x) * (1.0 - (-dt * 4.0).exp());
        mh.body_x = view.body_x;
        // Each hit rocks it the other way (A&S watches the sign flip).
        if e.hurt_time as f64 > view.hurt.0 {
            view.hurt.1 = if view.hurt.1 < 0.0 { 1.0 } else { -1.0 };
        }
        view.hurt.0 = e.hurt_time as f64;
        mh.hurt_dir = view.hurt.1;
        mh.signals = heard_states(e.id, e.kind);
        if e.kind == "minecraft:creeper" && mh.swell.is_some() {
            mh.signals.push(("swelling_dir", Value::Num(view.swell_dir)));
        }
        if let Some(t) = mh.synced("invulnerable_ticks").map(|v| v.num()) {
            mh.signals.push(("invulnerable_ticks", Value::Num((t - mh.since_read() * 20.0).max(0.0).ceil())));
        }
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
        // The sounds A&S gives this mob in the place of the game's.
        if let Some(key) = crate::voices::drawn(e.id, e.kind, id, mh.pos, false) {
            let which = r.eval(&mut mh, &key);
            crate::voices::speaks(e.id, which.as_str().unwrap_or(""));
        }
        let swing = swing_progress(e.id);
        // Bedrock plays a weapon's sound as a mob swings it; Java has none.
        if swing > 0.0 && !view.swung {
            if let Some(w) = crate::voices::own(e.id, "attack") {
                crate::queue_swap(w, Some(mh.pos));
            }
        }
        view.swung = swing > 0.0;
        r.set_var("attack_time", swing);
        r.set_var("variable.attack_time", swing);
        engine_vars(r, e.kind, e.id, &mh, &mut view.rise, dt);
        match e.kind.trim_start_matches("minecraft:") {
            "squid" | "glow_squid" => r.set_var("squid.swim_rotation", view.swim.step(e.id, mh.in_water, dt)),
            "ender_dragon" => {
                const PAST: [[&str; 2]; 10] = [
                    ["historical_frame_0.pos_y", "historical_frame_0.rot_y"], ["historical_frame_1.pos_y", "historical_frame_1.rot_y"],
                    ["historical_frame_2.pos_y", "historical_frame_2.rot_y"], ["historical_frame_3.pos_y", "historical_frame_3.rot_y"],
                    ["historical_frame_4.pos_y", "historical_frame_4.rot_y"], ["historical_frame_5.pos_y", "historical_frame_5.rot_y"],
                    ["historical_frame_6.pos_y", "historical_frame_6.rot_y"], ["historical_frame_7.pos_y", "historical_frame_7.rot_y"],
                    ["historical_frame_8.pos_y", "historical_frame_8.rot_y"], ["historical_frame_9.pos_y", "historical_frame_9.rot_y"],
                ];
                view.flight.note(now, p_lerp[1], e.body_yaw as f64);
                for (i, [y, yaw]) in PAST.iter().enumerate() {
                    let at = view.flight.ago(i);
                    r.set_var(y, at[0]);
                    r.set_var(yaw, at[1]);
                }
            }
            _ => {}
        }
        // Bedrock's engine sets the llamas' carpet as `v.DecorTextureIndex` (0 none, then
        // white..black, dye order); Java names it as the body item.
        if matches!(e.kind, "minecraft:llama" | "minecraft:trader_llama" | "llama" | "trader_llama") {
            const COLORS: [&str; 16] = ["white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "black"];
            let body = mh.synced("body").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let c = body.rsplit(':').next().unwrap_or("").strip_suffix("_carpet").and_then(|c| COLORS.iter().position(|x| *x == c));
            r.set_var("decortextureindex", c.map_or(0.0, |i| i as f64 + 1.0));
        }
        let mut pose = r.frame(&mut mh, dt);
        let fired = crate::queue_sounds(r, Some(mh.pos));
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
        let mut draws = r.render(&mut mh);
        for d in &mut draws {
            // Bedrock's dissolve takes no overlay: a dying dragon only brightens.
            if d.materials.iter().any(|(_, m)| m.contains("dissolve_layer1")) {
                d.overlay = None;
                d.hurt = None;
            }
        }
        let mask = draws.iter().find(|d| d.materials.iter().any(|(_, m)| m.contains("dissolve_layer0"))).and_then(|d| d.textures.first());
        let skin = draws.iter().find(|d| d.materials.iter().any(|(_, m)| m.contains("dissolve_layer1"))).and_then(|d| d.textures.first());
        if let (Some(mask), Some(skin)) = (mask, skin) {
            crate::fx::dies(p_lerp);
            let names = |t: &str, ends: &[&str]| -> Vec<String> {
                let low = t.to_ascii_lowercase();
                ends.iter().map(|e| format!("{low}{e}")).filter(|k| loaded.own_textures.contains_key(k)).map(|k| tex_for(&k, &loaded.own_textures, false).sprite).collect()
            };
            let mut skins = names(skin, &["", "__a", "__g", "__d"]);
            skins.push(tex_for(skin, &loaded.own_textures, true).sprite);
            crate::patches::dissolves(names(mask, &["__m"]).pop(), skins);
        }
        let def = r.def().clone();
        let mut size = |p: &Option<std::sync::Arc<crate::molang::Program>>| p.as_ref().map(|p| r.eval(&mut mh, p).num()).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0) as f32;
        let scale = size(&def.scale);
        let axes = [0, 1, 2].map(|i| size(&def.scale_axes[i]));
        // Bedrock shrinks a baby through its behaviour pack (`minecraft:scale`, 0.5 for nearly
        // every mob), which A&S's scale script multiplies on (the chicken's `(q.is_baby+1)*` undoes
        // it for its own small baby model). Java's render state only says it's a baby.
        let scale = if e.baby { scale * baby_scale(e.kind) } else { scale * adult_scale(e.kind) };
        let scale = axes.map(|a| a * scale);
        let drawn: Vec<&str> = draws.iter().map(|d| d.geometry.as_str()).collect();
        let base = body_base(scale, e.death_time as f32, e.partial, flip(e.kind));
        crate::fx::run(host, r, (e.id as u64) << 4, fired, &pose, &drawn, &base, &crate::fx::Space::body(p_lerp, e.body_yaw as f64), None, &mut mh, dt);
        view.pivots = std::mem::take(&mut mh.pivots);
        for (k, n) in std::mem::take(&mut view.runner.unknown_queries) {
            *mobs.unknown.entry(k).or_default() += n;
        }
        view.cache = Some((pose, draws, scale));
    }
    booked(12);
    let Some((pose, draws, scale)) = view.cache.as_ref() else { return Flow::Continue };
    let scale = *scale;
    if draws.is_empty() {
        return Flow::Continue;
    }

    let base = body_base(scale, e.death_time as f32, e.partial, flip(e.kind));
    // A dying dragon dissolves (src/mixins/dragon.rs), not red.
    let dragon = e.kind == "minecraft:ender_dragon";
    let tint = if e.hurt_time > 0 && !(dragon && e.death_time > 0) || e.death_time > 0 && !dragon { 0xFF8080 } else { 0xFFFFFF };
    let dye = mh.synced("color").map(|c| DYES[(c.num() as usize).min(15)]).filter(|c| *c != DYES[0]);
    let coats = (e.kind == "minecraft:tropical_fish").then(|| ["color", "color2"].map(|k| DYES[mh.synced(k).map_or(0, |c| c.num() as usize).min(15)]));
    let mut report = Vec::new();
    let (mut total, mut refused_all) = (armoured as u32, 0);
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
    crate::glow::begin(Some(crate::fx::Space::body(p_lerp, e.body_yaw as f64)), None);
    let light = event.draw.light();
    let replay = view.tape.as_ref().filter(|t| stepped.is_none() && !log_now && !mh.invisible && !flash && e.death_time == 0 && (t.light, t.tint, t.fire) == (light, tint, mh.on_fire));
    if let Some(t) = replay {
        crate::play_tape(&mut *event.draw, &t.parts);
        crate::fx::repeat(&t.layers.0, [0, 1, 2].map(|k| p_lerp[k] - t.layers.1[k]));
        total = t.total;
    }
    let replay = replay.is_some();
    let layers_from = crate::fx::layers_len();
    if !replay {
        view.tape = None;
        crate::start_tape();
    }
    for dr in draws.iter().filter(|_| !mh.invisible && !replay) {
        // The dissolve's mask layer, which the game's own dissolve stands in for.
        if dragon && dr.materials.iter().any(|(_, m)| m.contains("dissolve_layer0")) {
            continue;
        }
        let Some(g) = loaded.pack.geometries.get(&dr.geometry).cloned() else { continue };
        let (n, refused) = draw_mob(&mut *event.draw, loaded, &g, &pose, dr, &|p| base.point(p), tint, dye, coats, stencil_written, flash);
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
    booked(13);
    // Worn armour (zombies, skeletons, piglins...): the client knows each mob's equipment.
    // Drawn on the A&S-posed bones as the player's (`draw_armor`); hiding vanilla's model hid
    // vanilla's armour with it.
    if total > 0 && !replay {
        if let Some(x) = ent {
            let l = mod_api::LivingRef::new(x);
            let mut mv = crate::Moves::default();
            use mod_api::EquipmentSlot as Slot;
            let server = worn(e.id).or_else(|| told(host, x)).unwrap_or_default();
            for (i, (slot, name)) in [(Slot::Head, "head"), (Slot::Chest, "chest"), (Slot::Legs, "legs"), (Slot::Feet, "feet")].into_iter().enumerate() {
                // The client's copy has no components for a mob (and can be empty): the integrated
                // server's stack has them; the server's NBT (synced) names it.
                let st = server[i].clone().or_else(|| l.equipment(host, slot));
                let synced = mh.synced(name).and_then(|v| v.as_str()).map(str::to_string);
                wear(&mut mv, i, st.as_ref(), synced.as_deref());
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
            // The pack hides these two's armour (`hide_armor`).
            if matches!(e.kind.trim_start_matches("minecraft:"), "pillager" | "vindicator") {
                mv.armor_ids = mv.armor_ids.map(|t| t.min(-1.0));
            }
            let hat = (mv.armor_ids[0] == -1.0).then(|| {
                let st = crate::hat(server[0].as_ref()).or_else(|| crate::hat(l.equipment(host, Slot::Head).as_ref()));
                st.or_else(|| {
                    let id = mh.synced("head").and_then(|v| v.as_str()).filter(|id| !id.is_empty())?.to_string();
                    let (ns, path) = id.split_once(':').unwrap_or(("minecraft", &id));
                    Some(mod_api::ItemStack::of(host.item_key(&mod_api::Identifier::from_parts(ns, path).ok()?)?))
                })
            }).flatten();
            if mv.armor_ids.iter().any(|&t| t >= 0.0) || hat.is_some() {
                // A&S scales some vanilla-named mob bones to zero and draws its own; armour
                // hangs off those names, so keep their turns but not their zero scale.
                let mut apose = pose.clone();
                for k in ["root", "waist", "body", "head", "rightarm", "leftarm", "rightleg", "leftleg"] {
                    if let Some(t) = apose.bones.get_mut(k).filter(|t| t.scale.iter().any(|s| s.abs() < 1e-3)) {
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
                        let own = crate::worn_armor_attachable(s, mv.armor_ids[s], false);
                        let Some(id) = own.or_else(|| crate::hat_attachable(&loaded.pack, hat.as_ref().filter(|_| s == 0)?, id)) else {
                            view.armor[s] = None;
                            continue;
                        };
                        // Piglins have helmets of their own, for their wide heads.
                        let id = match format!("{id}_piglin") {
                            own if s == 0 && e.kind.contains("piglin") && loaded.pack.attachables.contains_key(&own) => own,
                            _ => id,
                        };
                        if view.armor[s].as_ref().is_none_or(|w| w.id != id) {
                            view.armor[s] = loaded.pack.attachable_of(&id, e.kind).map(|def| Worn { id: id.clone(), run: Runner::new(loaded.pack.clone(), def), last: None, due: 0.0 });
                        }
                        let Some(w) = view.armor[s].as_mut() else { continue };
                        // It hangs on the mob's bones, and by itself does little: 60 steps a second.
                        w.due += stepped.unwrap_or(0.0);
                        if w.last.is_none() || stepped.is_some_and(|dt| w.due + dt * 0.5 >= 1.0 / 60.0) {
                            w.run.eval_setup(view.runner.vars_mut(), &mut mh);
                            crate::set_worn_vars(&mut w.run, s, &mv);
                            mh.slot = Some(["head", "chest", "legs", "feet"][s]);
                            mh.owner = std::mem::take(view.runner.vars_mut());
                            let apiece = w.run.frame(&mut mh, std::mem::take(&mut w.due));
                            let adraws = w.run.render(&mut mh);
                            *view.runner.vars_mut() = std::mem::take(&mut mh.owner);
                            mh.slot = None;
                            w.last = Some((apiece, adraws));
                        }
                        let Some((apiece, adraws)) = &mut w.last else { continue };
                        if s == 0 && hat.is_some() {
                            total += crate::draw_hat(&mut *event.draw, loaded, apiece, adraws, g, &pmats, &base, mv.armor_glint[0]);
                            continue;
                        }
                        let n = crate::draw_worn_piece(&mut *event.draw, loaded, s, &mv, apiece, adraws, g, &pmats, &base, false, &mut |_, _, _, _, _| {});
                        worn3d[s] = n;
                        if n > 0 {
                            flat.armor_ids[s] = -2.0;
                            total += n;
                        }
                    }
                    if let Some(st) = hat.as_ref().filter(|_| view.armor[0].is_none()) {
                        draw_java_hat(&mut *event.draw, st, g, &pmats, &base);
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
                        let ids: Vec<&str> = view.armor.iter().map(|a| a.as_ref().map_or("-", |w| w.id.as_str())).collect();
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
    booked(14);
    // Held items (the server's NBT names them): drawn as Java's `ItemInHandLayer` would, from
    // the arm A&S posed.
    let mut held_report = String::new();
    // The pack's sulfur cube draws some swallowed blocks itself (`hide_held_items`).
    let short_kind = e.kind.trim_start_matches("minecraft:");
    let own_block = short_kind == "sulfur_cube" && view.runner.var("hmhixl").num() != 0.0;
    let owner_id: &str = id;
    if total > 0 && !own_block && !replay {
        let server = worn(e.id).or_else(|| ent.and_then(|x| told(host, x))).unwrap_or_default();
        for (slot, left) in [("mainhand", false), ("offhand", true)] {
            let mut id = mh.held(Some(&Value::str(slot)));
            if id.is_empty() && short_kind == "fox" && mh.synced.is_none() {
                id = ent.and_then(|x| told(host, x)).and_then(|t| t[if left { 5 } else { 4 }].as_ref().map(crate::item_id)).unwrap_or_default();
            }
            let holds = &mut view.held[left as usize];
            if id.is_empty() || id == "minecraft:air" {
                *holds = None;
                continue;
            }
            let stack = server[if left { 5 } else { 4 }].clone().or_else(|| held(e.id)[left as usize].clone()).filter(|st| crate::item_id(st) == id);
            // A&S's attachables draw what mobs hold too. A cube's swallowed block is the game's.
            if holds.as_ref().is_none_or(|h| h.id != id) {
                let def = if short_kind == "sulfur_cube" || crate::held_by_player(&id) { None } else { loaded.pack.attachable_of(&id, owner_id) };
                *holds = Some(HeldItem::new(loaded, &id, def));
            }
            let bone = if left { "leftitem" } else { "rightitem" };
            let hand = draws.iter().filter_map(|dr| loaded.pack.geometries.get(&dr.geometry)).find_map(|g| g.by_key.get(bone).map(|b| (g, *b)));
            if let (Some(item), Some((g, b))) = (holds.as_mut().filter(|h| h.run.is_some()), hand) {
                let foil = stack.as_ref().and_then(crate::foil).unwrap_or_else(|| crate::foil_by_default(&id));
                if let Some(dt) = stepped {
                    let space = crate::fx::Space::body(p_lerp, e.body_yaw as f64);
                    item.step(host, loaded, &mut mh, &mut view.runner, (g, b), &pose, stack.as_ref(), left, &space, &base, dt);
                }
                let (n, of) = item.draw(&mut *event.draw, loaded, &base, foil);
                if log_now {
                    held_report.push_str(&format!(" holds {id}: {n} of {of} draws"));
                }
                continue;
            }
            for dr in draws.iter() {
                let Some(g) = loaded.pack.geometries.get(&dr.geometry).cloned() else { continue };
                // An allay's item is always fully lit (`held_item_ignores_lighting`).
                let light = event.draw.light();
                if short_kind == "allay" {
                    event.draw.set_light(240 | (240 << 8));
                }
                let held = draw_held(host, &mut *event.draw, &g, &pose, &base, &id, stack.as_ref(), left, short_kind == "sulfur_cube");
                event.draw.set_light(light);
                if let Some(ok) = held {
                    held_report = format!(" held {id}: {ok} mirrored {}", HELD_MIRROR.load(std::sync::atomic::Ordering::Relaxed));
                    break;
                }
            }
        }
    }
    if !replay {
        view.tape = crate::end_tape().filter(|_| !mh.invisible && !flash && total > 0).map(|parts| Taped { parts, layers: (crate::fx::layers_since(layers_from), p_lerp), light, tint, fire: mh.on_fire, total });
    }
    booked(15);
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
        let mut extra = Extra { at: p_lerp, width: dims[0], height: dims[1], round: shadow_radius(e.kind, dims[0]) * if e.baby { 0.5 } else { 1.0 }, shadow: view.ground.filter(|_| dist2 < 48.0 * 48.0 && !mh.invisible), name: None, leash: None, flash: std::mem::take(&mut flash_out) };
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
    booked(16);
    if log_now {
        debug(&format!("mob {} #{} ({} drawn, {} refused, scale {scale:.2?}, pose {}, walk {:.2}{held_report}): {}", e.kind, e.id, total, refused_all, mh.pose, e.walk_speed, report.join(" | ")));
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

/// What vanilla's cancelled draw of a player leaves out: its flames, shadow and name.
pub fn player_extra(host: &dyn ClientHost, e: &mod_api::MobRender<'_>, name: Option<&str>, sneaking: bool, draw: &mut dyn mod_api::BlockEntityDrawContext) {
    let Some(ent) = host.entity(e.id) else { return };
    let Some(pos) = ent.position(host) else { return };
    let at = crate::fx::smooth(e.id, pos, e.partial as f64);
    let dims = ent.dimensions(host).unwrap_or([0.6, 1.8]);
    let cam = host.camera();
    if ent.is_on_fire(host) == Some(true) {
        if let Some(c) = cam.as_ref() {
            let d = [c.position[0] - at[0], c.position[2] - at[2]];
            let b = (e.body_yaw as f64).to_radians();
            let (lx, lz) = (d[0] * b.cos() + d[1] * b.sin(), -d[0] * b.sin() + d[1] * b.cos());
            draw_flames(draw, dims[0] as f32, dims[1] as f32, [lx as f32, lz as f32], c.yaw, e.body_yaw);
        }
    }
    let dist2 = cam.as_ref().map_or(0.0, |c| (0..3).map(|i| (c.position[i] - at[i]).powi(2)).sum::<f64>());
    let [x, y, z] = at;
    let r = 0.2;
    let ground = ent.level(host).or_else(|| host.level(host.dimension())).and_then(|l| l.collision_boxes(host, [x - r, y - 3.0, z - r, x + r, y + 0.05, z + r])).and_then(|b| {
        b.iter().map(|b| b[4]).filter(|t| *t <= y + 0.05).fold(None, |m: Option<f64>, t| Some(m.map_or(t, |m| m.max(t))))
    });
    let reach = if sneaking { 32.0 } else { 64.0 };
    let extra = Extra {
        at,
        width: dims[0] as f64,
        height: dims[1] as f64,
        round: 0.45,
        shadow: ground.filter(|_| dist2 < 48.0 * 48.0),
        name: name.filter(|n| !n.is_empty() && dist2 < reach * reach).map(str::to_string),
        leash: None,
        flash: Vec::new(),
    };
    EXTRAS.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(Default::default).insert(e.id, (Instant::now(), extra));
}

/// A grown mob's shadow on Bedrock: nine tenths of Java's (measured: a player 0.44, a cow and an
/// iron golem 0.63, a sniffer about 1).
fn shadow_radius(kind: &str, width: f64) -> f64 {
    let java = match kind.strip_prefix("minecraft:").unwrap_or(kind) {
        // As wide as their size makes them.
        "slime" | "magma_cube" | "sulfur_cube" | "pufferfish" => width * 0.48,
        "tadpole" | "tropical_fish" => 0.15,
        "bat" => 0.25,
        "chicken" | "cod" | "parrot" | "rabbit" | "frog" | "silverfish" | "endermite" | "vex" => 0.3,
        "cat" | "ocelot" | "fox" | "bee" | "allay" | "salmon" | "armadillo" => 0.4,
        "cave_spider" => 0.56,
        "creaking" => 0.6,
        "pig" | "cow" | "mooshroom" | "sheep" | "goat" | "llama" | "trader_llama" | "iron_golem" | "camel" | "camel_husk" | "squid" | "glow_squid" | "dolphin" | "turtle" | "hoglin" | "zoglin" | "nautilus"
        | "zombie_nautilus" => 0.7,
        "horse" | "donkey" | "mule" | "skeleton_horse" | "zombie_horse" | "phantom" => 0.75,
        "spider" => 0.8,
        "polar_bear" | "panda" | "warden" => 0.9,
        "wither" => 1.0,
        "sniffer" | "ravager" => 1.1,
        "elder_guardian" => 1.2,
        "ghast" => 1.5,
        "happy_ghast" => 2.0,
        "shulker" => 0.0,
        _ => 0.5,
    };
    java * 0.9
}

/// What a mob's frame leaves for the world pass: its shadow, name tag and leash.
#[derive(Clone)]
struct Extra {
    at: [f64; 3],
    width: f64,
    height: f64,
    /// The shadow's radius.
    round: f64,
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
            // Bedrock's shadow: one flat tone with a hard edge.
            let r = x.round;
            // Fainter the higher the mob is above it (Java fades it over the shadow's size).
            let fade = (1.0 - (x.at[1] - ground).max(0.0) / 3.0).clamp(0.0, 1.0);
            let y = ground + 0.015;
            const SEG: usize = 12;
            let ring = [(0.0, 1.0, 0x54000000u32)];
            for k in (0..SEG).filter(|_| fade > 0.02 && r > 0.0) {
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
pub(crate) fn flash_color(c: Option<[f32; 4]>) -> Option<[f32; 4]> {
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
            let skip = b.inside_out || draw.hidden.iter().any(|h| *h == b.key) || matches!(kind, Some("additive" | "hidden" | "blend"));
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

pub(crate) fn tag<'a>(c: &'a mod_api::Compound, k: &str) -> Option<&'a mod_api::Tag> {
    c.iter().find(|(key, _)| key.to_string_lossy() == k).map(|(_, v)| v)
}

pub(crate) fn tag_num(t: &mod_api::Tag) -> Option<f64> {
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

pub(crate) fn tag_str(t: &mod_api::Tag) -> Option<String> {
    match t {
        mod_api::Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}

pub(crate) fn sub<'a>(t: &'a mod_api::Tag, k: &str) -> Option<&'a mod_api::Tag> {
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
            set(&mut s, "sv_clings", num("AttachFace").unwrap_or(0.0));
            set(&mut s, "sv_peek", num("Peek").unwrap_or(0.0) / 100.0);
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
            // The flower on its antenna sits in the saddle slot.
            if s.remove("is_saddled").is_some() {
                s.insert("prop:has_flower", Value::Num(1.0));
            }
        }
        "bee" => {
            s.insert("prop:has_flower", Value::bool(tag(n, "flower_pos").is_some()));
            s.insert("prop:has_nectar", Value::bool(num("HasNectar").unwrap_or(0.0) > 0.0));
        }
        "bat" => set(&mut s, "is_resting", (num("BatFlags").unwrap_or(0.0) as i64 & 1) as f64),
        "wither" => set(&mut s, "invulnerable_ticks", num("Invul").unwrap_or(0.0)),
        // Its flight never sets Java's mob target. It has one while it strafes (1), breathes (5)
        // and roars before it breathes (7).
        "ender_dragon" => set(&mut s, "has_target", num("DragonPhase").is_some_and(|p| matches!(p as i32, 1 | 5 | 7)) as u8 as f64),
        "nautilus" | "zombie_nautilus" => {
            let v = text("variant").unwrap_or_default();
            s.insert("prop:variant", Value::str(v.rsplit(':').next().unwrap_or("")));
        }
        // It swallows a block (Java's body slot, Bedrock's main hand), which makes it a toy of
        // that block's sort.
        "sulfur_cube" => {
            if let Some(b) = s.get("body").or_else(|| s.get("mainhand")).cloned() {
                s.insert("mainhand", b.as_str().map(bedrock_block).map_or(b.clone(), Value::str));
                s.insert("prop:sulfur_cube_archetype", Value::str("regular"));
            }
            set(&mut s, "fuse_time", num("fuse").or_else(|| num("Fuse")).unwrap_or(0.0).max(0.0));
        }
        "wolf_collar" => {}
        _ => {}
    }
    if let Some(v) = text("sound_variant") {
        let v = v.rsplit(':').next().unwrap_or("").to_string();
        s.insert("prop:sound_variant", Value::str(if v == "classic" { "default" } else { &v }));
    }
    // Bedrock gives each villager one of six skins as it spawns; the UUID stands in for that.
    if matches!(kind, "villager" | "zombie_villager") {
        if let Some(mod_api::Tag::IntArray(u)) = tag(n, "UUID") {
            set(&mut s, "skin_id", u.last().map_or(0, |v| v.rem_euclid(6)) as f64);
        }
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
pub fn swing_progress(id: u32) -> f64 {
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
    s.insert("sv_at", Value::Num(clock()));
    let living = mod_api::LivingRef::new(e);
    if let Some(h) = living.max_health(&*host) {
        s.insert("max_health", Value::Num(h as f64));
    }
    if let Some(left) = living.item_use_remaining(&*host).filter(|l| *l > 0) {
        s.insert("sv_use_left", Value::Num(left as f64));
        s.insert("sv_use_max", Value::Num(if left <= 64 { 32.0f64.max(left as f64) } else { 72000.0 }));
    }
    if let Some(v) = living.attribute_value(&*host, "minecraft:scale").filter(|v| *v != 1.0) {
        s.insert("sv_scale", Value::Num(v));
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
    if kind == "happy_ghast" {
        if let (Some(level), Some([x, y, z])) = (e.level(&*host), e.position(&*host)) {
            // It holds still for a player on its back (`HappyGhast.scanPlayerAboveGhast`).
            let above = level.entities_in(&*host, [x - 2.5, y + 3.5, z - 2.5], [x + 2.5, y + 6.5, z + 2.5]).unwrap_or_default();
            let stood_on = above.iter().any(|p| p.kind(&*host).is_some_and(|k| k.id(&*host).to_string() == "minecraft:player"));
            s.insert("prop:can_move", Value::bool(!stood_on));
            // What hangs from it by a lead, under Bedrock's names.
            let near = level.entities_in(&*host, [x - 16.0, y - 16.0, z - 16.0], [x + 16.0, y + 16.0, z + 16.0]).unwrap_or_default();
            let led: Vec<String> = near
                .into_iter()
                .filter(|o| matches!(o.leash_holder(&*host), Some(mod_api::LeashHolder::Entity(h)) if h.id() == e.id()))
                .filter_map(|o| o.kind(&*host).map(|k| k.id(&*host).to_string()))
                .map(|k| if k.ends_with("_chest_boat") || k.ends_with("_chest_raft") { "minecraft:chest_boat".into() } else if k.ends_with("_boat") || k.ends_with("_raft") { "minecraft:boat".into() } else { bedrock_id(&k).to_string() })
                .collect();
            if !led.is_empty() {
                s.insert("sv_leads", Value::str(led.join(",").as_str()));
            }
        }
    }
    // Java's hoglins shy from warped fungus within 8 blocks (`HoglinSpecificSensor`).
    if kind == "hoglin" && crate::voices::heard(e.id(), &["retreat"]).is_some_and(|t| t < 4.0) {
        on(s, "is_avoiding_block");
    }
    match kind {
        "goat" => {
            for (key, lost) in [("HasLeftHorn", "sv_no_left_horn"), ("HasRightHorn", "sv_no_right_horn")] {
                if num(key) == Some(0.0) {
                    on(s, lost);
                }
            }
        }
        "glow_squid" => {
            s.insert("sv_dark", Value::Num(num("DarkTicksRemaining").unwrap_or(0.0)));
        }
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
        // `Blaze.isOnFire` is its charge.
        "blaze" if e.is_on_fire(&*host) == Some(true) => {
            on(s, "is_charged");
            on(s, "facing_target_to_range_attack");
        }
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
    let goals = if matches!(kind, "panda" | "sheep" | "wolf" | "wandering_trader" | "cat" | "iron_golem") {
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
        "iron_golem" if running("offerflower") => on(s, "sv_flower"),
        // Both goals start with the walk there.
        "cat" if e.on_ground(&*host) == Some(true) => {
            let still = e.velocity(&*host).is_some_and(|v| v[0].abs() + v[2].abs() < 0.01);
            let on_player = running("relaxonowner");
            if still && (on_player || running("lieonbed")) {
                on(s, "sv_lying");
                if on_player {
                    on(s, "sv_lying_on_player");
                }
            }
        }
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
    /// The hotbar's item ids, empty for none.
    pub hotbar: [String; 9],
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
        hotbar: {
            let mut ids: [String; 9] = Default::default();
            for (slot, stack) in host.player(uuid).and_then(|p| p.inventory_slots(host)).unwrap_or_default() {
                if let Some(id) = ids.get_mut(slot as usize) {
                    *id = crate::item_id(&stack);
                }
            }
            ids
        },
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

fn ids_wanted() -> usize {
    WANTED.lock().unwrap().len()
}

/// `server_tick` (integrated server): reads the drawn mobs' NBT every 10 ticks, a new one at once.
pub fn server_tick(host: &mut dyn mod_api::ServerHost) {
    // `ANS_REMOTE=1`: a world of one's own drawn as if it were someone else's server.
    if crate::env_set("ANS_REMOTE") {
        return;
    }
    *LAST_SERVER_TICK.lock().unwrap() = Some(Instant::now());
    static TICKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = TICKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Each mob is read every 10 ticks as before, but on its own tick (`id % 10`), so a crowd's
    // reads spread over the 10 ticks instead of landing on one.
    let phase = n % 10;
    // A few mobs are read every 3 ticks, so what they do shows at once.
    let few = ids_wanted() <= 24;
    read_local_facts(&*host);
    let mut worn_out = Vec::new();
    let players: Vec<u32> = {
        let mut g = PLAYERS.lock().unwrap_or_else(|p| p.into_inner());
        let map = g.get_or_insert_with(HashMap::new);
        map.retain(|_, t| t.elapsed().as_secs_f64() < 2.0);
        map.keys().copied().collect()
    };
    for id in &players {
        if (*id as u64 + n) % 2 == 0 || worn(*id).is_none() {
            if let Some(e) = host.entity(*id) {
                worn_out.push((*id, read_worn(&*host, e)));
            }
        }
    }
    let ids = WANTED.lock().unwrap().clone();
    let mut out = HashMap::new();
    let mut gone = Vec::new();
    let known: std::collections::HashSet<u32> = SYNCED.lock().unwrap().as_ref().map(|m| m.keys().copied().collect()).unwrap_or_default();
    for id in ids.iter().copied() {
        // A mob not read yet is read at once: until then it wears its default look.
        let due = if few { (id as u64 + n) % 3 == 0 } else { id as u64 % 10 == phase };
        if !due && known.contains(&id) {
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
        worn.retain(|id, _| ids.contains(id) || players.contains(id));
    }
}


/// Bedrock's name of a block a sulfur cube swallows, where Java's differs (A&S picks the cube's
/// look by the name).
fn bedrock_block(java: &str) -> &str {
    match java {
        "minecraft:rooted_dirt" => "minecraft:dirt_with_roots",
        "minecraft:magma_block" => "minecraft:magma",
        "minecraft:jack_o_lantern" => "minecraft:lit_pumpkin",
        "minecraft:snow_block" => "minecraft:snow",
        "minecraft:snow" => "minecraft:snow_layer",
        same => same,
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
        // Its small cube is a model of its own.
        "sulfur_cube" => 1.0,
        _ => 0.5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dragon_remembers_its_flight_and_a_squid_rolls() {
        let mut f = Flight::default();
        for i in 0..200 {
            // Climbs 10 a second and turns 200 degrees a second, over 360.
            let t = i as f64 * 0.007;
            f.note(t, 10.0 * t, (300.0 + 200.0 * t) % 360.0);
        }
        let (a, b) = (f.ago(0), f.ago(5));
        assert!((a[0] - b[0] - 2.5).abs() < 0.01 && (a[1] - b[1] - 50.0).abs() < 0.1, "{a:?} {b:?}");
        let mut s = Swim::default();
        let mut spin = 0.0;
        for _ in 0..600 {
            spin = s.step(7, true, 1.0 / 60.0);
        }
        assert!(spin > 180.0 && spin < 950.0, "{spin}");
    }

    #[test]
    fn a_dying_dragon_does_not_fall_over() {
        let up = |kind: &str| body_base([1.0; 3], 20.0, 0.0, flip(kind)).point([0.0, 16.0, 0.0])[1];
        assert!((up("minecraft:ender_dragon") - 1.0).abs() < 1e-4);
        assert!(up("minecraft:cow").abs() < 0.1);
    }

    #[test]
    fn a_swallowed_block_has_its_bedrock_name() {
        assert_eq!(bedrock_block("minecraft:magma_block"), "minecraft:magma");
        assert_eq!(bedrock_block("minecraft:snow_block"), "minecraft:snow");
        assert_eq!(bedrock_block("minecraft:tnt"), "minecraft:tnt");
    }
}
