//! (shared stub from fpcheck) Runs A&S's player for a second in first person, optionally holding an item, and prints
//! what it draws and where (model pixels): `fpcheck <pack> <subpack> [item id]`.
use actions_engine::{Host, Pack, Runner, Value};
use std::path::Path;
use std::sync::Arc;

struct Game {
    t: f64,
    held: String,
    /// An attachable is running (`q.is_attached`).
    att: bool,
}
impl Host for Game {
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let held = self.held.clone();
        Some(match name {
            "is_item_name_any" => Value::bool(args.iter().skip(1).any(|a| matches!(a, Value::Str(s) if **s == *held))),
            "get_equipped_item_name" => Value::Str(held.rsplit(':').next().unwrap_or("").into()),
            "is_item_equipped" => Value::bool(!held.is_empty()),
            // The few item tags whose held pose the sweep needs (the mod answers them all).
            "equipped_item_any_tag" => {
                let id = held.rsplit(':').next().unwrap_or("").to_string();
                let tag = |t: &str| match t.rsplit(':').next().unwrap_or(t) {
                    "is_armor" => ["_helmet", "_chestplate", "_leggings", "_boots"].iter().any(|s| id.ends_with(s)),
                    "is_shield" => id == "shield",
                    t => t.strip_suffix("_tier").map(|tier| id.starts_with(&format!("{tier}_"))).unwrap_or(false),
                };
                Value::bool(args.iter().skip(1).any(|a| matches!(a, Value::Str(t) if tag(t))))
            }
            "is_first_person" => Value::bool(std::env::var("TP").is_err()),
            "is_alive" | "is_local_player" | "is_on_ground" => Value::Num(1.0),
            "is_attached" => Value::bool(self.att),
            "health" | "max_health" => Value::Num(20.0),
            "time_stamp" => Value::Num(self.t * 20.0),
            "item_slot_to_bone_name" => Value::Str("rightitem".into()),
            _ => return None,
        })
    }
    fn context(&mut self, name: &str) -> Option<Value> {
        match name {
            "is_first_person" => Some(Value::bool(std::env::var("TP").is_err())),
            "item_slot" => Some(Value::Str("main_hand".into())),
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

fn bounds(it: impl FnOnce(&mut dyn FnMut([f32; 3]))) -> ([f32; 3], [f32; 3]) {
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    it(&mut |p| {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    });
    (lo, hi)
}


/// Holds every `minecraft:` attachable in first person for 1.5 s and prints, per item, how far
/// its nearest vertex is from the fist and how big it is (model px), flagging outliers:
/// `sweep <pack> <subpack>`.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut pack = Pack::load(Path::new(&a[1]), Some(a[2].as_str()));
    for v in ["humanoid", "trident", "shield"] {
        pack.add_file(&format!("models/{v}.json"), &std::fs::read_to_string(format!("../tools/vanilla/models/{v}.json")).unwrap());
    }
    let pack = Arc::new(pack);
    let mut ids: Vec<String> = pack.attachables.keys().filter(|k| k.starts_with("minecraft:")).cloned().collect();
    ids.sort();
    if let Ok(only) = std::env::var("ONLY") { ids.retain(|i| i.contains(&only)); }
    for held in ids {
        // `.player` / `_piglin` attachables are A&S's worn variants, not items one can hold.
        if held.ends_with(".player") || held.ends_with("_piglin") || held.ends_with(".item") {
            println!("skip  {held}: not a held item");
            continue;
        }
        let worn = ["_helmet", "_chestplate", "_leggings", "_boots"].iter().any(|s| held.ends_with(s));
        let mut r = Runner::for_entity(pack.clone(), "minecraft:player").unwrap();
        r.set_var("is_first_person", 1.0);
        let mut item = Runner::new(pack.clone(), pack.attachables[&held].clone());
        let mut g = Game { t: 0.0, held: held.clone(), att: false };
        let (mut pose, mut ipose) = (Default::default(), Default::default());
        for _ in 0..90 {
            g.t += 1.0 / 60.0;
            g.att = true;
            item.eval_setup(r.vars_mut(), &mut g);
            g.att = false;
            pose = r.frame(&mut g, 1.0 / 60.0);
            g.att = true;
            ipose = item.frame(&mut g, 1.0 / 60.0);
            g.att = false;
        }
        let mut hand = None;
        let pdraws = r.render(&mut g);
        for d in &pdraws {
            let Some(geo) = pack.geometries.get(&d.geometry) else { continue };
            if let Some(&i) = geo.by_key.get("rightitem") {
                hand = Some((geo.bone_matrices(&pose)[i], geo.bones[i].pivot));
            }
        }
        let Some((m, pv)) = hand else { println!("{held}: NO HAND"); continue };
        let fist = m.point(pv);
        let mut line = Vec::new();
        let mut parts: Vec<f32> = Vec::new();
        if std::env::var("DBG").is_ok() {
            for d in &pdraws { eprintln!("player draw {} {} tex {:?} hidden {}", d.controller, d.geometry, d.textures, d.hidden.len()); }
        }
        g.att = true;
        // Worn armour in the main hand: the mod runs no attachable; the player's own
        // controllers draw the held piece (`ryfpdk`), in the player's model space.
        // Held pieces the player's own controllers draw (worn armour `ryfpdk`, the elytra,
        // the shield...), in the player's model space; beside them, the attachable's draws
        // (none for worn armour: the mod runs no attachable for it).
        let mut idraws: Vec<(actions_engine::runner::Draw, bool)> =
            pdraws.iter().filter(|d| d.geometry != "geometry.humanoid.custom").map(|d| (d.clone(), true)).collect();
        if !worn {
            idraws.extend(item.render(&mut g).into_iter().map(|d| (d, false)));
        }
        for (d, own) in idraws {
            let ipose = if own { &pose } else { &ipose };
            let Some(ig) = pack.geometries.get(&d.geometry) else { continue };
            // A draw whose only texture is A&S's `transparent` (a bounds helper) shows nothing.
            if !d.named_textures.is_empty() && d.named_textures.iter().all(|(n, t)| n == "transparent" || t.ends_with("transparent")) {
                continue;
            }
            let top = ig.bones.iter().find(|b| b.binding.is_some()).map(|b| b.parent.is_none()).unwrap_or(true);
            let anchor = if top { [pv[0], pv[1] - 24.0, pv[2]] } else { pv };
            let bound = ig.bones.iter().any(|b| b.binding.is_some());
            // NOBIND=root draws a model with no bound bone in the player's model space.
            let base = if own { actions_engine::Mat4::IDENTITY } else if !bound && std::env::var("NOBIND").is_ok() { actions_engine::Mat4::IDENTITY } else { m.mul(&actions_engine::Mat4::translate(anchor)) };
            // Distance from the fist to the nearest face (each face's box), not its nearest
            // corner: a spear or harness held mid-way has no corner near the hand.
            let mut near = f32::MAX;
            let (lo, hi) = bounds(|f| {
                let mut face = |c: [[f32; 3]; 4]| {
                    let q: Vec<[f32; 3]> = c.iter().map(|&p| base.point(p)).collect();
                    let d2: f32 = (0..3)
                        .map(|k| {
                            let (a, b) = q.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[k]), b.max(p[k])));
                            (a - fist[k]).max(fist[k] - b).max(0.0).powi(2)
                        })
                        .sum();
                    near = near.min(d2.sqrt());
                    q.into_iter().for_each(&mut *f);
                };
                ig.mesh(ipose, |b, c, _| if !d.hidden.contains(&ig.bones[b].key) { face(c) });
                ig.texture_meshes(ipose, |_, c, _, _, _| face(c));
            });
            if lo[0] > hi[0] { continue; }
            let size = (0..3).map(|k| hi[k] - lo[k]).fold(0.0f32, f32::max);
            parts.push(near);
            if std::env::var("DBG").is_ok() { eprintln!("item draw {} {} tex {:?}", d.controller, d.geometry, d.textures); }
            line.push(format!("{} near {near:.1} size {size:.1}", d.geometry.trim_start_matches("geometry.oreville_ans.")));
        }
        // The item is held when its nearest part touches the fist (a tall plant's top half is a
        // part of its own, away from the hand).
        let worst = parts.iter().cloned().fold(f32::MAX, f32::min);
        let worst = if worst.is_nan() { 999.0 } else { worst };
        let flag = if line.is_empty() { "EMPTY" } else if worst > 10.0 { "FAR" } else { "ok" };
        println!("{flag:5} {held}: {}", line.join("; "));
    }
}
