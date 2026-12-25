//! Loads an unpacked Bedrock resource pack: animations, controllers, client
//! entities and attachables, with one subpack laid over the base.

use crate::anim::Animation;
use crate::controller::{entries, scripts, Controller};
use crate::geo::Geometry;
use crate::molang::{Compiler, Program};
use crate::json::Value as Json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A client entity or attachable's description.
#[derive(Clone, Debug)]
pub struct EntityDef {
    pub identifier: String,
    /// Short name to full id (`animation.*` or `controller.animation.*`).
    pub animations: crate::molang::FxMap<String, String>,
    pub initialize: Vec<Arc<Program>>,
    pub pre_animation: Vec<Arc<Program>>,
    pub animate: Vec<(String, Option<Arc<Program>>)>,
    pub scale: Option<Arc<Program>>,
    /// Molang run on the wearer every frame when this attaches to them
    /// (`scripts.parent_setup`: `v.oreville_mainhand_visible = 1; ...`).
    pub parent_setup: Vec<Arc<Program>>,
    pub geometry: crate::molang::FxMap<String, String>,
    /// Short name to texture path (`textures/entity/steve`).
    pub textures: HashMap<String, String>,
    /// Short name to material (`default` -> `entity_alphatest`).
    pub materials: HashMap<String, String>,
    /// Render controller ids, each with its condition (none: always).
    pub render_controllers: Vec<(String, Option<Arc<Program>>)>,
    /// Short name to sound event (`ipeqwq` -> `oreville_ans:cuagqk_2d`).
    pub sound_effects: HashMap<String, String>,
    /// Short name to particle effect (`charging` -> `oreville_ans:gvzgfe`).
    pub particle_effects: HashMap<String, String>,
}

impl EntityDef {
    fn parse(desc: &Json, c: &Compiler) -> Option<EntityDef> {
        let identifier = desc.get("identifier")?.as_str()?.to_string();
        let map = |k: &str| -> HashMap<String, String> {
            desc.get(k)
                .and_then(|v| v.as_object())
                .map(|o| {
                    o.iter()
                        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default()
        };
        let s = desc.get("scripts");
        let get = |k: &str| s.and_then(|s| s.get(k));
        Some(EntityDef {
            identifier,
            animations: map("animations").into_iter().collect(),
            initialize: scripts(get("initialize"), c),
            pre_animation: scripts(get("pre_animation"), c),
            animate: entries(get("animate"), c),
            scale: get("scale").map(|v| crate::controller::program(v, c)),
            parent_setup: scripts(get("parent_setup"), c),
            geometry: map("geometry").into_iter().collect(),
            textures: map("textures"),
            materials: map("materials"),
            render_controllers: entries(desc.get("render_controllers"), c),
            sound_effects: map("sound_effects"),
            particle_effects: map("particle_effects"),
        })
    }
}

#[derive(Default)]
pub struct Pack {
    pub compiler: Compiler,
    /// Animations and controllers that read `q.bone_orientation_trs` (the last frame's
    /// pose): only entities playing one keep a copy of each frame's pose.
    pub trs_users: std::collections::HashSet<String>,
    pub animations: crate::molang::FxMap<String, Arc<Animation>>,
    pub controllers: crate::molang::FxMap<String, Arc<Controller>>,
    pub entities: crate::molang::FxMap<String, Arc<EntityDef>>,
    /// Attachables by item identifier (`minecraft:diamond_sword`).
    pub attachables: crate::molang::FxMap<String, Arc<EntityDef>>,
    /// Geometries by identifier (`geometry.humanoid.custom`).
    pub geometries: crate::molang::FxMap<String, Arc<Geometry>>,
    pub render_controllers: crate::molang::FxMap<String, Arc<crate::render::RenderController>>,
    pub file_errors: Vec<(PathBuf, String)>,
}

fn json_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut items: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    items.sort();
    for p in items {
        if p.is_dir() {
            json_files(&p, out);
        } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
            out.push(p);
        }
    }
}

/// The folders of a pack the engine reads, in the order it reads them.
pub const FOLDERS: [&str; 6] = ["animations", "animation_controllers", "entity", "attachables", "models", "render_controllers"];

impl Pack {
    /// `root` is the unpacked pack; `subpack` a folder name under `root/subpacks`, laid over it.
    pub fn load(root: &Path, subpack: Option<&str>) -> Pack {
        let mut pack = Pack::default();
        let mut roots = vec![root.to_path_buf()];
        if let Some(sp) = subpack {
            roots.push(root.join("subpacks").join(sp));
        }
        for r in &roots {
            for folder in FOLDERS {
                let mut files = Vec::new();
                json_files(&r.join(folder), &mut files);
                for p in files {
                    let rel = p.strip_prefix(r).unwrap_or(&p).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
                    match std::fs::read_to_string(&p) {
                        Ok(text) => pack.add_file(&rel, &text),
                        Err(e) => pack.file_errors.push((p.clone(), e.to_string())),
                    }
                }
            }
        }
        pack
    }

    /// Reads a bundle as `tools/bundle_pack.py` writes it: records of
    /// `@@FILE <relative path> <byte length>\n<bytes>\n`, base pack first, the subpack after.
    pub fn add_bundle(&mut self, bundle: &str) {
        let mut rest = bundle;
        while let Some(at) = rest.find("@@FILE ") {
            rest = &rest[at + 7..];
            let Some(nl) = rest.find('\n') else { break };
            let header = &rest[..nl];
            let Some((path, len)) = header.rsplit_once(' ') else { break };
            let Ok(len) = len.trim().parse::<usize>() else { break };
            let body_start = nl + 1;
            let Some(body) = rest.get(body_start..body_start + len) else {
                self.file_errors.push((PathBuf::from(path), "bundle record cut short".into()));
                break;
            };
            self.add_file(path, body);
            rest = &rest[body_start + len..];
        }
    }

    /// One pack file by its path inside the pack (`animations/player.json`). A later file of the
    /// same id replaces an earlier one, as a subpack overrides its base.
    pub fn add_file(&mut self, rel: &str, text: &str) {
        match crate::json::from_str(text) {
            Ok(j) => self.add_value(rel, &j),
            Err(e) => self.file_errors.push((PathBuf::from(rel), e.to_string())),
        }
    }

    /// Reads one `bundle_NN.json` as `tools/bundle_pack.py` writes it:
    /// `{"files": [[path, json], ...]}`, in order.
    pub fn add_bundle_json(&mut self, text: &str) {
        let j = match crate::json::from_str(text) {
            Ok(j) => j,
            Err(e) => {
                self.file_errors.push((PathBuf::from("bundle"), e.to_string()));
                return;
            }
        };
        for rec in j.get("files").and_then(Json::as_array).into_iter().flatten() {
            if let (Some(path), Some(value)) = (rec.get(&0usize).and_then(Json::as_str), rec.get(&1usize)) {
                self.add_value(path, value);
            }
        }
    }

    /// One parsed pack file by its path inside the pack.
    pub fn add_value(&mut self, rel: &str, j: &Json) {
        let folder = rel.split('/').next().unwrap_or("");
        match folder {
            "animations" => {
                if let Some(Json::Object(m)) = j.get("animations") {
                    for (id, a) in m {
                        if json_mentions(a, "bone_orientation_trs") {
                            self.trs_users.insert(id.clone());
                        }
                        let anim = Animation::parse(id, a, &self.compiler);
                        self.animations.insert(id.clone(), Arc::new(anim));
                    }
                }
            }
            "animation_controllers" => {
                if let Some(Json::Object(m)) = j.get("animation_controllers") {
                    for (id, c) in m {
                        if json_mentions(c, "bone_orientation_trs") {
                            self.trs_users.insert(id.clone());
                        }
                        let ctl = Controller::parse(id, c, &self.compiler);
                        self.controllers.insert(id.clone(), Arc::new(ctl));
                    }
                }
            }
            "entity" => {
                if let Some(desc) = j.get("minecraft:client_entity").and_then(|e| e.get("description")) {
                    if let Some(def) = EntityDef::parse(desc, &self.compiler) {
                        self.entities.insert(def.identifier.clone(), Arc::new(def));
                    }
                }
            }
            "attachables" => {
                if let Some(desc) = j.get("minecraft:attachable").and_then(|e| e.get("description")) {
                    if let Some(def) = EntityDef::parse(desc, &self.compiler) {
                        let def = Arc::new(def);
                        // `"item": {"minecraft:fishing_rod": "q.is_owner_identifier_any('minecraft:player')"}`:
                        // the attachable also draws those items when its condition holds. Held
                        // items here are always the player's, so an entry counts when it has no
                        // condition or asks for a player owner (not one that excludes players).
                        // An attachable named after the item itself still wins.
                        if let Some(items) = desc.get("item").and_then(Json::as_object) {
                            for (item, cond) in items {
                                let cond = cond.as_str().unwrap_or("");
                                let for_player = cond.trim().is_empty() || (cond.contains("minecraft:player") && !cond.trim_start().starts_with('!'));
                                if for_player {
                                    self.attachables.entry(item.clone()).or_insert_with(|| def.clone());
                                }
                            }
                        }
                        self.attachables.insert(def.identifier.clone(), def);
                    }
                }
            }
            "render_controllers" => {
                if let Some(Json::Object(m)) = j.get("render_controllers") {
                    for (id, rc) in m {
                        let r = crate::render::RenderController::parse(id, rc, &self.compiler);
                        self.render_controllers.insert(id.clone(), Arc::new(r));
                    }
                }
            }
            "models" => {
                for g in Geometry::parse_file(j) {
                    self.geometries.insert(g.id.clone(), Arc::new(g));
                }
            }
            _ => {}
        }
    }
}

/// Whether any string (key or value) in `j` contains `needle`.
fn json_mentions(j: &Json, needle: &str) -> bool {
    match j {
        Json::String(s) => s.contains(needle),
        Json::Array(a) => a.iter().any(|x| json_mentions(x, needle)),
        Json::Object(m) => m.iter().any(|(k, v)| k.contains(needle) || json_mentions(v, needle)),
        _ => false,
    }
}

/// Java potion ids (`minecraft:potion_contents`' `potion`, with or without `minecraft:`) as
/// Bedrock's potion aux values, which A&S indexes its held potions' liquid textures with
/// (`v.ggcegi`, render controller `smcxae`; a tipped arrow's aux is this plus 1). Java's `luck`
/// has no Bedrock potion: none.
pub fn bedrock_potion_id(java: &str) -> Option<u8> {
    const IDS: [&str; 47] = [
        "water", "mundane", "long_mundane", "thick", "awkward",
        "night_vision", "long_night_vision", "invisibility", "long_invisibility",
        "leaping", "long_leaping", "strong_leaping", "fire_resistance", "long_fire_resistance",
        "swiftness", "long_swiftness", "strong_swiftness", "slowness", "long_slowness",
        "water_breathing", "long_water_breathing", "healing", "strong_healing", "harming", "strong_harming",
        "poison", "long_poison", "strong_poison", "regeneration", "long_regeneration", "strong_regeneration",
        "strength", "long_strength", "strong_strength", "weakness", "long_weakness", "wither",
        "turtle_master", "long_turtle_master", "strong_turtle_master", "slow_falling", "long_slow_falling",
        "strong_slowness", "wind_charged", "weaving", "oozing", "infested",
    ];
    let id = java.strip_prefix("minecraft:").unwrap_or(java);
    IDS.iter().position(|x| *x == id).map(|i| i as u8)
}
