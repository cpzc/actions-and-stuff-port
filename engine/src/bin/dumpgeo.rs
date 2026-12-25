//! Prints a geometry's first faces at rest: `dumpgeo <pack> <subpack> <geometry id> [count]`.
use actions_engine::{Pack, Pose};
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let pack = Pack::load(Path::new(&a[1]), Some(a[2].as_str()));
    let g = &pack.geometries[&a[3]];
    let n: usize = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(8);
    println!("{} {}x{} bones {}", g.id, g.texture_width, g.texture_height, g.bones.len());
    // BONES=1: each bone's parent, pivot, binding and part counts.
    if std::env::var("BONES").is_ok() {
        for (i, b) in g.bones.iter().enumerate() {
            let parent = b.parent.map(|p| g.bones[p].name.as_str()).unwrap_or("-");
            println!("{i} {} parent {parent} pivot {:?} rot {:?} binding {:?} cubes {} meshes {}", b.name, b.pivot, b.rotation, b.binding, b.cubes.len(), b.texture_meshes.len());
        }
    }
    let mut i = 0;
    g.mesh(&Pose::default(), |b, c, uv| {
        if i < n {
            println!("bone {b} corners {c:.2?} uv {uv:.2?}");
        }
        i += 1;
    });
}
