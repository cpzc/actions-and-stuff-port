//! Head check (copy of offcheck printing every rotated bone). Runs A&S's first-person player with an item in each hand and prints the arms' and items'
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
}
impl Game {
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
            "is_first_person" => Value::bool(std::env::var("TP").is_err()),
            "target_x_rotation" | "head_x_rotation" => Value::Num(std::env::var("PITCH").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0)),
            "target_y_rotation" | "head_y_rotation" => Value::Num(std::env::var("YAW").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0)),
            "is_alive" | "is_local_player" | "is_on_ground" => Value::Num(1.0),
            "is_attached" => Value::bool(self.att),
            "health" | "max_health" => Value::Num(20.0),
            "time_stamp" => Value::Num(self.t * 20.0),
            // ARMOR=t0,t1,t2,t3: each slot's armor texture type (-2 empty).
            "has_armor_slot" | "armor_texture_slot" => {
                let i = args.first().map(|a| a.num()).unwrap_or(0.0) as usize;
                let t: f64 = std::env::var("ARMOR").ok().and_then(|v| v.split(',').nth(i).and_then(|x| x.parse().ok())).unwrap_or(-2.0);
                Value::Num(if name == "has_armor_slot" { (t != -2.0) as u8 as f64 } else { t.max(-1.0) })
            }
            "item_slot_to_bone_name" => Value::Str(if matches!(args.first(), Some(Value::Str(s)) if s.contains("off")) { "leftitem" } else { "rightitem" }.into()),
            _ => return None,
        })
    }
    fn context(&mut self, name: &str) -> Option<Value> {
        match name {
            "is_first_person" => Some(Value::bool(std::env::var("TP").is_err())),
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

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut pack = Pack::load(Path::new(&a[1]), Some(a[2].as_str()));
    for v in ["humanoid", "trident"] {
        pack.add_file(&format!("models/{v}.json"), &std::fs::read_to_string(format!("../tools/vanilla/models/{v}.json")).unwrap());
    }
    let pack = Arc::new(pack);
    let ids = [a[3].replace('-', ""), a[4].clone()];
    let frames: usize = a.get(5).and_then(|s| s.parse().ok()).unwrap_or(240);
    let mut r = Runner::for_entity(pack.clone(), "minecraft:player").unwrap();
    // TP=1 runs the third-person player.
    r.set_var("is_first_person", if std::env::var("TP").is_ok() { 0.0 } else { 1.0 });
    let mut items: Vec<Option<Runner>> = ids.iter().map(|id| pack.attachables.get(id).cloned().map(|d| Runner::new(pack.clone(), d))).collect();
    let mut g = Game { t: 0.0, main: ids[0].clone(), off: ids[1].clone(), slot: "main_hand", att: false };
    let slots = ["main_hand", "off_hand"];
    for f in 0..frames {
        g.t += 1.0 / 60.0;
        for i in 0..2 {
            if let Some(it) = items[i].as_mut() {
                g.slot = slots[i];
                g.att = true;
                it.eval_setup(r.vars_mut(), &mut g);
                g.att = false;
            }
        }
        g.slot = "main_hand";
        actions_engine::runner::TRACE.store(f == frames - 1, std::sync::atomic::Ordering::Relaxed);
        let pose = r.frame(&mut g, 1.0 / 60.0);
        let mut line = format!("{f:3}");
        if f + 1 == frames {
            let mut v: Vec<_> = pose.bones.iter().filter(|(_, t)| t.rotation != [0.0; 3]).map(|(k, t)| format!("{k} r{:.1?}", t.rotation)).collect();
            v.sort();
            line += &v.join(" ");
            let draws: Vec<String> = r.render(&mut g).into_iter().map(|d| format!("{}:{}", d.controller.rsplit('.').next().unwrap_or(""), d.geometry.replace("geometry.oreville_ans.", ""))).collect();
            line += &format!("\n  player draws {draws:?}");
        }
        for i in 0..2 {
            if let Some(it) = items[i].as_mut() {
                g.slot = slots[i];
                actions_engine::runner::TRACE.store(false, std::sync::atomic::Ordering::Relaxed);
                g.att = true;
                let ip = it.frame(&mut g, 1.0 / 60.0);
                let geo: Vec<String> = it.render(&mut g).into_iter().map(|d| d.geometry.replace("geometry.oreville_ans.", "")).collect();
                let root = ip.bones.iter().filter(|(_, t)| t.rotation != [0.0; 3] || t.position != [0.0; 3]).map(|(k, t)| format!("{k} r{:.0?} p{:.1?}", t.rotation, t.position)).collect::<Vec<_>>().join(",");
                line += &format!(" | {} {geo:?} {root}", slots[i]);
                g.att = false;
            }
        }
        println!("{line}");
    }
}
