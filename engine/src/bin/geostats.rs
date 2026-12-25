//! Loads every geometry in an unpacked pack and reports counts and parse errors.
use actions_engine::{Pack, Pose};
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = args.get(1).map(String::as_str).unwrap_or("../pack-extracted");
    let sub = args.get(2).map(String::as_str);
    let t = std::time::Instant::now();
    let mut pack = Pack::load(Path::new(root), sub);
    if let Some(bundles) = args.get(3) {
        // Compare with the mod's bundles: load them instead.
        pack = Pack::default();
        let mut names: Vec<_> = std::fs::read_dir(bundles).unwrap().flatten().map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("bundle_"))).collect();
        names.sort();
        for n in names {
            pack.add_bundle_json(&std::fs::read_to_string(n).unwrap());
        }
        println!("from bundles: {} animations, {} controllers, {} entities, {} attachables",
            pack.animations.len(), pack.controllers.len(), pack.entities.len(), pack.attachables.len());
    }
    println!("loaded in {:?}: {} geometries, {} file errors", t.elapsed(), pack.geometries.len(), pack.file_errors.len());
    for (p, e) in pack.file_errors.iter().take(5) {
        println!("  {}: {e}", p.display());
    }
    let (mut bones, mut quads) = (0usize, 0usize);
    let mut missing_parent = 0;
    for g in pack.geometries.values() {
        bones += g.bones.len();
        g.mesh(&Pose::default(), |_, _, _| quads += 1);
        missing_parent += g.bones.iter().filter(|b| b.parent.is_none()).count();
    }
    println!("{bones} bones ({missing_parent} roots), {quads} quads at rest");
    for id in ["geometry.humanoid.custom", "geometry.oreville_ans.hbonkyy"] {
        if let Some(g) = pack.geometries.get(id) {
            let mut n = 0;
            g.mesh(&Pose::default(), |_, _, _| n += 1);
            println!("{id}: {} bones, {n} quads, texture {}x{}", g.bones.len(), g.texture_width, g.texture_height);
        } else {
            println!("{id}: not in the pack (vanilla's)");
        }
    }
}
