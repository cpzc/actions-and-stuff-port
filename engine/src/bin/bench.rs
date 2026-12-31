//! Bench: per-frame cost of the player runner (+ item) and mob runners. Runs A&S's first-person player with an item in each hand and prints the arms' and items'
//! poses over time: `offcheck <pack> <subpack> <main id or -> <off id> [frames]`.
use actions_engine::{Host, Pack, Runner, Value};
use std::path::Path;
use std::sync::Arc;

struct Game {
    t: f64,
    main: String,
    off: String,
    slot: &'static str,
    /// An attachable is running (`q.is_attached`).
    att: bool,
    /// The environment's settings, read once: `std::env::var` in every query swamped the engine.
    tp: bool,
    pitch: f64,
    yaw: f64,
    armor: [f64; 4],
}
impl Game {
    fn new(main: &str, tp: bool) -> Game {
        let num = |k: &str| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
        let armor = std::env::var("ARMOR").unwrap_or_default();
        let mut worn = armor.split(',').map(|x| x.parse().unwrap_or(-2.0));
        let armor = [0; 4].map(|_| worn.next().unwrap_or(-2.0));
        Game { t: 0.0, main: main.into(), off: String::new(), slot: "main_hand", att: false, tp, pitch: num("PITCH"), yaw: num("YAW"), armor }
    }
    fn slot(&self, a: Option<&Value>) -> String {
        match a {
            None => self.main.clone(),
            Some(Value::Str(s)) if s.contains("mainhand") || s.contains("main_hand") => self.main.clone(),
            Some(Value::Str(s)) if s.contains("offhand") || s.contains("off_hand") => self.off.clone(),
            Some(Value::Num(n)) if *n == 0.0 => self.main.clone(),
            Some(Value::Num(n)) if *n == 1.0 => self.off.clone(),
            _ => String::new(),
        }
    }
}
impl Host for Game {
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let it = self.slot(args.first());
        Some(match name {
            "is_item_name_any" => Value::bool(args.iter().skip(1).any(|a| matches!(a, Value::Str(s) if **s == *it))),
            "get_equipped_item_name" => Value::Str(it.rsplit(':').next().unwrap_or("").into()),
            "is_item_equipped" => Value::bool(!it.is_empty()),
            "is_first_person" => Value::bool(!self.tp),
            "target_x_rotation" | "head_x_rotation" => Value::Num(self.pitch),
            "target_y_rotation" | "head_y_rotation" => Value::Num(self.yaw),
            "is_alive" | "is_local_player" | "is_on_ground" => Value::Num(1.0),
            "is_attached" => Value::bool(self.att),
            "health" | "max_health" => Value::Num(20.0),
            "time_stamp" => Value::Num(self.t * 20.0),
            // ARMOR=t0,t1,t2,t3: each slot's armor texture type (-2 empty).
            "has_armor_slot" | "armor_texture_slot" => {
                let i = args.first().map(|a| a.num()).unwrap_or(0.0) as usize;
                let t = self.armor.get(i).copied().unwrap_or(-2.0);
                Value::Num(if name == "has_armor_slot" { (t != -2.0) as u8 as f64 } else { t.max(-1.0) })
            }
            "item_slot_to_bone_name" => Value::Str(if matches!(args.first(), Some(Value::Str(s)) if s.contains("off")) { "leftitem" } else { "rightitem" }.into()),
            _ => return None,
        })
    }
    fn context(&mut self, name: &str) -> Option<Value> {
        match name {
            "is_first_person" => Some(Value::bool(!self.tp)),
            "item_slot" => Some(Value::Str(self.slot.into())),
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

/// The middle frame's time in ms: a mean follows whatever else the machine is doing.
fn median(mut t: Vec<f64>) -> f64 {
    t.sort_by(f64::total_cmp);
    t[t.len() / 2] * 1e3
}

/// COLD=<MB>: reads that much memory before each frame, as the rest of the game does, so the
/// engine finds its data out of the processor's caches.
struct Cold(Vec<u64>, u64);
impl Cold {
    fn new() -> Cold {
        let mb: usize = std::env::var("COLD").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        Cold(vec![1; mb << 17], 0)
    }
    fn run(&mut self) {
        for x in self.0.iter_mut().step_by(8) {
            self.1 = self.1.wrapping_add(*x);
            *x = self.1;
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut pack = Pack::load(Path::new(&a[1]), Some(a[2].as_str()));
    for v in ["humanoid", "trident"] {
        pack.add_file(&format!("models/{v}.json"), &std::fs::read_to_string(format!("../tools/vanilla/models/{v}.json")).unwrap());
    }
    let pack = Arc::new(pack);
    let frames = 2000usize;
    let mut cold = Cold::new();
    for (tp, item) in [(false, "minecraft:iron_sword"), (true, "minecraft:iron_sword"), (false, "minecraft:bow")] {
        let mut r = Runner::for_entity(pack.clone(), "minecraft:player").unwrap();
        r.set_var("is_first_person", if tp { 0.0 } else { 1.0 });
        let mut it = pack.attachables.get(item).cloned().map(|d| Runner::new(pack.clone(), d)).unwrap();
        let mut g = Game::new(item, tp);
        let (mut tf, mut tr, mut ti) = (Vec::new(), Vec::new(), Vec::new());
        let mut sum = 0f64;
        for f in 0..frames {
            g.t += 1.0 / 60.0;
            cold.run();
            let t0 = std::time::Instant::now();
            g.att = true; it.eval_setup(r.vars_mut(), &mut g); g.att = false;
            let _p = r.frame(&mut g, 1.0 / 60.0);
            sum += _p.bones.iter().map(|(k, t)| k.len() as f64 + t.rotation.iter().chain(t.position.iter()).chain(t.scale.iter()).map(|x| *x as f64).sum::<f64>()).sum::<f64>();
            let t1 = std::time::Instant::now();
            let _d = r.render(&mut g);
            let t2 = std::time::Instant::now();
            g.att = true; let _ip = it.frame(&mut g, 1.0 / 60.0); let _id = it.render(&mut g); g.att = false;
            let t3 = std::time::Instant::now();
            if f >= 200 { tf.push((t1 - t0).as_secs_f64()); tr.push((t2 - t1).as_secs_f64()); ti.push((t3 - t2).as_secs_f64()); }
        }
        {
            let pose = r.frame(&mut g, 1.0 / 60.0);
            let (mut all, mut zero) = (0, 0);
            for d in r.render(&mut g) {
                let Some(geo) = pack.geometries.get(&d.geometry) else { continue };
                geo.mesh(&pose, |b, c, _| {
                    if d.hidden.iter().any(|h| *h == geo.bones[b].key) { return; }
                    all += 1;
                    let s = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
                    let (e1, e2) = (s(c[2], c[0]), s(c[3], c[1]));
                    let x = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
                    if x.iter().map(|v| v * v).sum::<f32>() < 1e-8 { zero += 1; }
                });
            }
            println!("  faces {all}, zero-area {zero}");
        }
        println!("player tp={tp} {item}: frame {:.3} ms, render {:.3} ms, item {:.3} ms  sum {sum:.4}", median(tf), median(tr), median(ti));
    }
    for id in a.iter().skip(3) {
        let Some(mut r) = Runner::for_entity(pack.clone(), id) else { println!("{id}: none"); continue };
        let mut g = Game::new("", false);
        let mut t = Vec::new();
        let mut sum = 0f64;
        for f in 0..frames {
            g.t += 1.0 / 60.0;
            cold.run();
            let t0 = std::time::Instant::now();
            let _p = r.frame(&mut g, 1.0 / 60.0);
            sum += _p.bones.iter().map(|(k, t)| k.len() as f64 + t.rotation.iter().chain(t.position.iter()).chain(t.scale.iter()).map(|x| *x as f64).sum::<f64>()).sum::<f64>();
            let _d = r.render(&mut g);
            if f >= 200 { t.push(t0.elapsed().as_secs_f64()); }
        }
        println!("{id}: {:.3} ms/frame  sum {sum:.4}", median(t));
    }
}
