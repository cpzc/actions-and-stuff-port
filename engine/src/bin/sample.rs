//! Loads the unpacked pack, reports what parsed, and plays the player entity in a
//! scripted scenario, printing the arm and item bones.
//!
//! sample <pack folder> [subpack] [seconds]

use actions_engine::{Host, Pack, Runner, Value};
use std::path::PathBuf;
use std::sync::Arc;

/// A stand-in player: idle, then walking, then swinging a sword.
struct FakePlayer {
    time: f64,
    seed: u64,
}

impl FakePlayer {
    fn walking(&self) -> bool {
        self.time > 1.0
    }
    fn swinging(&self) -> bool {
        self.time > 2.0 && (self.time % 0.6) < 0.3
    }
}

impl Host for FakePlayer {
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let held = "minecraft:diamond_sword";
        Some(match name {
            "is_on_ground" | "is_alive" | "is_local_player" => Value::Num(1.0),
            "is_in_ui" | "is_spectator" | "is_riding" | "is_sneaking" | "is_swimming" | "is_gliding" | "is_in_water" | "is_sleeping" | "is_attached" | "is_persona_or_premium_skin" => Value::Num(0.0),
            "modified_move_speed" | "ground_speed" => Value::Num(if self.walking() { 4.3 } else { 0.0 }),
            "modified_distance_moved" => Value::Num(if self.walking() { (self.time - 1.0) * 4.3 } else { 0.0 }),
            "vertical_speed" => Value::Num(0.0),
            "is_sprinting" => Value::Num(0.0),
            "health" => Value::Num(20.0),
            "target_x_rotation" | "head_x_rotation" => Value::Num(0.0),
            "target_y_rotation" | "body_y_rotation" | "head_y_rotation" => Value::Num(0.0),
            "position" => Value::Num(match args.first().map(|a| a.num() as i32) {
                Some(2) if self.walking() => (self.time - 1.0) * 4.3,
                _ => 0.0,
            }),
            "position_delta" => Value::Num(0.0),
            "main_hand_item_use_duration" | "main_hand_item_max_duration" | "item_is_charged" => Value::Num(0.0),
            "get_equipped_item_name" => Value::str("diamond_sword"),
            "is_item_name_any" => Value::bool(args.iter().skip(2).any(|a| a.as_str() == Some(held))),
            "equipped_item_any_tag" => Value::bool(args.iter().skip(1).any(|a| {
                matches!(a.as_str(), Some("minecraft:is_sword") | Some("minecraft:is_weapon") | Some("minecraft:is_tool"))
            })),
            "is_item_equipped" => Value::Num(1.0),
            "graphics_mode_is_any" => Value::bool(args.iter().any(|a| a.as_str() == Some("fancy"))),
            "equipment_count" => Value::Num(0.0),
            "is_owner_identifier_any" => Value::bool(args.iter().any(|a| a.as_str() == Some("minecraft:player"))),
            _ => return None,
        })
    }
    fn random(&mut self) -> f64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().unwrap_or_else(|| "pack-extracted".into()));
    let sub = args.next().unwrap_or_else(|| "1_e".into());
    let seconds: f64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(3.0);

    let t0 = std::time::Instant::now();
    let pack = Arc::new(Pack::load(&root, Some(&sub)));
    println!(
        "loaded in {:.2?}: {} animations, {} controllers, {} entities, {} attachables, {} Molang strings",
        t0.elapsed(),
        pack.animations.len(),
        pack.controllers.len(),
        pack.entities.len(),
        pack.attachables.len(),
        pack.compiler.len()
    );
    for (p, e) in pack.file_errors.iter().take(5) {
        println!("file error {}: {e}", p.display());
    }
    let errs = pack.compiler.errors();
    println!("Molang parse errors: {}", errs.len());
    for (src, e) in errs.iter().take(8) {
        let s: String = src.chars().take(140).collect();
        println!("  {e}: {s:?}");
    }

    let Some(mut runner) = Runner::for_entity(pack.clone(), "minecraft:player") else {
        println!("no minecraft:player in the pack");
        return;
    };
    // Variables the Bedrock engine sets on the player.
    runner.set_var("is_first_person", 1.0);
    runner.set_var("is_paperdoll", 0.0);
    runner.set_var("map_face_icon", 0.0);
    runner.set_var("player_x_rotation", 0.0);

    let mut host = FakePlayer { time: 0.0, seed: 0x9E3779B97F4A7C15 };
    let dt = 1.0 / 60.0;
    let frames = (seconds / dt) as usize;
    let t1 = std::time::Instant::now();
    for i in 0..frames {
        host.time = i as f64 * dt;
        runner.set_var("attack_time", if host.swinging() { (host.time % 0.6) / 0.3 } else { 0.0 });
        let pose = runner.frame(&mut host, dt);
        if i % 15 == 0 {
            let r = pose.bone("rightarm");
            let it = pose.bone("rightitem");
            println!(
                "t={:5.2} rightArm rot=[{:7.2} {:7.2} {:7.2}] pos=[{:5.2} {:5.2} {:5.2}]  rightItem rot=[{:7.2} {:7.2} {:7.2}]  bones={}",
                host.time, r.rotation[0], r.rotation[1], r.rotation[2], r.position[0], r.position[1], r.position[2],
                it.rotation[0], it.rotation[1], it.rotation[2], pose.bones.len()
            );
        }
    }
    let el = t1.elapsed();
    println!("{frames} frames in {el:.2?} ({:.3} ms/frame)", el.as_secs_f64() * 1000.0 / frames as f64);
    println!("missing animations/controllers: {}", runner.missing.len());
    for m in runner.missing.iter().take(12) {
        println!("  {m}");
    }
    println!("queries the stand-in game didn't answer ({}):", runner.unknown_queries.len());
    let mut uq: Vec<_> = runner.unknown_queries.iter().collect();
    uq.sort_by(|a, b| b.1.cmp(a.1));
    for (q, n) in uq.iter().take(40) {
        println!("  q.{q}  x{n}");
    }
}
