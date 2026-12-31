//! Runs A&S's client entities (mobs) offline and prints what each draws: `mobcheck <pack>
//! <subpack> [entity id substring]`. For each entity: its draws (controller, geometry, texture,
//! quads, bounds in model px) and the queries it asked that this checker doesn't answer.
//!
//! Env: SPEED=<blocks/s> walks; SECS=<s> run length (default 1.5); STATE=q1,q2 forces queries
//! true; VARIANT=<n>; DUMP=<file.json> writes every drawn quad (model px, texture px, texture)
//! for tools/mob_sheet.py to draw a contact sheet.
//! DIE=1 dies after one second and prints where the body lies; BONES=a,b prints those bones ten
//! times a second with the variables VARS=a,b. YAW, CAM, VY=<n> and AIR=1 set the body's turn, the
//! camera, the vertical speed and being off the ground.
use actions_engine::{Host, Pack, Runner, Value};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

struct Mob {
    t: f64,
    pivots: BTreeMap<String, [f64; 3]>,
}

fn env_num(k: &str) -> f64 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(0.0)
}

impl Host for Mob {
    fn query(&mut self, name: &str, _args: &[Value]) -> Option<Value> {
        let speed = env_num("SPEED");
        Some(match name {
            q if std::env::var("STATE").is_ok_and(|v| v.split(',').any(|x| x == q)) => Value::bool(true),
            // DIE=1: dead from one second on, standing still in the open.
            "is_alive" => Value::bool(std::env::var("DIE").is_err() || self.t < 1.0),
            "death_ticks" if std::env::var("DIE").is_ok() => Value::Num(if self.t < 1.0 { 0.0 } else { ((self.t - 1.0) * 20.0).floor() + 1.0 }),
            "frame_alpha" => Value::Num((self.t * 20.0).fract()),
            "bone_origin" => {
                let p = _args.first().and_then(|a| a.as_str()).and_then(|b| self.pivots.get(&b.to_ascii_lowercase())).copied().unwrap_or([0.0; 3]);
                Value::Vec3([-p[0], 24.0 - p[1], p[2]])
            }
            "life_time" => return None,
            "position" => Value::Num([0.5, 200.0, 6.5][_args.first().map_or(0, |a| a.num() as usize).min(2)]),
            // YAW=<deg> the body's; CAM=<deg> the camera's, looking at the mob.
            "body_y_rotation" => Value::Num(env_num("YAW")),
            "camera_rotation" => Value::Num(if _args.first().is_some_and(|a| a.num() == 1.0) { env_num("CAM") } else { 0.0 }),
            "rotation_to_camera" => Value::Num(if _args.first().is_some_and(|a| a.num() == 1.0) { env_num("CAM") + 180.0 } else { 0.0 }),
            "is_on_ground" => Value::bool(std::env::var("AIR").is_err()),
            "vertical_speed" => Value::Num(env_num("VY")),
            "relative_block_has_any_tag" => Value::bool(_args.get(1).is_some_and(|a| a.num() < 0.0)),
            "health" | "max_health" => Value::Num(20.0),
            "time_stamp" => Value::Num(self.t * 20.0),
            "modified_move_speed" => Value::Num((speed / 4.3).min(1.0)),
            "ground_speed" => Value::Num(speed),
            "modified_distance_moved" | "walk_distance" => Value::Num(speed * self.t),
            "is_moving" => Value::bool(speed > 0.0),
            "variant" | "mark_variant" | "skin_id" => Value::Num(env_num("VARIANT")),
            "model_scale" => Value::Num(1.0),
            "is_baby" => Value::bool(std::env::var("BABY").is_ok()),
            "hurt_time" | "head_x_rotation" | "head_y_rotation" | "target_x_rotation" | "target_y_rotation" => Value::Num(0.0),
            "is_first_person" | "is_local_player" | "is_riding" | "is_sneaking" | "is_sleeping" | "is_in_water" | "is_swimming" | "is_on_fire" | "is_invisible" => Value::Num(0.0),
            "distance_from_camera" => Value::Num(5.0),
            "time_of_day" => Value::Num(0.25),
            _ => return None,
        })
    }
    fn random(&mut self) -> f64 {
        0.5
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut pack = Pack::load(Path::new(&a[1]), Some(a[2].as_str()));
    for v in ["humanoid", "trident"] {
        if let Ok(s) = std::fs::read_to_string(format!("../tools/vanilla/models/{v}.json")) {
            pack.add_file(&format!("models/{v}.json"), &s);
        }
    }
    let pack = Arc::new(pack);
    let filter = a.get(3).cloned().unwrap_or_default();
    let secs = std::env::var("SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(1.5);
    let frames = (secs * 60.0) as usize;
    let mut ids: Vec<&String> = pack.entities.keys().filter(|k| k.contains(filter.as_str())).collect();
    ids.sort();
    let mut all_unknown: BTreeMap<String, u64> = BTreeMap::new();
    let mut dump = String::from("{");
    let mut first_entity = true;
    for id in ids {
        if id == "minecraft:player" && filter.is_empty() {
            continue;
        }
        let mut r = Runner::for_entity(pack.clone(), id).unwrap();
        let mut pivots = BTreeMap::new();
        for geo in r.def().geometry.values().filter_map(|k| pack.geometries.get(k)) {
            for b in &geo.bones {
                pivots.entry(b.key.clone()).or_insert(b.pivot.map(|v| v as f64));
            }
        }
        let mut g = Mob { t: 0.0, pivots };
        let mut pose = Default::default();
        for _ in 0..frames {
            g.t += 1.0 / 60.0;
            pose = r.frame(&mut g, 1.0 / 60.0);
            // BONES=a,b: those bones' posed scale ten times a second, with the variables VARS=a,b.
            // With DIE, also where the drawn body is after the game's own fall (mobs.rs `death_tip`).
            if std::env::var("DIE").is_ok() && g.t > 0.95 && (g.t * 60.0).round() as usize % 6 == 0 {
                let f = ((g.t - 1.0) * 1.6).max(0.0).sqrt().min(1.0) as f32 * if id == "minecraft:spider" { std::f32::consts::PI } else { std::f32::consts::FRAC_PI_2 };
                let (mut lo, mut hi, mut n) = ([f32::MAX; 3], [f32::MIN; 3], 0);
                for d in r.render(&mut g) {
                    let Some(geo) = pack.geometries.get(&d.geometry) else { continue };
                    geo.mesh(&pose, |b, c, _| {
                        if d.hidden.contains(&geo.bones[b].key) {
                            return;
                        }
                        n += 1;
                        for p in c {
                            let y = p[1] + 0.125;
                            let q = [p[0] * f.cos() - y * f.sin(), p[0] * f.sin() + y * f.cos() - 0.125, p[2]];
                            for k in 0..3 {
                                lo[k] = lo[k].min(q[k]);
                                hi[k] = hi[k].max(q[k]);
                            }
                        }
                    });
                }
                println!("   t {:.2} fallen: {n} quads {lo:.1?}..{hi:.1?}", g.t);
            }
            if let Ok(list) = std::env::var("BONES") {
                if (g.t * 60.0).round() as usize % 6 == 0 {
                    for b in list.split(',') {
                        println!("   t {:.2} {b} {:?}", g.t, pose.bones.get(b).map(|t| (t.position, t.rotation, t.scale)));
                        if let Ok(v) = std::env::var("VARS") {
                            println!("      {}", v.split(',').map(|n| format!("{n}={:?}", r.var(n))).collect::<Vec<_>>().join(" "));
                        }
                    }
                }
            }
        }
        let draws = r.render(&mut g);
        let scale = r.def().scale.clone().map(|p| r.eval(&mut g, &p).num()).unwrap_or(1.0);
        println!("== {id}: {} draws, scale {scale:.3}", draws.len());
        if !first_entity {
            dump.push(',');
        }
        first_entity = false;
        let _ = write!(dump, "{:?}:[", id);
        let mut first_draw = true;
        for d in &draws {
            let Some(geo) = pack.geometries.get(&d.geometry) else {
                println!("   {} {} MISSING GEOMETRY", d.controller, d.geometry);
                continue;
            };
            // HAND=1: the right arm's posed pivot and where its hand end (12 px down the arm) lands.
            if std::env::var("HAND").is_ok() {
                if let Some(&b) = geo.by_key.get("rightarm") {
                    let m = geo.bone_matrices(&pose)[b];
                    let p = geo.bones[b].pivot;
                    let at = |v: [f32; 3]| m.point(v);
                    println!("   {} rightarm pivot {:?} -> {:?}, hand {:?}, pose {:?}", d.geometry, p, at(p), at([p[0], p[1] - 12.0, p[2]]), pose.bones.get("rightarm").map(|t| t.rotation));
                }
            }
            let mut n = 0;
            let mut lo = [f32::MAX; 3];
            let mut hi = [f32::MIN; 3];
            let mut quads = String::new();
            geo.mesh(&pose, |b, c, uv| {
                if d.hidden.contains(&geo.bones[b].key) {
                    return;
                }
                n += 1;
                for p in c {
                    for k in 0..3 {
                        lo[k] = lo[k].min(p[k]);
                        hi[k] = hi[k].max(p[k]);
                    }
                }
                if !quads.is_empty() {
                    quads.push(',');
                }
                let _ = write!(quads, "[{:?},{:?}]", c, uv);
            });
            println!(
                "   {} {} tex {:?} quads {n} bounds [{:.1} {:.1} {:.1}]..[{:.1} {:.1} {:.1}] hidden {} overlay {:?}",
                d.controller, d.geometry, d.textures, lo[0], lo[1], lo[2], hi[0], hi[1], hi[2], d.hidden.len(), d.overlay
            );
            if !first_draw {
                dump.push(',');
            }
            first_draw = false;
            let _ = write!(
                dump,
                "{{\"geometry\":{:?},\"texture\":{:?},\"size\":[{},{}],\"quads\":[{}]}}",
                d.geometry,
                d.textures.first().cloned().unwrap_or_default(),
                geo.texture_width,
                geo.texture_height,
                quads
            );
        }
        dump.push(']');
        if !r.unknown_queries.is_empty() {
            let list: Vec<&str> = r.unknown_queries.keys().map(|k| k.as_str()).collect();
            println!("   unknown: {}", list.join(" "));
        }
        for (k, n) in std::mem::take(&mut r.unknown_queries) {
            *all_unknown.entry(k).or_default() += n.min(1);
        }
    }
    dump.push('}');
    if let Ok(f) = std::env::var("DUMP") {
        std::fs::write(f, dump).unwrap();
    }
    let mut v: Vec<_> = all_unknown.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    println!("unknown queries by entity count: {}", v.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", "));
}
