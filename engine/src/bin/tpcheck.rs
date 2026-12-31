//! Runs A&S's player in THIRD person over a simulated movement, answering the queries as the
//! mod's `GameState` does, and prints the main bones over time:
//! `tpcheck <pack> <subpack> [item id]`.
//!
//! Environment:
//! - SECS=<s> run length (default 3); SAMPLES=<n> how many lines of bones (default 6).
//! - SPEED=<blocks/s> walk forward (body faces +z); SPRINT=1, SNEAK=1.
//! - JUMP=<s> a jump starts this long before the end (Java's 0.42/tick up, 0.08 gravity).
//! - FALL=1 falling the whole run. USE=<s> the item has been in use this long at the end.
//! - SWING=<s> an arm swing started this long before the end. STATE=q1,q2 force queries true.
//! - HEAD=<pitch>,<turn> head pitch and turn from the body. BODY=<deg> body yaw.
//! - OLD=1 answers time_stamp/frame_alpha in seconds and modified_distance_moved in blocks
//!   (the mod before 2026-12-12) to compare.
//! - TRACE=1 animations/controller states on the last frame; VARS=prefix,... variables.
//! - RIDE=<vehicle body yaw> riding (`VEHICLE=horse|pig|boat|minecart`, default horse).
//! - LOOK=<pitch>,<world yaw>: the camera's look; body yaw and head turn then follow Java's
//!   rules (a living mount's `solveBodyRot`, a boat's own yaw, else BODY).
//! - VY=<blocks/s> constant vertical speed (swimming up/down; off the ground).
//! - With STATE=is_in_water, `relative_block_has_any_tag(.., 'water')` answers true.
//! - Each sample also prints the root's and head's final facing in the draw frame and the
//!   head's angle off the look.
use actions_engine::{Host, Pack, Runner, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

fn env_num(k: &str, d: f64) -> f64 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

#[derive(Default)]
struct Sim {
    /// Seconds since the start.
    t: f64,
    /// Game ticks done, and the fraction of the next.
    ticks: u64,
    partial: f64,
    pos: [f64; 3],
    vy: f64,
    on_ground: bool,
    /// Smoothed speeds as the mod measures them (blocks/s).
    ground_speed: f64,
    vertical_speed: f64,
    /// Java's limb swing amount and position.
    walk_speed: f64,
    walk_pos: f64,
    walk_blocks: f64,
    use_secs: f64,
    end: f64,
}

struct Game {
    s: Sim,
    held: String,
    attached: bool,
    old: bool,
    settings: HashMap<String, Vec<String>>,
    head: [f64; 2],
    body: f64,
    /// Riding: the vehicle's body yaw (`RIDE`) and its Bedrock id (`VEHICLE`).
    ride: Option<f64>,
    vehicle: String,
}

impl Game {
    fn using(&self) -> f64 {
        if self.s.use_secs > 0.0 && self.s.end - self.s.t < self.s.use_secs {
            self.s.use_secs - (self.s.end - self.s.t)
        } else {
            0.0
        }
    }
}

fn state(q: &str) -> bool {
    std::env::var("STATE").is_ok_and(|v| v.split(',').any(|x| x == q))
}

impl Host for Game {
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let held = self.held.clone();
        let arg = |i: usize| args.get(i).map(|a| a.num()).unwrap_or(0.0);
        let slot_item = |a: Option<&Value>| -> String {
            match a {
                Some(Value::Str(s)) if s.contains("offhand") || s.contains("off_hand") => String::new(),
                Some(Value::Num(n)) if *n == 1.0 => String::new(),
                Some(Value::Str(s)) if !(s.contains("mainhand") || s.contains("main_hand")) => String::new(),
                _ => held.clone(),
            }
        };
        let s = &self.s;
        Some(match name {
            q if state(q) => Value::bool(true),
            "is_first_person" => Value::bool(false),
            "is_attached" => Value::bool(self.attached),
            "time_stamp" => Value::Num(if self.old { s.t } else { s.ticks as f64 }),
            "frame_alpha" => Value::Num(if self.old { s.t } else { s.partial }),
            "is_local_player" | "is_alive" | "is_on_screen" => Value::Num(1.0),
            "health" | "max_health" => Value::Num(20.0),
            "is_on_ground" => Value::bool(s.on_ground),
            "is_jumping" => Value::bool(!s.on_ground && s.vy > 0.0),
            "is_sneaking" => Value::bool(std::env::var("SNEAK").is_ok()),
            "is_sprinting" => Value::bool(std::env::var("SPRINT").is_ok()),
            "is_moving" => Value::bool(s.ground_speed > 0.05 || s.vertical_speed.abs() > 0.05),
            "modified_move_speed" => Value::Num(s.walk_speed),
            "ground_speed" => Value::Num(s.ground_speed),
            "vertical_speed" => Value::Num(s.vertical_speed),
            "walk_distance" => Value::Num(s.walk_blocks),
            "modified_distance_moved" => Value::Num(if self.old { s.walk_blocks } else { s.walk_pos }),
            "position" => Value::Num(s.pos[(arg(0).clamp(0.0, 2.0)) as usize]),
            "position_delta" => Value::Num(match arg(0) as usize {
                1 => s.vertical_speed / 20.0,
                2 => if s.ground_speed > 0.05 { s.ground_speed / 20.0 } else { 0.0 },
                _ => 0.0,
            }),
            "movement_direction" => Value::Num(if arg(0) as usize == 2 && s.ground_speed > 0.05 { 1.0 } else { 0.0 }),
            "body_y_rotation" => Value::Num(self.body),
            "is_riding" => Value::bool(self.ride.is_some()),
            "ride_body_y_rotation" => Value::Num(self.ride.unwrap_or(0.0)),
            "relative_block_has_any_tag" | "relative_block_has_all_tags" => {
                Value::bool(state("is_in_water") && args.iter().any(|a| matches!(a, Value::Str(x) if x.contains("water"))))
            }
            "is_riding_any_entity_of_type" => Value::bool(self.ride.is_some() && args.iter().any(|a| matches!(a, Value::Str(x) if **x == *self.vehicle))),
            "target_x_rotation" | "head_x_rotation" => Value::Num(self.head[0]),
            "target_y_rotation" => Value::Num(self.head[1]),
            "head_y_rotation" => Value::Num(self.body + self.head[1]),
            "is_using_item" => Value::bool(self.using() > 0.0),
            "main_hand_item_use_duration" => Value::Num(if self.using() > 0.0 { (72000.0 - self.using() * 20.0).max(1.0) } else { 0.0 }),
            "main_hand_item_max_duration" => Value::Num(if self.using() > 0.0 { 72000.0 } else { 0.0 }),
            "is_item_name_any" => {
                let item = slot_item(args.first());
                Value::bool(args.iter().skip(1).any(|a| matches!(a, Value::Str(x) if **x == *item)))
            }
            "get_equipped_item_name" => Value::Str(slot_item(args.first()).rsplit(':').next().unwrap_or("").into()),
            "is_item_equipped" => Value::bool(!slot_item(args.first()).is_empty()),
            "equipped_item_any_tag" => {
                let item = slot_item(args.first());
                let id = item.rsplit(':').next().unwrap_or("").to_string();
                Value::bool(!id.is_empty() && args.iter().skip(1).any(|a| match a {
                    Value::Str(t) => {
                        let t = t.rsplit(':').next().unwrap_or("");
                        match t {
                            "is_armor" => ["_helmet", "_chestplate", "_leggings", "_boots"].iter().any(|s| id.ends_with(s)),
                            "is_sword" => id.ends_with("_sword"),
                            "is_axe" => id.ends_with("_axe"),
                            "is_pickaxe" => id.ends_with("_pickaxe"),
                            "is_shovel" => id.ends_with("_shovel"),
                            "is_hoe" => id.ends_with("_hoe"),
                            "is_tool" => ["_sword", "_axe", "_pickaxe", "_shovel", "_hoe"].iter().any(|s| id.ends_with(s)),
                            "is_food" => ["apple", "bread", "beef", "porkchop", "carrot"].iter().any(|s| id.contains(s)),
                            _ => t.strip_suffix("_tier").is_some_and(|tier| id.starts_with(&format!("{tier}_"))),
                        }
                    }
                    _ => false,
                }))
            }
            "is_owner_identifier_any" => Value::bool(args.iter().any(|a| matches!(a, Value::Str(x) if &**x == "minecraft:player"))),
            "graphics_mode_is_any" => Value::bool(args.iter().any(|a| matches!(a, Value::Str(x) if &**x == "fancy"))),
            "is_pack_setting_selected" => {
                let n = args.first().and_then(|a| a.as_str()).unwrap_or("");
                let o = args.get(1).and_then(|a| a.as_str()).unwrap_or("");
                Value::bool(self.settings.get(n).is_some_and(|v| v.iter().any(|x| x == o)))
            }
            "is_pack_setting_enabled" => {
                let n = args.first().and_then(|a| a.as_str()).unwrap_or("");
                Value::bool(self.settings.get(n).is_some_and(|v| !v.is_empty()))
            }
            "base_swing_duration" | "modified_swing_duration" => Value::Num(6.0),
            "model_scale" => Value::Num(1.0),
            "distance_from_camera" => Value::Num(4.0),
            "camera_distance_range_lerp" => Value::Num(0.5),
            "rotation_to_camera" => Value::Num(if arg(0) >= 1.0 { self.body + 180.0 } else { 20.0 }),
            "camera_rotation" => Value::Num(if arg(0) >= 1.0 { self.body } else { 20.0 }),
            "item_slot_to_bone_name" => Value::Str("rightitem".into()),
            "ticks_since_last_kinetic_weapon_hit" => Value::Num(1000.0),
            "has_armor_slot" | "armor_texture_slot" => Value::Num(if name == "has_armor_slot" { 0.0 } else { -1.0 }),
            "time_of_day" => Value::Num(0.5),
            _ => return None,
        })
    }
    fn context(&mut self, name: &str) -> Option<Value> {
        match name {
            "is_first_person" => Some(Value::bool(false)),
            "item_slot" => Some(Value::Str("main_hand".into())),
            "owning_entity" => Some(Value::Entity(1)),
            "player_mainhand_arm_height" | "player_offhand_arm_height" => Some(Value::Num(1.0)),
            _ => None,
        }
    }
    fn foreign_variable(&mut self, _e: u64, _p: &str) -> Option<Value> {
        None
    }
    fn random(&mut self) -> f64 {
        0.5
    }
}

fn load_settings() -> HashMap<String, Vec<String>> {
    let text = std::fs::read_to_string("../horizon-mod/assets/actions_and_stuff/ans/settings.json").unwrap_or_default();
    let mut out = HashMap::new();
    if let Ok(j) = actions_engine::json::from_str(&text) {
        if let Some(m) = j.as_object() {
            for (k, v) in m.iter() {
                let opts = v.as_array().map(|a| a.iter().filter_map(|o| o.as_str().map(String::from)).collect()).unwrap_or_default();
                out.insert(k.clone(), opts);
            }
        }
    }
    out
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut pack = Pack::load(Path::new(&a[1]), Some(a[2].as_str()));
    for v in ["humanoid", "trident"] {
        pack.add_file(&format!("models/{v}.json"), &std::fs::read_to_string(format!("../tools/vanilla/models/{v}.json")).unwrap());
    }
    let pack = Arc::new(pack);
    let held = a.get(3).cloned().unwrap_or_default();
    let mut r = Runner::for_entity(pack.clone(), "minecraft:player").unwrap();
    r.set_var("is_first_person", 0.0);
    let mut item = pack.attachables.get(&held).cloned().map(|d| Runner::new(pack.clone(), d));
    let secs = env_num("SECS", 3.0);
    let fps = 60.0;
    let frames = (secs * fps) as usize;
    let samples = env_num("SAMPLES", 6.0).max(1.0) as usize;
    let speed = env_num("SPEED", 0.0);
    let jump_at = std::env::var("JUMP").ok().and_then(|v| v.parse::<f64>().ok()).map(|j| secs - j);
    let swing_at = std::env::var("SWING").ok().and_then(|v| v.parse::<f64>().ok()).map(|s| secs - s);
    let head: Vec<f64> = std::env::var("HEAD").ok().map(|v| v.split(',').filter_map(|x| x.parse().ok()).collect()).unwrap_or_default();
    let mut g = Game {
        s: Sim { on_ground: std::env::var("FALL").is_err(), pos: [0.5, 64.0, 0.5], use_secs: env_num("USE", 0.0), end: secs, ..Sim::default() },
        held,
        attached: false,
        old: std::env::var("OLD").is_ok(),
        settings: load_settings(),
        head: [head.first().copied().unwrap_or(0.0), head.get(1).copied().unwrap_or(0.0)],
        body: env_num("BODY", 0.0),
        ride: std::env::var("RIDE").ok().and_then(|v| v.parse().ok()),
        vehicle: format!("minecraft:{}", std::env::var("VEHICLE").unwrap_or_else(|_| "horse".into())),
    };
    // LOOK=<pitch>,<world yaw>: the camera's look; the body yaw and head turn follow Java's
    // rules (`LivingEntityRenderer.solveBodyRot` on a living mount, the boat's own yaw in a boat,
    // BODY otherwise), as the mod gets them from the render state.
    if let Ok(look) = std::env::var("LOOK") {
        let l: Vec<f64> = look.split(',').filter_map(|x| x.parse().ok()).collect();
        let (pitch, yaw) = (l.first().copied().unwrap_or(0.0), l.get(1).copied().unwrap_or(0.0));
        let wrap = |a: f64| (a + 540.0).rem_euclid(360.0) - 180.0;
        let body = match g.ride {
            Some(r) if g.vehicle.ends_with("boat") => r,
            Some(r) if g.vehicle.ends_with("minecart") => env_num("BODY", r),
            Some(r) => {
                let h = wrap(yaw - r).clamp(-85.0, 85.0);
                let b = yaw - h;
                if h * h > 2500.0 { b + h * 0.2 } else { b }
            }
            None => g.body,
        };
        g.body = body;
        g.head = [pitch, wrap(yaw - body)];
    }
    let vy = env_num("VY", 0.0);
    if vy != 0.0 {
        g.s.on_ground = false;
    }
    println!("body {:.1} head pitch {:.1} turn {:.1} ride {:?}", g.body, g.head[0], g.head[1], g.ride);
    let bones = ["root", "waist", "body", "head", "rightarm", "leftarm", "rightleg", "leftleg", "cape"];
    let mut last_pos = g.s.pos;
    let mut last_step = 0.0;
    let mut step = [0.0f64; 2];
    let mut pose: actions_engine::Pose;
    let mut draws: Vec<actions_engine::runner::Draw>;
    let mut jumped = false;
    for f in 0..frames {
        let dt = 1.0 / fps;
        g.s.t += dt;
        // Game ticks at 20 Hz: Java's movement.
        let want_ticks = (g.s.t * 20.0).floor() as u64;
        while g.s.ticks < want_ticks {
            g.s.ticks += 1;
            if let Some(j) = jump_at {
                if !jumped && g.s.t >= j && g.s.on_ground {
                    jumped = true;
                    g.s.on_ground = false;
                    g.s.vy = 0.42;
                }
            }
            if std::env::var("FALL").is_ok() {
                g.s.vy = (g.s.vy - 0.08) * 0.98;
                g.s.pos[1] += g.s.vy;
            } else if !g.s.on_ground {
                g.s.pos[1] += g.s.vy;
                g.s.vy = (g.s.vy - 0.08) * 0.98;
                if g.s.pos[1] <= 64.0 {
                    g.s.pos[1] = 64.0;
                    g.s.vy = 0.0;
                    g.s.on_ground = true;
                }
            }
            g.s.pos[2] += speed / 20.0;
            g.s.pos[1] += vy / 20.0;
            // Java's limb swing: speed toward min(4 * blocks a tick, 1), position += speed.
            let d = speed / 20.0;
            let target = (d * 4.0).min(1.0);
            g.s.walk_speed += (target - g.s.walk_speed) * 0.4;
            g.s.walk_pos += g.s.walk_speed;
        }
        g.s.partial = g.s.t * 20.0 - g.s.ticks as f64;
        // The mod's speed measure from position steps.
        if g.s.pos != last_pos {
            let span = (g.s.t - last_step).clamp(0.04, 0.25);
            let (dx, dy, dz) = (g.s.pos[0] - last_pos[0], g.s.pos[1] - last_pos[1], g.s.pos[2] - last_pos[2]);
            step = [(dx * dx + dz * dz).sqrt() / span, dy / span];
            last_pos = g.s.pos;
            last_step = g.s.t;
        } else if g.s.t - last_step > 0.12 {
            step = [0.0, 0.0];
        }
        let k = (dt * 10.0f64).min(1.0);
        g.s.ground_speed += (step[0] - g.s.ground_speed) * k;
        g.s.vertical_speed += (step[1] - g.s.vertical_speed) * k;
        if g.s.on_ground && g.s.vertical_speed.abs() < 0.5 {
            g.s.vertical_speed = 0.0;
        }
        g.s.walk_blocks += g.s.ground_speed * dt;
        if let Some(i) = item.as_mut() {
            g.attached = true;
            i.eval_setup(r.vars_mut(), &mut g);
            g.attached = false;
        }
        let last = f + 1 == frames;
        actions_engine::runner::TRACE.store(std::env::var("TRACE").is_ok() && last, std::sync::atomic::Ordering::Relaxed);
        let swing = swing_at.map(|s| (g.s.t - s) / 0.3).filter(|p| (0.0..1.0).contains(p)).unwrap_or(0.0);
        r.set_var("attack_time", swing);
        r.set_var("variable.attack_time", swing);
        r.set_var("is_holding_right", if g.held.is_empty() { 0.0 } else { 1.0 });
        r.set_var("bob_animation", 1.0);
        pose = r.frame(&mut g, dt);
        actions_engine::runner::TRACE.store(false, std::sync::atomic::Ordering::Relaxed);
        draws = r.render(&mut g);
        if let Some(i) = item.as_mut() {
            g.attached = true;
            i.frame(&mut g, dt);
            g.attached = false;
        }
        if (f + 1) % (frames / samples).max(1) == 0 || last {
            let p: &actions_engine::Pose = &pose;
            let mut line = format!("t {:.2} y {:.2} gs {:.2} vs {:.2} ws {:.2}:", g.s.t, g.s.pos[1] - 64.0, g.s.ground_speed, g.s.vertical_speed, g.s.walk_speed);
            for b in bones {
                let t = p.bone(b);
                if t.rotation != [0.0; 3] || t.position != [0.0; 3] {
                    line += &format!(" {b} r{:.0?} p{:.1?}", t.rotation, t.position);
                }
            }
            println!("{line}");
            if let Some(geo) = draws.iter().filter_map(|d| pack.geometries.get(&d.geometry)).find(|g| g.bones.iter().any(|b| b.key == "head")) {
                print!("{}", head_report(geo, &pose, g.body, g.head));
                if std::env::var("NOREL").is_ok() {
                    // For comparison: the same pose with every relative_to flag off.
                    let mut p2 = pose.clone();
                    p2.bones.values_mut().for_each(|t| t.relative = false);
                    print!("NOREL{}", head_report(geo, &p2, g.body, g.head));
                }
            }
        }
    }
    if let Ok(pre) = std::env::var("VARS") {
        let mut vs: Vec<_> = r.vars().iter().filter(|(k, _)| pre.split(',').any(|p| k.starts_with(p))).collect();
        vs.sort_by(|a, b| a.0.cmp(b.0));
        for (k, v) in vs {
            println!("var {k} = {v:?}");
        }
    }
    let mut unknown: Vec<_> = r.unknown_queries.iter().collect();
    unknown.sort_by(|a, b| b.1.cmp(a.1));
    println!("unanswered: {:?}", unknown.iter().take(20).map(|(k, _)| k.as_str()).collect::<Vec<_>>());
}

/// The root, body and head bones' final orientation in the draw frame (feet, turned with the
/// body yaw: +z ahead, +x the player's left; the model faces its own -z and is turned half
/// round), and how far the head's face is from where the camera looks (`head`: pitch, turn
/// from the body).
fn head_report(geo: &actions_engine::Geometry, pose: &actions_engine::Pose, body: f64, head: [f64; 2]) -> String {
    let mats = geo.bone_matrices(pose);
    let dir = |m: &actions_engine::Mat4, v: [f32; 3]| {
        let a = m.point(v);
        let o = m.point([0.0; 3]);
        let d = [-(a[0] - o[0]), a[1] - o[1], -(a[2] - o[2])];
        let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
        d.map(|x| (x / n) as f64)
    };
    let angles = |d: [f64; 3]| ((-d[1]).asin().to_degrees(), (-d[0]).atan2(d[2]).to_degrees());
    let mut out = String::new();
    // Where the hips (the legs' pivots) and the body's bottom end up, px above the feet.
    for name in ["rightleg", "leftleg", "body"] {
        let Some(i) = geo.bones.iter().position(|b| b.key == name) else { continue };
        let p = mats[i].point(geo.bones[i].pivot);
        out += &format!("  {name} pivot ({:.2}, {:.2}, {:.2}) px\n", p[0], p[1], p[2]);
    }
    for name in ["root", "head"] {
        let Some(i) = geo.bones.iter().position(|b| b.key == name) else { continue };
        let face = dir(&mats[i], [0.0, 0.0, -1.0]);
        let up = dir(&mats[i], [0.0, 1.0, 0.0]);
        let (fp, fy) = angles(face);
        // Roll: how far the up vector leans sideways off the plane of the face and world up.
        let side = [face[2], 0.0, -face[0]];
        let sn = (side[0] * side[0] + side[2] * side[2]).sqrt().max(1e-9);
        let roll = ((up[0] * side[0] + up[2] * side[2]) / sn).clamp(-1.0, 1.0).asin().to_degrees();
        out += &format!("  {name}: faces pitch {fp:.1} turn {fy:.1} (world yaw {:.1}) roll {roll:.1}", body + fy);
        if name == "head" {
            let (p, t) = (head[0].to_radians(), head[1].to_radians());
            let want = [-t.sin() * p.cos(), -p.sin(), t.cos() * p.cos()];
            let err = (face[0] * want[0] + face[1] * want[1] + face[2] * want[2]).clamp(-1.0, 1.0).acos().to_degrees();
            out += &format!(" | look pitch {:.1} world yaw {:.1}: off by {err:.1}", head[0], body + head[1]);
        }
        out += "\n";
    }
    out
}
