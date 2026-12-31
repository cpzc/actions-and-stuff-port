//! Loads the mod's bundles exactly as the mod does and reports what a held item draws:
//! `probe <assets/actions_and_stuff> [item]`.
use actions_engine::{Host, Pack, Pose, Runner, Value};
use std::sync::Arc;

struct Game;
impl Host for Game {
    fn query(&mut self, name: &str, _args: &[Value]) -> Option<Value> {
        Some(match name {
            "is_first_person" => Value::Num(1.0),
            "is_alive" | "is_local_player" | "is_on_ground" => Value::Num(1.0),
            "health" | "max_health" => Value::Num(20.0),
            _ => return None,
        })
    }
    fn context(&mut self, name: &str) -> Option<Value> {
        (name == "is_first_person").then_some(Value::Num(1.0))
    }
    fn random(&mut self) -> f64 {
        0.5
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let root = std::path::Path::new(&a[1]);
    let item = a.get(2).cloned().unwrap_or_else(|| "minecraft:diamond_sword".into());
    let mut pack = Pack::default();
    for i in 0..64 {
        let p = root.join("ans").join(format!("bundle_{i:02}.json"));
        let Ok(t) = std::fs::read_to_string(&p) else { break };
        pack.add_bundle_json(&t);
    }
    println!("geometries {} attachables {}", pack.geometries.len(), pack.attachables.len());
    let Some(def) = pack.attachables.get(&item).cloned() else {
        println!("no attachable for {item}");
        return;
    };
    let pack = Arc::new(pack);
    let mut r = Runner::new(pack.clone(), def);
    let mut g = Game;
    let mut pose = Pose::default();
    for _ in 0..60 {
        pose = r.frame(&mut g, 1.0 / 60.0);
    }
    for d in r.render(&mut g) {
        let n = pack.geometries.get(&d.geometry).map(|geo| {
            let mut n = 0;
            geo.mesh(&pose, |b, _, _| {
                if !d.hidden.contains(&geo.bones[b].key) {
                    n += 1;
                }
            });
            geo.texture_meshes(&pose, |b, corners, uv, short, _| {
                if !d.hidden.contains(&geo.bones[b].key) {
                    println!("    plate {short} uv {uv:?} corners {corners:.2?}");
                    n += 1;
                }
            });
            n
        });
        println!("draw {} {} textures {:?} quads {:?}", d.controller, d.geometry, d.textures, n);
    }
}
