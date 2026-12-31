//! Runs A&S's player for a second in first person, optionally holding an item, and prints
//! what it draws and where (model pixels): `fpcheck <pack> <subpack> [item id]`.
use actions_engine::{Host, Pack, Runner, Value};
use std::path::Path;
use std::sync::Arc;

struct Game {
    t: f64,
    held: String,
    /// USE=<secs>: the right button has been held this long at the end of the run.
    use_secs: f64,
    /// CAST=<secs>: a fishing bobber has been out this long at the end of the run.
    cast_secs: f64,
    /// An attachable is running (`q.is_attached`).
    attached: bool,
}
impl Game {
    fn using(&self) -> f64 {
        (self.use_secs - (FRAMES as f64 / 60.0 - self.t)).max(0.0)
    }
}
const FRAMES: usize = 90;
fn env_num(k: &str) -> f64 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(0.0)
}
impl Host for Game {
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let held = self.held.clone();
        Some(match name {
            "is_item_name_any" => Value::bool(args.iter().skip(1).any(|a| matches!(a, Value::Str(s) if **s == *held))),
            "get_equipped_item_name" => Value::Str(held.rsplit(':').next().unwrap_or("").into()),
            "is_item_equipped" => Value::bool(!held.is_empty()),
            "is_first_person" => Value::bool(std::env::var("TP").is_err()),
            "is_alive" | "is_local_player" => Value::Num(1.0),
            "is_attached" => Value::bool(self.attached),
            // VS=<blocks/s>: in the air with that vertical speed (4 jumping up, -8 falling).
            "is_on_ground" => Value::bool(std::env::var("VS").is_err()),
            "vertical_speed" => Value::Num(env_num("VS")),
            "is_jumping" => Value::bool(env_num("VS") > 0.0),
            // HURT=<ticks left>: Java's hurt_time (10 when hit).
            "hurt_time" => Value::Num(env_num("HURT")),
            // HIT=<secs>: hurt_direction flips to -1 this long before the end.
            "hurt_direction" => Value::Num(if std::env::var("HIT").is_ok() && FRAMES as f64 / 60.0 - self.t < env_num("HIT") { -1.0 } else { 0.0 }),
            "max_health" => Value::Num(20.0),
            "health" => Value::Num(if std::env::var("HIT").is_ok() && FRAMES as f64 / 60.0 - self.t < env_num("HIT") { 17.0 } else { 20.0 }),
            "time_stamp" => Value::Num(self.t * 20.0),
            "item_slot_to_bone_name" => Value::Str("rightitem".into()),
            "get_animation_frame" => {
                if self.held == "minecraft:crossbow" {
                    // As the mod: pulling 1-3 over the 25-tick draw.
                    let u = self.using();
                    Value::Num(if u > 0.0 { 1.0 + (u * 20.0 / (25.0 / 3.0)).floor().min(2.0) } else { 0.0 })
                } else {
                    Value::bool(self.held == "minecraft:fishing_rod" && FRAMES as f64 / 60.0 - self.t < self.cast_secs)
                }
            }
            // A few Bedrock item tags, enough for held armor.
            "equipped_item_any_tag" => Value::bool(args.iter().skip(1).any(|a| match a {
                Value::Str(t) => {
                    let t = t.rsplit(':').next().unwrap_or("");
                    let id = held.rsplit(':').next().unwrap_or("");
                    match t {
                        "is_armor" => ["_helmet", "_chestplate", "_leggings", "_boots"].iter().any(|s| id.ends_with(s)),
                        _ => t.strip_suffix("_tier").is_some_and(|tier| id.starts_with(&format!("{tier}_"))),
                    }
                }
                _ => false,
            })),
            // VEHICLE=boat: what the player rides.
            "is_riding" if std::env::var("VEHICLE").is_ok() => Value::Num(1.0),
            "is_riding_any_entity_of_type" if std::env::var("VEHICLE").is_ok() => {
                let v = format!("minecraft:{}", std::env::var("VEHICLE").unwrap());
                Value::bool(args.iter().any(|a| matches!(a, Value::Str(s) if **s == *v)))
            }
            // STATE=q1,q2: these queries answer true (is_in_water,is_swimming,is_riding,...);
            // RIDEYAW=<deg>: the vehicle's yaw.
            q if std::env::var("STATE").is_ok_and(|v| v.split(',').any(|x| x == q)) => Value::bool(true),
            "ride_body_y_rotation" => Value::Num(env_num("RIDEYAW")),
            // SPEED=<blocks/s>: walking at that speed (sprint is about 5.6); SPRINT=1, SNEAK=1.
            "ground_speed" => Value::Num(env_num("SPEED")),
            "modified_move_speed" => Value::Num((env_num("SPEED") / 4.3).min(1.0)),
            "walk_distance" | "modified_distance_moved" => Value::Num(env_num("SPEED") * self.t),
            "is_sprinting" => Value::bool(std::env::var("SPRINT").is_ok()),
            "is_sneaking" => Value::bool(std::env::var("SNEAK").is_ok()),
            "is_using_item" => Value::bool(self.using() > 0.0),
            "main_hand_item_use_duration" => Value::Num(if self.using() > 0.0 { (72000.0 - self.using() * 20.0).max(1.0) } else { 0.0 }),
            "main_hand_item_max_duration" => Value::Num(if self.using() > 0.0 { 72000.0 } else { 0.0 }),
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

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut pack = Pack::load(Path::new(&a[1]), Some(a[2].as_str()));
    for v in ["humanoid", "trident"] {
        pack.add_file(&format!("models/{v}.json"), &std::fs::read_to_string(format!("../tools/vanilla/models/{v}.json")).unwrap());
    }
    let pack = Arc::new(pack);
    let held = a.get(3).cloned().unwrap_or_default();
    let mut r = Runner::for_entity(pack.clone(), "minecraft:player").unwrap();
    // TP=1 runs the third-person player.
    r.set_var("is_first_person", if std::env::var("TP").is_ok() { 0.0 } else { 1.0 });
    let mut item = pack.attachables.get(&held).cloned().map(|d| Runner::new(pack.clone(), d));
    let use_secs = std::env::var("USE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let cast_secs = std::env::var("CAST").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    // SWING=<secs>: an arm swing started this long before the end (Java swings 6 ticks).
    let swing_at: Option<f64> = std::env::var("SWING").ok().and_then(|v| v.parse().ok()).map(|s: f64| FRAMES as f64 / 60.0 - s);
    let mut g = Game { t: 0.0, held: held.clone(), use_secs, cast_secs, attached: false };
    let (mut pose, mut ipose) = (Default::default(), Default::default());
    for _ in 0..FRAMES {
        g.t += 1.0 / 60.0;
        if let Some(i) = item.as_mut() {
            g.attached = true;
            i.eval_setup(r.vars_mut(), &mut g);
            g.attached = false;
        }
        // TRACE=1 lists the player's animations on the last frame.
        actions_engine::runner::TRACE.store(std::env::var("TRACE").is_ok() && g.t * 60.0 >= FRAMES as f64 - 0.5, std::sync::atomic::Ordering::Relaxed);
        let swing = swing_at.map(|s| (g.t - s) / 0.3).filter(|p| (0.0..1.0).contains(p)).unwrap_or(0.0);
        r.set_var("attack_time", swing);
        r.set_var("variable.attack_time", swing);
        r.set_var("is_holding_right", if g.held.is_empty() { 0.0 } else { 1.0 });
        r.set_var("bob_animation", 1.0);
        pose = r.frame(&mut g, 1.0 / 60.0);
        actions_engine::runner::TRACE.store(false, std::sync::atomic::Ordering::Relaxed);
        // HIT: red flash for half a second after the hit, as the game runs render each frame.
        let since_hit = env_num("HIT") - (FRAMES as f64 / 60.0 - g.t);
        r.hurt = std::env::var("HIT").is_ok() && (0.0..0.5).contains(&since_hit);
        r.render(&mut g);
        if let Some(i) = item.as_mut() {
            g.attached = true;
            actions_engine::runner::TRACE.store(std::env::var("ITRACE").is_ok() && g.t * 60.0 >= FRAMES as f64 - 0.5, std::sync::atomic::Ordering::Relaxed);
            ipose = i.frame(&mut g, 1.0 / 60.0);
            actions_engine::runner::TRACE.store(false, std::sync::atomic::Ordering::Relaxed);
            // The item sits on the right hand's item bone, as the mod places it (a bound bone
            // under a root bone: at the item bone's pivot), for its `q.bone_orientation_trs`.
            if let Some(geo) = pack.geometries.get("geometry.humanoid.custom") {
                if let Some(&k) = geo.by_key.get("rightitem") {
                    let m = geo.bone_matrices(&pose)[k];
                    i.set_entity_root(Some(m.mul(&actions_engine::geo::Mat4::translate(geo.bones[k].pivot))));
                }
            }
            // POTION=<java potion id> (healing, long_swiftness...): the held potion's Bedrock
            // aux in `v.ggcegi` after its scripts, as the mod sets it (A&S reads it from the
            // player, who has it from Bedrock's UI; offline there is no owner to read).
            if let Ok(p) = std::env::var("POTION") {
                let aux = actions_engine::pack::bedrock_potion_id(&p).unwrap_or(0) as f64;
                i.set_var("ggcegi", aux + if held == "minecraft:arrow" { 1.0 } else { 0.0 });
            }
            g.attached = false;
        }
        // FIRED=1: the sounds and particles reached, frame by frame.
        if std::env::var("FIRED").is_ok() {
            for (who, f) in r.take_fired().into_iter().map(|f| ("player", f)).chain(item.as_mut().map(|i| i.take_fired()).unwrap_or_default().into_iter().map(|f| ("item", f))) {
                println!("fired t {:.2} {who} {} {} {:?}", g.t, if f.sound { "sound" } else { "particle" }, f.id, f.locator);
            }
        }
    }
    // TRS=bone,bone: q.bone_orientation_trs of the player's bones on the last frame.
    if let Ok(list) = std::env::var("TRS") {
        for b in list.split(',') {
            println!("trs {b}: {:?}", actions_engine::runner::bone_trs(&pack, r.def(), &pose, b));
        }
    }
    // VARS=prefix,prefix: the player's variables whose names start with one of them.
    // IVARS=prefix,prefix: the held item's variables whose names start with one of them.
    if let (Ok(pre), Some(i)) = (std::env::var("IVARS"), item.as_ref()) {
        for (k, v) in i.vars().iter().filter(|(k, _)| pre.split(',').any(|p| k.starts_with(p))) {
            println!("ivar {k} = {v:?}");
        }
    }
    if let Ok(pre) = std::env::var("VARS") {
        let mut vs: Vec<_> = r.vars().iter().filter(|(k, _)| pre.split(',').any(|p| k.starts_with(p))).collect();
        vs.sort_by(|a, b| a.0.cmp(b.0));
        for (k, v) in vs {
            println!("var {k} = {v:?}");
        }
    }
    let p: &actions_engine::Pose = &pose;
    for (k, t) in &p.bones {
        if t.rotation != [0.0; 3] || t.position != [0.0; 3] || t.scale != [1.0; 3] {
            println!("bone {k}: rot {:.1?} pos {:.1?} scale {:.2?}", t.rotation, t.position, t.scale);
        }
    }
    let ip: &actions_engine::Pose = &ipose;
    for (k, t) in &ip.bones {
        println!("item bone {k}: rot {:.1?} pos {:.1?} scale {:.2?}", t.rotation, t.position, t.scale);
    }
    let mut item_m = None;
    for d in r.render(&mut g) {
        let Some(geo) = pack.geometries.get(&d.geometry) else { continue };
        let (lo, hi) = bounds(|f| geo.mesh(&pose, |b, c, _| if !d.hidden.contains(&geo.bones[b].key) { c.into_iter().for_each(&mut *f) }));
        println!("{} -> {}: bounds {lo:.1?}..{hi:.1?}", d.controller, d.geometry);
        if let Some(&i) = geo.by_key.get("rightitem") {
            item_m = Some(geo.bone_matrices(&pose)[i]);
        }
    }
    // Where is the fist, and where does each binding rule put the mace's grip?
    if let (Some(m), Some(geo)) = (item_m, pack.geometries.get("geometry.humanoid.custom")) {
        let ri = &geo.bones[geo.by_key["rightitem"]];
        let arm = &geo.bones[geo.by_key["rightarm"]];
        println!("rightitem pivot {:?}, fist (item pivot posed) {:.1?}", ri.pivot, m.point(ri.pivot));
        let am = geo.bone_matrices(&pose)[geo.by_key["rightarm"]];
        println!("arm pivot {:?}; arm cube centre at hand end posed {:.1?}", arm.pivot, am.point([6.0, 12.0, 0.0]));
        let fist = m.point(ri.pivot);
        g.attached = true;
        if let Some(i) = item.as_mut() {
            for d in i.render(&mut g) {
                let Some(ig) = pack.geometries.get(&d.geometry) else { continue };
                let Some(bi) = ig.bones.iter().position(|b| b.binding.is_some()) else { continue };
                let top = ig.bones[bi].parent.is_none();
                for (name, anchor) in [("H2 pivot", ri.pivot), ("H3 pivot-24", [ri.pivot[0], ri.pivot[1] - 24.0, ri.pivot[2]])] {
                    let base = m.mul(&actions_engine::Mat4::translate(anchor));
                    if std::env::var("MESHSEARCH").is_ok() {
                        ig.texture_meshes(&ipose, |_, c, _, _, _| {
                            let c = c.map(|q| base.point(q));
                            // corners: TL, BL (handle end), BR, TR (tip end)
                            let d: f32 = (0..3).map(|k| (c[1][k] - fist[k]).powi(2)).sum::<f32>().sqrt();
                            println!("SPRITE {name}: handle corner {:.1?} ({d:.1} px from fist) tip corner {:.1?}", c[1], c[3]);
                        });
                        use actions_engine::Mat4;
                        let mats = ig.bone_matrices(&ipose);
                        for (bi2, b2) in ig.bones.iter().enumerate() {
                            for tm in &b2.texture_meshes {
                                let q = base.mul(&mats[bi2]).mul(&Mat4::translate(tm.position)).mul(&Mat4::euler_zyx(tm.rotation));
                                let (w, h) = (ig.texture_width, ig.texture_height);
                                // Candidate texture-space layouts: (u axis, v axis) as signed unit axes, pivot at
                                // the corner or the centre.
                                let axes: [[f32; 3]; 6] = [[1.,0.,0.],[-1.,0.,0.],[0.,1.,0.],[0.,-1.,0.],[0.,0.,1.],[0.,0.,-1.]];
                                for (ia, a) in axes.iter().enumerate() {
                                    for (ib, bb) in axes.iter().enumerate() {
                                        if ia / 2 == ib / 2 { continue; }
                                        for centre in [0u8, 1, 2, 3, 4] {
                                            let t = |u: f32, v: f32| {
                                                let (u, v) = match centre { 0 => (u, v), 1 => (w - u, v), 2 => (u, h - v), 3 => (w - u, h - v), _ => (u - w / 2.0, v - h / 2.0) };
                                                q.point([a[0] * u + bb[0] * v, a[1] * u + bb[1] * v, a[2] * u + bb[2] * v])
                                            };
                                            // Sword sprite: handle end near texel (2, 14), tip at (15, 1).
                                            let (hd, tp) = (t(2.0, 14.0), t(15.0, 1.0));
                                            let d: f32 = (0..3).map(|k| (hd[k] - fist[k]).powi(2)).sum::<f32>().sqrt();
                                            if a == &[-1.,0.,0.] && bb == &[0.,0.,1.] && centre == 3 {
                                                println!("MESH {name} u{a:?} v{bb:?} origin {centre}: handle {hd:.1?} (fist {d:.1} px) tip {tp:.1?}");
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let (lo, hi) = bounds(|f| {
                        ig.mesh(&ipose, |_, c, _| c.into_iter().map(|q| base.point(q)).for_each(&mut *f));
                        ig.texture_meshes(&ipose, |_, c, _, _, _| c.into_iter().map(|q| base.point(q)).for_each(&mut *f));
                    });
                    let dist: f32 = (0..3).map(|k| (fist[k] - fist[k].clamp(lo[k], hi[k])).powi(2)).sum::<f32>().sqrt();
                    println!("{} bound bone '{}' top-level {top}: {name}: fist-to-model {dist:.1} px, bounds {lo:.1?}..{hi:.1?}", d.geometry, ig.bones[bi].name);
                    if d.geometry == "geometry.trident" {
                        // The trident's tip and butt, in the player model's pixels (+z ahead).
                        let mats = ig.bone_matrices(&ipose);
                        let q = base.mul(&mats[bi]);
                        println!("  trident {name}: tip {:.1?} butt {:.1?}", q.point([0.0, 28.0, 0.0]), q.point([0.0, -3.0, 0.0]));
                    }
                }
            }
        }
    }
    if let (Some(i), Some(m)) = (item.as_mut(), item_m) {
        // CLELCZ=4 shows A&S's crossbow loaded with an arrow (its render controller `qegsat`).
        if let Ok(v) = std::env::var("CLELCZ") {
            i.set_var("clelcz", v.parse::<f64>().unwrap_or(0.0));
        }
        // RAW=1 prints the item in its own model space (no hand transform).
        let m = if std::env::var("RAW").is_ok() { actions_engine::Mat4::IDENTITY } else { m };
        for d in i.render(&mut g) {
            let Some(geo) = pack.geometries.get(&d.geometry) else { continue };
            let (lo, hi) = bounds(|f| {
                geo.mesh(&ipose, |_, c, _| c.into_iter().map(|q| m.point(q)).for_each(&mut *f));
                geo.texture_meshes(&ipose, |_, c, _, _, _| c.into_iter().map(|q| m.point(q)).for_each(&mut *f));
            });
            println!("item {} -> {}: bounds {lo:.1?}..{hi:.1?} (item bone origin {:.1?}) textures {:?}", d.controller, d.geometry, m.point([0.0; 3]), d.textures);
            if std::env::var("TMESH").is_ok() {
                // Each texture mesh: corners tl, bl, br, tr (texture top-left, bottom-left, ...).
                geo.texture_meshes(&ipose, |bi, c, _, tex, _| {
                    let c = c.map(|q| m.point(q));
                    println!("  tmesh {} {tex}: tl {:.1?} bl {:.1?} br {:.1?} tr {:.1?}", geo.bones[bi].name, c[0], c[1], c[2], c[3]);
                });
            }
            if std::env::var("BONES").is_ok() {
                let mut per: std::collections::BTreeMap<usize, ([f32; 3], [f32; 3])> = Default::default();
                geo.mesh(&ipose, |bi, c, _| {
                    let e = per.entry(bi).or_insert(([f32::MAX; 3], [f32::MIN; 3]));
                    for q in c {
                        let p = m.point(q);
                        for k in 0..3 {
                            e.0[k] = e.0[k].min(p[k]);
                            e.1[k] = e.1[k].max(p[k]);
                        }
                    }
                });
                for (bi, (lo, hi)) in per {
                    println!("  bone {}: {lo:.1?}..{hi:.1?}", geo.bones[bi].name);
                }
            }
        }
    }
}
