//! Worn 3D armour on a mob, offline: `armorcheck <pack> <subpack> <entity> <attachable>`.
//! Runs the entity and the attachable as the mod does (`mobs.rs` + `draw_worn_piece`) and prints,
//! for each top bone of each piece draw, the bounds of its quads on the wearer next to the bounds
//! of the wearer's bone of the same name. Env as mobcheck (SPEED, SECS, STATE=q1,q2).
use actions_engine::{Host, Mat4, Pack, Runner, Value};
use std::path::Path;
use std::sync::Arc;

struct Mob {
    t: f64,
}

fn env_num(k: &str) -> f64 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(0.0)
}

impl Host for Mob {
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        let speed = env_num("SPEED");
        Some(match name {
            q if std::env::var("STATE").is_ok_and(|v| v.split(',').any(|x| x == q)) => Value::bool(true),
            "is_alive" | "is_on_ground" | "is_attached" => Value::Num(1.0),
            "health" | "max_health" => Value::Num(20.0),
            "time_stamp" => Value::Num(self.t * 20.0),
            "modified_move_speed" => Value::Num((speed / 4.3).min(1.0)),
            "ground_speed" => Value::Num(speed),
            "modified_distance_moved" | "walk_distance" => Value::Num(speed * self.t),
            "is_moving" => Value::bool(speed > 0.0),
            "model_scale" => Value::Num(1.0),
            "is_owner_identifier_any" => Value::bool(args.iter().any(|a| a.as_str() == Some("minecraft:zombie"))),
            _ => Value::Num(0.0),
        })
    }
    fn random(&mut self) -> f64 {
        0.5
    }
}

fn bounds(pts: &[[f32; 3]]) -> String {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for p in pts {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    format!("[{:.1} {:.1} {:.1}]..[{:.1} {:.1} {:.1}] ({} pts)", lo[0], lo[1], lo[2], hi[0], hi[1], hi[2], pts.len())
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let pack = Arc::new(Pack::load(Path::new(&a[1]), Some(a[2].as_str())));
    let mut r = Runner::for_entity(pack.clone(), &a[3]).expect("entity");
    let def = pack.attachables.get(&a[4]).cloned().expect("attachable");
    let mut ar = Runner::new(pack.clone(), def);
    let mut g = Mob { t: 0.0 };
    let secs = std::env::var("SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(1.5);
    let mut pose = Default::default();
    let mut apiece = Default::default();
    for _ in 0..(secs * 60.0) as usize {
        g.t += 1.0 / 60.0;
        pose = r.frame(&mut g, 1.0 / 60.0);
        ar.eval_setup(r.vars_mut(), &mut g);
        apiece = ar.frame(&mut g, 1.0 / 60.0);
    }
    let draws = r.render(&mut g);
    let adraws = ar.render(&mut g);
    let mut apose: actions_engine::Pose = pose.clone();
    for k in ["root", "waist", "body", "head", "rightarm", "leftarm", "rightleg", "leftleg"] {
        if let Some(t) = apose.bones.get_mut(k) {
            t.scale = [1.0; 3];
        }
    }
    apose.bones.retain(|k, _| !k.starts_with("armor_"));
    let pgeo = draws.iter().filter_map(|d| pack.geometries.get(&d.geometry)).find(|g| g.bones.iter().any(|b| b.key == "head")).expect("rig").clone();
    println!("rig {} pose rightarm {:?}", pgeo.id, apose.bones.get("rightarm").map(|t| (t.rotation, t.scale)));
    let pmats = pgeo.bone_matrices(&apose);
    // The wearer's own bones.
    let mut own: std::collections::BTreeMap<String, Vec<[f32; 3]>> = Default::default();
    pgeo.mesh(&apose, |b, c, _| own.entry(pgeo.bones[b].key.clone()).or_default().extend_from_slice(&c));
    let mut polys: Vec<(u8, Vec<[f32; 3]>)> = Vec::new();
    for dr in &adraws {
        let Some(geo) = pack.geometries.get(&dr.geometry) else { continue };
        println!("draw {} {} tex {:?} hidden {:?}", dr.controller, dr.geometry, dr.textures, dr.hidden);
        let tops: Vec<usize> = (0..geo.bones.len()).filter(|&i| geo.bones[i].parent.is_none()).collect();
        for &top in &tops {
            let key = geo.bones[top].key.as_str();
            let Some(&pb) = pgeo.by_key.get(key) else {
                println!("  {key}: wearer has no such bone");
                continue;
            };
            let (pp, ap) = (pgeo.bones[pb].pivot, geo.bones[top].pivot);
            let tf: Mat4 = pmats[pb].mul(&Mat4::translate([pp[0] - ap[0], pp[1] - ap[1], pp[2] - ap[2]]));
            let mut one = apiece.clone();
            for &o in &tops {
                if o != top {
                    one.bones.entry(geo.bones[o].key.clone()).or_default().scale = [0.0; 3];
                }
            }
            let mut pts = Vec::new();
            geo.mesh(&one, |b, c, _| {
                if dr.hidden.contains(&geo.bones[b].key) {
                    return;
                }
                for p in c {
                    pts.push(tf.point(p));
                }
            });
            println!("  {key}: piece {} | wearer {}", bounds(&pts), own.get(key).map_or("-".into(), |v| bounds(v)));
            polys.push((1, pts));
        }
    }
    // POLYS=<file>: every quad as "kind x y z x y z ..." (kind 0 wearer, 1 piece), to draw.
    if let Ok(f) = std::env::var("POLYS") {
        pgeo.mesh(&apose, |_, c, _| polys.push((0, c.to_vec())));
        let mut s = String::new();
        for (k, pts) in &polys {
            for q in pts.chunks(4) {
                s.push_str(&k.to_string());
                for p in q {
                    s.push_str(&format!(" {:.2} {:.2} {:.2}", p[0], p[1], p[2]));
                }
                s.push('\n');
            }
        }
        std::fs::write(f, s).unwrap();
    }
}
