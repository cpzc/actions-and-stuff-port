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
    /// `scalex`, `scaley` and `scalez` (the wither's).
    pub scale_axes: [Option<Arc<Program>>; 3],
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
    /// Its bones' places at rest (`Pack::rest`), found on the first use.
    rest: std::sync::OnceLock<crate::molang::FxMap<String, [f64; 3]>>,
    /// What each short name in `animations` plays (`Pack::play`), found on the first use.
    plays: std::sync::OnceLock<crate::molang::FxMap<String, Play>>,
}

/// What an entity's short name stands for.
#[derive(Clone, Debug)]
pub enum Play {
    Anim(Arc<Animation>),
    Ctrl(Arc<Controller>),
    /// A full id the pack doesn't have.
    Missing(String),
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
            scale_axes: ["scalex", "scaley", "scalez"].map(|k| get(k).map(|v| crate::controller::program(v, c))),
            parent_setup: scripts(get("parent_setup"), c),
            geometry: map("geometry").into_iter().collect(),
            textures: map("textures"),
            materials: map("materials"),
            render_controllers: entries(desc.get("render_controllers"), c),
            sound_effects: map("sound_effects"),
            particle_effects: map("particle_effects"),
            rest: Default::default(),
            plays: Default::default(),
        })
    }
}

impl Pack {
    /// The attachable that draws `item` for a holder other than the player (`owner` as Bedrock
    /// names it): one whose condition names this holder, else the item's own.
    pub fn attachable_of(&self, item: &str, owner: &str) -> Option<Arc<EntityDef>> {
        let item = bedrock_item(item);
        let short = owner.trim_start_matches("minecraft:");
        let fits = |cond: &str| {
            let named = cond.split('\'').skip(1).step_by(2).any(|n| n.trim_start_matches("minecraft:") == short);
            named != cond.starts_with('!')
        };
        let own = self.attachables_for.iter().find(|(i, c, _)| i == item && fits(c)).map(|(_, _, d)| d.clone());
        own.or_else(|| self.attachables.get(item).or_else(|| self.attachables.get(&format!("{item}.item"))).cloned())
    }

    /// The animation or controller `def` calls `short`.
    pub fn play<'a>(&self, def: &'a EntityDef, short: &str) -> Option<&'a Play> {
        let all = def.plays.get_or_init(|| {
            def.animations
                .iter()
                .map(|(short, full)| {
                    let play = match (self.animations.get(full), self.controllers.get(full)) {
                        (Some(a), _) => Play::Anim(a.clone()),
                        (None, Some(c)) => Play::Ctrl(c.clone()),
                        _ => Play::Missing(full.clone()),
                    };
                    (short.clone(), play)
                })
                .collect()
        });
        all.get(short)
    }

    /// What `this` holds in a position script before any animation moves the bone: its pivot from
    /// its parent's, x as in the model file; a bone without a parent counts y from 24 px up. (A&S
    /// adds 24 back for its roots, and 2 for an eyebrow 2 px left of its parent.)
    pub fn rest(&self, def: &EntityDef, bone: &str) -> [f64; 3] {
        let all = def.rest.get_or_init(|| {
            let mut keys: Vec<&String> = def.geometry.keys().collect();
            keys.sort_by_key(|k| (k.as_str() != "default", k.as_str()));
            let mut out = crate::molang::FxMap::default();
            for g in keys.into_iter().filter_map(|k| self.geometries.get(&def.geometry[k])) {
                for b in &g.bones {
                    let from = b.parent.map_or([0.0, 24.0, 0.0], |p| g.bones[p].pivot);
                    let d = [0, 1, 2].map(|i| (b.pivot[i] - from[i]) as f64);
                    out.entry(b.key.clone()).or_insert([-d[0], d[1], d[2]]);
                }
            }
            out
        });
        all.get(bone).copied().unwrap_or_default()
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
    /// Attachables that draw an item for certain holders only: item, condition, attachable.
    pub attachables_for: Vec<(String, String, Arc<EntityDef>)>,
    /// Geometries by identifier (`geometry.humanoid.custom`).
    pub geometries: crate::molang::FxMap<String, Arc<Geometry>>,
    pub render_controllers: crate::molang::FxMap<String, Arc<crate::render::RenderController>>,
    /// Particle effects by identifier (`oreville_ans:uutgiw`).
    pub particles: crate::molang::FxMap<String, Arc<crate::particle::ParticleDef>>,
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
pub const FOLDERS: [&str; 7] = ["animations", "animation_controllers", "entity", "attachables", "models", "render_controllers", "particles"];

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
                                if !cond.trim().is_empty() {
                                    self.attachables_for.retain(|(i, _, d)| i != item || d.identifier != def.identifier);
                                    self.attachables_for.push((item.clone(), cond.trim().to_string(), def.clone()));
                                }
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
            "particles" => {
                if let Some(def) = crate::particle::ParticleDef::parse(j, &self.compiler) {
                    self.particles.insert(def.id.clone(), Arc::new(def));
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

/// The dyes in the order of Bedrock's bed colours (a banner's run the other way).
const DYES: [&str; 16] = [
    "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray", "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "black",
];

/// A bed's or banner's colour and whether it is a banner: Bedrock has one item for all colours.
fn dyed_item(java: &str) -> Option<(usize, bool)> {
    let id = java.strip_prefix("minecraft:")?;
    let (dye, banner) = id.strip_suffix("_banner").map(|d| (d, true)).or_else(|| id.strip_suffix("_bed").map(|d| (d, false)))?;
    Some((DYES.iter().position(|d| *d == dye)?, banner))
}

/// The number Bedrock tells a bed's or banner's colour by (A&S's `v.ggcegi`).
pub fn bedrock_dye(java: &str) -> Option<u8> {
    dyed_item(java).map(|(i, banner)| if banner { 15 - i } else { i } as u8)
}

/// Bedrock's name for a Java item, where it differs. Some names mean another item there:
/// Bedrock's `stone_stairs` are cobblestone, its `snow` is the block.
pub fn bedrock_item(java: &str) -> &str {
    let Some(id) = java.strip_prefix("minecraft:") else { return java };
    match id {
        "bricks" => "minecraft:brick_block",
        "cobblestone_stairs" => "minecraft:stone_stairs",
        "stone_stairs" => "minecraft:normal_stone_stairs",
        "stone_slab" => "minecraft:normal_stone_slab",
        "cobweb" => "minecraft:web",
        "dead_bush" => "minecraft:deadbush",
        "dirt_path" => "minecraft:grass_path",
        "end_stone_bricks" => "minecraft:end_bricks",
        "end_stone_brick_stairs" => "minecraft:end_brick_stairs",
        "flowering_azalea_leaves" => "minecraft:azalea_leaves_flowered",
        "frogspawn" => "minecraft:frog_spawn",
        "jack_o_lantern" => "minecraft:lit_pumpkin",
        "light" => "minecraft:light_block_15",
        "light_gray_glazed_terracotta" => "minecraft:silver_glazed_terracotta",
        "lily_pad" => "minecraft:waterlily",
        "magma_block" => "minecraft:magma",
        "melon" => "minecraft:melon_block",
        "nether_brick" => "minecraft:netherbrick",
        "nether_bricks" => "minecraft:nether_brick",
        "red_nether_bricks" => "minecraft:red_nether_brick",
        "nether_quartz_ore" => "minecraft:quartz_ore",
        "note_block" => "minecraft:noteblock",
        "oak_button" => "minecraft:wooden_button",
        "oak_door" => "minecraft:wooden_door",
        "oak_fence_gate" => "minecraft:fence_gate",
        "oak_pressure_plate" => "minecraft:wooden_pressure_plate",
        "oak_trapdoor" => "minecraft:trapdoor",
        "powered_rail" => "minecraft:golden_rail",
        "prismarine_brick_stairs" => "minecraft:prismarine_bricks_stairs",
        "rooted_dirt" => "minecraft:dirt_with_roots",
        "shulker_box" => "minecraft:undyed_shulker_box",
        "slime_block" => "minecraft:slime",
        "small_dripleaf" => "minecraft:small_dripleaf_block",
        "snow" => "minecraft:snow_layer",
        "snow_block" => "minecraft:snow",
        "spawner" => "minecraft:mob_spawner",
        "stonecutter" => "minecraft:stonecutter_block",
        "terracotta" => "minecraft:hardened_clay",
        "waxed_copper_block" => "minecraft:waxed_copper",
        "item_frame" => "minecraft:frame",
        "glow_item_frame" => "minecraft:glow_frame",
        "map" => "minecraft:empty_map",
        "spectral_arrow" | "tipped_arrow" => "minecraft:arrow",
        "zombified_piglin_spawn_egg" => "minecraft:zombie_pigman_spawn_egg",
        _ => match dyed_item(java) {
            Some((_, true)) => "minecraft:banner",
            Some((_, false)) => "minecraft:bed",
            None => java,
        },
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_items_by_their_bedrock_names() {
        assert_eq!(bedrock_item("minecraft:stone_stairs"), "minecraft:normal_stone_stairs");
        assert_eq!(bedrock_item("minecraft:cobblestone_stairs"), "minecraft:stone_stairs");
        assert_eq!(bedrock_item("minecraft:light_gray_bed"), "minecraft:bed");
        assert_eq!(bedrock_item("minecraft:straw_bed"), "minecraft:straw_bed");
        assert_eq!(bedrock_item("other:map"), "other:map");
        assert_eq!([bedrock_dye("minecraft:white_bed"), bedrock_dye("minecraft:white_banner"), bedrock_dye("minecraft:red_banner"), bedrock_dye("minecraft:apple")], [Some(0), Some(15), Some(1), None]);
    }

    #[test]
    fn a_holder_gets_its_own_attachable() {
        let def = |id: &str| {
            let desc = format!(r#"{{"identifier": "{id}"}}"#);
            Arc::new(EntityDef::parse(&crate::json::from_str(&desc).unwrap(), &Compiler::default()).unwrap())
        };
        let mut p = Pack::default();
        p.attachables.insert("minecraft:fishing_rod".into(), def("players"));
        p.attachables_for.push(("minecraft:fishing_rod".into(), "!q.is_owner_identifier_any('minecraft:player','minecraft:villager_v2')".into(), def("others")));
        assert_eq!(p.attachable_of("minecraft:fishing_rod", "minecraft:drowned").unwrap().identifier, "others");
        assert_eq!(p.attachable_of("minecraft:fishing_rod", "minecraft:villager_v2").unwrap().identifier, "players");
        assert!(p.attachable_of("minecraft:stick", "minecraft:drowned").is_none());
    }
}
