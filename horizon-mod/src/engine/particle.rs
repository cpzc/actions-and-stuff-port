//! Bedrock particle effects (`particles/*.json`): emitters and their particles, simulated
//! frame by frame from the pack's own definitions. The game supplies block shapes and light
//! (`World`) and draws the quads `System::quads` returns.

use crate::anim::{comp, Comp};
use crate::json::Value as Json;
use crate::molang::{sym, Compiler, Env, Host, Program, Sym, Value, Vars};
use crate::pack::Pack;
use std::collections::HashMap;
use std::sync::Arc;

type C3 = [Comp; 3];

/// How a particle's texels meet the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Blend {
    /// Alpha-tested, solid (`particles_alpha`, `particles_opaque`).
    Solid,
    Blend,
    Add,
    /// Never drawn (a material that writes no colour).
    Hidden,
}

#[derive(Clone, Debug)]
enum Rate {
    Instant(Comp),
    Steady(Comp, Comp),
    Manual,
}

#[derive(Clone, Debug)]
enum Life {
    Once(Comp),
    Looping(Comp, Comp),
    /// Activation, expiration.
    Expr(Comp, Comp),
}

#[derive(Clone, Debug)]
enum Shape {
    Point,
    Sphere(Comp),
    Box(C3),
    Disc(Comp, C3),
}

#[derive(Clone, Debug)]
enum Dir {
    Out,
    In,
    Vec(C3),
}

#[derive(Clone, Debug)]
enum Speed {
    Scalar(Comp),
    Vec(C3),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Facing {
    RotateXyz,
    RotateY,
    LookatXyz,
    LookatY,
    LookatDirection,
    DirectionX,
    DirectionY,
    DirectionZ,
    EmitterXy,
    EmitterXz,
    EmitterYz,
}

#[derive(Clone, Debug)]
enum Tint {
    Comps([Comp; 4]),
    /// Interpolant, then stops sorted by position.
    Gradient(Comp, Vec<(f64, [Comp; 4])>),
}

#[derive(Clone, Debug)]
enum Uv {
    Full,
    Static { tex: [f64; 2], uv: [Comp; 2], size: [Comp; 2] },
    Flip { tex: [f64; 2], base: [Comp; 2], size: [Comp; 2], step: [Comp; 2], fps: Comp, max: Comp, stretch: bool, looped: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CurveKind {
    Linear,
    Bezier,
    CatmullRom,
    Chain,
}

#[derive(Clone, Debug)]
struct Curve {
    /// The variable it fills (`uyupem`).
    var: Sym,
    kind: CurveKind,
    input: Comp,
    range: Comp,
    nodes: Vec<Comp>,
    /// `bezier_chain`: time, left value, right value, left slope, right slope.
    chain: Vec<(f64, [Comp; 4])>,
}

#[derive(Clone, Debug, Default)]
struct Event {
    sequence: Vec<Event>,
    randomize: Vec<(f64, Event)>,
    expression: Option<Arc<Program>>,
    particle: Option<ChildEffect>,
    sound: Option<String>,
}

#[derive(Clone, Debug)]
struct ChildEffect {
    effect: String,
    /// `particle` and `particle_with_velocity` make one particle; `emitter` and
    /// `emitter_bound` start an emitter.
    single: bool,
    bound: bool,
    with_velocity: bool,
    pre: Option<Arc<Program>>,
}

#[derive(Clone, Debug)]
struct Collision {
    enabled: Comp,
    radius: Comp,
    restitution: Comp,
    drag: Comp,
    expire: bool,
    events: Vec<(String, f64)>,
}

#[derive(Clone, Debug)]
pub struct ParticleDef {
    pub id: String,
    /// Texture path without extension, lowercase (`textures/particle/dust`).
    pub texture: String,
    pub blend: Blend,
    curves: Vec<Curve>,
    events: HashMap<String, Event>,
    init: Option<Arc<Program>>,
    update: Option<Arc<Program>>,
    local_pos: bool,
    local_rot: bool,
    local_vel: bool,
    rate: Rate,
    life: Life,
    on_create: Vec<String>,
    on_expire: Vec<String>,
    timeline: Vec<(f64, Vec<String>)>,
    shape: Shape,
    offset: C3,
    dir: Dir,
    surface: bool,
    speed: Speed,
    spin: Comp,
    spin_rate: Comp,
    max_life: Comp,
    expire: Option<Comp>,
    p_create: Vec<String>,
    p_expire: Vec<String>,
    p_timeline: Vec<(f64, Vec<String>)>,
    p_update: Vec<Arc<Program>>,
    accel: C3,
    drag: Comp,
    rot_accel: Comp,
    rot_drag: Comp,
    parametric: Option<(Option<C3>, Option<C3>, Option<Comp>)>,
    collision: Option<Collision>,
    kill: Option<[f64; 4]>,
    in_blocks: Vec<String>,
    not_in_blocks: Vec<String>,
    /// The variables its scripts mention: all an emitter needs of its owner's.
    pub mentions: Vec<String>,
    /// Which of a particle's own variables (`OWN`) they mention: the others are never set.
    own: [bool; OWN.len()],
    /// Draws anything at all (it has a billboard).
    billboard: bool,
    size: [Comp; 2],
    facing: Facing,
    custom_dir: Option<C3>,
    min_speed: f64,
    uv: Uv,
    lit: bool,
    tint: Option<Tint>,
}

fn c0(n: f64) -> Comp {
    Comp::Const(n)
}

fn get(j: Option<&Json>, k: &str, c: &Compiler, default: f64) -> Comp {
    j.and_then(|j| j.get(k)).map(|v| comp(v, c)).unwrap_or(c0(default))
}

fn vec3(j: Option<&Json>, c: &Compiler) -> Option<C3> {
    match j? {
        Json::Array(a) => {
            let at = |i: usize| a.get(i).map(|v| comp(v, c)).unwrap_or(c0(0.0));
            Some([at(0), at(1), at(2)])
        }
        Json::String(s) => match s.as_str() {
            "x" => Some([c0(1.0), c0(0.0), c0(0.0)]),
            "y" => Some([c0(0.0), c0(1.0), c0(0.0)]),
            "z" => Some([c0(0.0), c0(0.0), c0(1.0)]),
            _ => None,
        },
        _ => None,
    }
}

fn vec2(j: Option<&Json>, c: &Compiler, d: f64) -> [Comp; 2] {
    match j {
        Some(Json::Array(a)) => {
            let at = |i: usize| a.get(i).map(|v| comp(v, c)).unwrap_or(c0(d));
            [at(0), at(1)]
        }
        _ => [c0(d), c0(d)],
    }
}

/// `#AARRGGBB` / `#RRGGBB`, or a list of 3 or 4 components.
fn color(j: &Json, c: &Compiler) -> Option<[Comp; 4]> {
    match j {
        Json::String(s) => {
            let h = s.trim_start_matches('#');
            let n = u32::from_str_radix(h, 16).ok()?;
            let a = if h.len() > 6 { (n >> 24) & 255 } else { 255 };
            let f = |v: u32| c0(v as f64 / 255.0);
            Some([f((n >> 16) & 255), f((n >> 8) & 255), f(n & 255), f(a)])
        }
        Json::Array(a) => {
            let at = |i: usize| a.get(i).map(|v| comp(v, c)).unwrap_or(c0(1.0));
            Some([at(0), at(1), at(2), at(3)])
        }
        _ => None,
    }
}

fn names(j: Option<&Json>) -> Vec<String> {
    match j {
        Some(Json::String(s)) => vec![s.clone()],
        Some(Json::Array(a)) => a.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        _ => Vec::new(),
    }
}

fn timeline(j: Option<&Json>) -> Vec<(f64, Vec<String>)> {
    let mut out: Vec<(f64, Vec<String>)> = j
        .and_then(Json::as_object)
        .map(|m| m.iter().filter_map(|(k, v)| Some((k.trim().parse().ok()?, names(Some(v))))).collect())
        .unwrap_or_default();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

fn script(j: Option<&Json>, c: &Compiler) -> Option<Arc<Program>> {
    match j? {
        Json::String(s) if !s.trim().is_empty() => Some(c.compile(s)),
        _ => None,
    }
}

impl Event {
    fn parse(j: &Json, c: &Compiler) -> Event {
        let list = |k: &str| j.get(k).and_then(Json::as_array).cloned().unwrap_or_default();
        Event {
            sequence: list("sequence").iter().map(|e| Event::parse(e, c)).collect(),
            randomize: list("randomize")
                .iter()
                .map(|e| (e.get("weight").and_then(Json::as_f64).unwrap_or(1.0), Event::parse(e, c)))
                .collect(),
            expression: script(j.get("expression"), c),
            particle: j.get("particle_effect").and_then(|p| {
                let ty = p.get("type").and_then(Json::as_str).unwrap_or("emitter");
                Some(ChildEffect {
                    effect: p.get("effect")?.as_str()?.to_string(),
                    single: ty.starts_with("particle"),
                    bound: ty == "emitter_bound",
                    with_velocity: ty == "particle_with_velocity",
                    pre: script(p.get("pre_effect_expression"), c),
                })
            }),
            sound: j.get("sound_effect").and_then(|s| s.get("event_name")).and_then(Json::as_str).map(String::from),
        }
    }
}

impl Curve {
    fn parse(name: &str, j: &Json, c: &Compiler) -> Curve {
        let lower = name.to_ascii_lowercase();
        let var = lower.split_once('.').map(|(_, v)| v.to_string()).unwrap_or(lower);
        let kind = match j.get("type").and_then(Json::as_str).unwrap_or("linear") {
            "bezier" => CurveKind::Bezier,
            "catmull_rom" => CurveKind::CatmullRom,
            "bezier_chain" => CurveKind::Chain,
            _ => CurveKind::Linear,
        };
        let mut chain = Vec::new();
        if let Some(Json::Object(m)) = j.get("nodes") {
            for (t, n) in m {
                let Ok(t) = t.trim().parse::<f64>() else { continue };
                let pick = |side: &str, k: &str| n.get(side).or_else(|| n.get(k)).map(|v| comp(v, c)).unwrap_or(c0(0.0));
                chain.push((
                    t,
                    [
                        pick("left_value", "value"),
                        pick("right_value", "value"),
                        pick("left_slope", "slope"),
                        pick("right_slope", "slope"),
                    ],
                ));
            }
            chain.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        Curve {
            var: sym(&var),
            kind,
            input: get(Some(j), "input", c, 0.0),
            range: get(Some(j), "horizontal_range", c, 1.0),
            nodes: j.get("nodes").and_then(Json::as_array).map(|a| a.iter().map(|v| comp(v, c)).collect()).unwrap_or_default(),
            chain,
        }
    }
}

impl ParticleDef {
    pub fn parse(j: &Json, c: &Compiler) -> Option<ParticleDef> {
        let p = j.get("particle_effect")?;
        let d = p.get("description")?;
        let id = d.get("identifier")?.as_str()?.to_string();
        let basic = d.get("basic_render_parameters");
        let material = basic.and_then(|b| b.get("material")).and_then(Json::as_str).unwrap_or("particles_alpha");
        let texture = basic.and_then(|b| b.get("texture")).and_then(Json::as_str).unwrap_or("").to_ascii_lowercase();
        let comps = p.get("components");
        let k = |name: &str| comps.and_then(|c| c.get(format!("minecraft:{name}").as_str()));
        let life = if let Some(l) = k("emitter_lifetime_once") {
            Life::Once(get(Some(l), "active_time", c, 10.0))
        } else if let Some(l) = k("emitter_lifetime_looping") {
            Life::Looping(get(Some(l), "active_time", c, 10.0), get(Some(l), "sleep_time", c, 0.0))
        } else if let Some(l) = k("emitter_lifetime_expression") {
            Life::Expr(get(Some(l), "activation_expression", c, 1.0), get(Some(l), "expiration_expression", c, 0.0))
        } else {
            Life::Once(c0(10.0))
        };
        let rate = if let Some(r) = k("emitter_rate_instant") {
            Rate::Instant(get(Some(r), "num_particles", c, 10.0))
        } else if let Some(r) = k("emitter_rate_steady") {
            Rate::Steady(get(Some(r), "spawn_rate", c, 1.0), get(Some(r), "max_particles", c, 50.0))
        } else {
            Rate::Manual
        };
        let shapes = ["point", "sphere", "box", "disc", "custom", "entity_aabb"];
        let (sname, s) = shapes
            .iter()
            .find_map(|n| k(&format!("emitter_shape_{n}")).map(|v| (*n, Some(v))))
            .unwrap_or(("point", None));
        let shape = match sname {
            "sphere" => Shape::Sphere(get(s, "radius", c, 1.0)),
            "box" => Shape::Box(vec3(s.and_then(|s| s.get("half_dimensions")), c).unwrap_or([c0(0.0), c0(0.0), c0(0.0)])),
            "disc" => Shape::Disc(
                get(s, "radius", c, 1.0),
                vec3(s.and_then(|s| s.get("plane_normal")), c).unwrap_or([c0(0.0), c0(1.0), c0(0.0)]),
            ),
            _ => Shape::Point,
        };
        let zero = || [c0(0.0), c0(0.0), c0(0.0)];
        let dir = match s.and_then(|s| s.get("direction")) {
            Some(Json::String(d)) if d == "inwards" => Dir::In,
            Some(a @ Json::Array(_)) => Dir::Vec(vec3(Some(a), c).unwrap_or_else(zero)),
            _ => Dir::Out,
        };
        let speed = match k("particle_initial_speed") {
            Some(a @ Json::Array(_)) => Speed::Vec(vec3(Some(a), c).unwrap_or_else(zero)),
            Some(v) => Speed::Scalar(comp(v, c)),
            None => Speed::Scalar(c0(0.0)),
        };
        let dynamic = k("particle_motion_dynamic");
        let bill = k("particle_appearance_billboard");
        let uvj = bill.and_then(|b| b.get("uv"));
        let tex = [
            uvj.and_then(|u| u.get("texture_width")).and_then(Json::as_f64).unwrap_or(1.0).max(1e-6),
            uvj.and_then(|u| u.get("texture_height")).and_then(Json::as_f64).unwrap_or(1.0).max(1e-6),
        ];
        let uv = match uvj {
            None => Uv::Full,
            Some(u) => match u.get("flipbook") {
                Some(f) => Uv::Flip {
                    tex,
                    base: vec2(f.get("base_UV"), c, 0.0),
                    size: vec2(f.get("size_UV"), c, 0.0),
                    step: vec2(f.get("step_UV"), c, 0.0),
                    fps: get(Some(f), "frames_per_second", c, 1.0),
                    max: get(Some(f), "max_frame", c, 1.0),
                    stretch: f.get("stretch_to_lifetime").and_then(Json::as_bool).unwrap_or(false),
                    looped: f.get("loop").and_then(Json::as_bool).unwrap_or(false),
                },
                None => Uv::Static { tex, uv: vec2(u.get("uv"), c, 0.0), size: vec2(u.get("uv_size"), c, 1.0) },
            },
        };
        let facing = match bill.and_then(|b| b.get("facing_camera_mode")).and_then(Json::as_str).unwrap_or("rotate_xyz") {
            "rotate_y" => Facing::RotateY,
            "lookat_xyz" => Facing::LookatXyz,
            "lookat_y" => Facing::LookatY,
            "lookat_direction" => Facing::LookatDirection,
            "direction_x" => Facing::DirectionX,
            "direction_y" => Facing::DirectionY,
            "direction_z" => Facing::DirectionZ,
            "emitter_transform_xy" => Facing::EmitterXy,
            "emitter_transform_xz" => Facing::EmitterXz,
            "emitter_transform_yz" => Facing::EmitterYz,
            _ => Facing::RotateXyz,
        };
        let dj = bill.and_then(|b| b.get("direction"));
        let custom = dj.and_then(|d| d.get("mode")).and_then(Json::as_str) == Some("custom");
        let tint = k("particle_appearance_tinting").and_then(|t| t.get("color")).and_then(|t| match t {
            Json::Object(_) => {
                let mut stops: Vec<(f64, [Comp; 4])> = match t.get("gradient")? {
                    Json::Object(m) => m.iter().filter_map(|(at, v)| Some((at.trim().parse().ok()?, color(v, c)?))).collect(),
                    Json::Array(a) => {
                        let n = (a.len().max(2) - 1) as f64;
                        a.iter().enumerate().filter_map(|(i, v)| Some((i as f64 / n, color(v, c)?))).collect()
                    }
                    _ => return None,
                };
                stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                Some(Tint::Gradient(get(Some(t), "interpolant", c, 0.0), stops))
            }
            v => Some(Tint::Comps(color(v, c)?)),
        });
        let local = |f: &str| k("emitter_local_space").and_then(|l| l.get(f)).and_then(Json::as_bool).unwrap_or(false);
        let ev = k("emitter_lifetime_events");
        let pev = k("particle_lifetime_events");
        let blocks = |n: &str| names(k(n)).into_iter().map(|s| s.to_ascii_lowercase()).collect::<Vec<_>>();
        let spin = k("particle_initial_spin");
        let pl = k("particle_lifetime_expression");
        let mut mentions = Vec::new();
        strings(p, &mut |s| crate::anim::mentioned(s, &mut mentions));
        Some(ParticleDef {
            id,
            texture: if texture.is_empty() { texture } else { texture.trim_end_matches(".png").to_string() },
            blend: match material {
                "particles_blend" => Blend::Blend,
                "particles_add" => Blend::Add,
                "particles_alpha" | "particles_opaque" => Blend::Solid,
                m => pack_material(m),
            },
            curves: p
                .get("curves")
                .and_then(Json::as_object)
                .map(|m| m.iter().map(|(n, v)| Curve::parse(n, v, c)).collect())
                .unwrap_or_default(),
            events: p
                .get("events")
                .and_then(Json::as_object)
                .map(|m| m.iter().map(|(n, v)| (n.clone(), Event::parse(v, c))).collect())
                .unwrap_or_default(),
            init: script(k("emitter_initialization").and_then(|i| i.get("creation_expression")), c),
            update: script(k("emitter_initialization").and_then(|i| i.get("per_update_expression")), c),
            local_pos: local("position"),
            local_rot: local("position") && local("rotation"),
            local_vel: local("velocity"),
            rate,
            life,
            on_create: names(ev.and_then(|e| e.get("creation_event"))),
            on_expire: names(ev.and_then(|e| e.get("expiration_event"))),
            timeline: timeline(ev.and_then(|e| e.get("timeline"))),
            shape,
            offset: vec3(s.and_then(|s| s.get("offset")), c).unwrap_or_else(zero),
            dir,
            surface: s.and_then(|s| s.get("surface_only")).and_then(Json::as_bool).unwrap_or(false),
            speed,
            spin: get(spin, "rotation", c, 0.0),
            spin_rate: get(spin, "rotation_rate", c, 0.0),
            // With neither a length nor an end (the pack's blanked effects) a particle is gone
            // at once: living on, each would keep its emitter for good.
            max_life: get(pl, "max_lifetime", c, if pl.is_some_and(|p| p.get("expiration_expression").is_some()) { f64::INFINITY } else { 0.0 }),
            expire: pl.and_then(|p| p.get("expiration_expression")).map(|v| comp(v, c)),
            p_create: names(pev.and_then(|e| e.get("creation_event"))),
            p_expire: names(pev.and_then(|e| e.get("expiration_event"))),
            p_timeline: timeline(pev.and_then(|e| e.get("timeline"))),
            p_update: ["per_update_expression", "per_render_expression"]
                .iter()
                .filter_map(|n| script(k("particle_initialization").and_then(|i| i.get(*n)), c))
                .collect(),
            accel: vec3(dynamic.and_then(|d| d.get("linear_acceleration")), c).unwrap_or_else(zero),
            drag: get(dynamic, "linear_drag_coefficient", c, 0.0),
            rot_accel: get(dynamic, "rotation_acceleration", c, 0.0),
            rot_drag: get(dynamic, "rotation_drag_coefficient", c, 0.0),
            parametric: k("particle_motion_parametric").map(|m| {
                (vec3(m.get("relative_position"), c), vec3(m.get("direction"), c), m.get("rotation").map(|r| comp(r, c)))
            }),
            collision: k("particle_motion_collision").map(|m| Collision {
                enabled: get(Some(m), "enabled", c, 1.0),
                radius: get(Some(m), "collision_radius", c, 0.0),
                restitution: get(Some(m), "coefficient_of_restitution", c, 0.0),
                drag: get(Some(m), "collision_drag", c, 0.0),
                expire: m.get("expire_on_contact").and_then(Json::as_bool).unwrap_or(false),
                events: m
                    .get("events")
                    .and_then(Json::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|e| Some((e.get("event")?.as_str()?.to_string(), e.get("min_speed").and_then(Json::as_f64).unwrap_or(2.0))))
                    .collect(),
            }),
            kill: k("particle_kill_plane").and_then(Json::as_array).map(|a| {
                let at = |i: usize| a.get(i).and_then(Json::as_f64).unwrap_or(0.0);
                [at(0), at(1), at(2), at(3)]
            }),
            in_blocks: blocks("particle_expire_if_in_blocks"),
            not_in_blocks: blocks("particle_expire_if_not_in_blocks"),
            own: OWN.map(|o| mentions.iter().any(|n| n == o)),
            mentions,
            billboard: bill.is_some(),
            size: vec2(bill.and_then(|b| b.get("size")), c, 0.0),
            facing,
            custom_dir: custom.then(|| vec3(dj.and_then(|d| d.get("custom_direction")), c).unwrap_or_else(zero)),
            min_speed: dj.and_then(|d| d.get("min_speed_threshold")).and_then(Json::as_f64).unwrap_or(0.01),
            uv,
            lit: k("particle_appearance_lighting").is_some(),
            tint,
        })
    }

    /// Whether its emitter goes on until something ends it.
    fn endless(&self) -> bool {
        !matches!(self.life, Life::Once(_))
    }
}

fn strings(j: &Json, each: &mut dyn FnMut(&str)) {
    match j {
        Json::String(s) => each(s),
        Json::Array(a) => a.iter().for_each(|v| strings(v, each)),
        Json::Object(m) => m.iter().for_each(|(_, v)| strings(v, each)),
        _ => {}
    }
}

/// A material the pack defines itself: A&S's `oreville_larqvx` writes no colour, and
/// `oreville_oijpau` blends premultiplied.
fn pack_material(name: &str) -> Blend {
    if name.contains("larqvx") {
        Blend::Hidden
    } else {
        Blend::Blend
    }
}

/// The game's answers with the comparing queries (`q.any`) added.
struct With<'a>(&'a mut dyn Host);

impl Host for With<'_> {
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        crate::runner::compare(name, args).or_else(|| self.0.query(name, args))
    }
    fn context(&mut self, name: &str) -> Option<Value> {
        self.0.context(name)
    }
    fn foreign_variable(&mut self, entity: u64, path: &str) -> Option<Value> {
        self.0.foreign_variable(entity, path)
    }
    fn foreign_query(&mut self, entity: u64, name: &str, args: &[Value]) -> Option<Value> {
        self.0.foreign_query(entity, name, args)
    }
    fn random(&mut self) -> f64 {
        self.0.random()
    }
}

/// What the simulation reads of the level.
pub trait World {
    /// Solid boxes of the block at `pos`, in block units from its corner.
    fn boxes(&self, pos: [i32; 3], out: &mut Vec<[f64; 6]>);
    /// The block's id (`minecraft:water`), `minecraft:air` when unknown.
    fn block(&self, pos: [i32; 3]) -> String;
}

/// Where an emitter sits: a world position in blocks and its turn.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub pos: [f64; 3],
    /// Rows of the rotation, emitter to world.
    pub rot: [[f64; 3]; 3],
}

impl Place {
    #[cfg(test)]
    pub const IDENTITY: [[f64; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    #[cfg(test)]
    pub fn at(pos: [f64; 3]) -> Place {
        Place { pos, rot: Place::IDENTITY }
    }

    fn turn(&self, v: [f64; 3]) -> [f64; 3] {
        let r = &self.rot;
        [
            r[0][0] * v[0] + r[0][1] * v[1] + r[0][2] * v[2],
            r[1][0] * v[0] + r[1][1] * v[1] + r[1][2] * v[2],
            r[2][0] * v[0] + r[2][1] * v[1] + r[2][2] * v[2],
        ]
    }
}

/// A new emitter as an animation starts it.
pub struct Start {
    pub effect: String,
    pub owner: u64,
    /// The animation or controller state that started it (0: none).
    pub tag: u64,
    pub locator: Option<String>,
    /// Follows its owner's locator.
    pub bound: bool,
    pub vars: Vars,
    pub place: Place,
}

struct Particle {
    pos: [f64; 3],
    vel: [f64; 3],
    /// The initial direction (`v.direction`), for parametric motion.
    dir: [f64; 3],
    /// Where parametric motion is measured from.
    origin: [f64; 3],
    face: [f64; 3],
    rot: f64,
    rot_rate: f64,
    age: f64,
    life: f64,
    rand: [f64; 4],
    /// Own variables, only where the definition assigns some per particle.
    vars: Option<Vars>,
    timeline: usize,
    dead: bool,
    quad: Option<Quad>,
}

struct Emitter {
    def: Arc<ParticleDef>,
    owner: u64,
    tag: u64,
    locator: Option<String>,
    bound: bool,
    /// Its particles' parametric places are the world's own, not from the emitter.
    in_world: bool,
    place: Place,
    velocity: [f64; 3],
    vars: Vars,
    temps: Vars,
    age: f64,
    /// Time within the current loop.
    loop_age: f64,
    loop_len: f64,
    sleep: f64,
    active: bool,
    emitted: bool,
    carry: f64,
    expired: bool,
    started: bool,
    /// Make one particle and stop (`"type": "particle"`), with this velocity.
    single: Option<[f64; 3]>,
    /// The game's own direction for it, in place of the shape's.
    toward: Option<[f64; 3]>,
    timeline: usize,
    particles: Vec<Particle>,
    /// Seconds since the owner last updated it.
    idle: f64,
    /// Time it has yet to live through, and whether it does so this frame (`update_orphans`).
    behind: f64,
    due: bool,
}

/// A particle ready to draw.
#[derive(Clone, Copy, Debug)]
pub struct Quad {
    /// Top left, bottom left, bottom right, top right, in world blocks.
    pub corners: [[f64; 3]; 4],
    pub pos: [f64; 3],
    /// u0, v0, u1, v1 in whole-texture units.
    pub uv: [f64; 4],
    pub color: [f32; 4],
    pub lit: bool,
}

/// The camera the billboards turn to.
#[derive(Clone, Copy, Debug)]
pub struct Eye {
    pub pos: [f64; 3],
    /// Degrees, Java's: yaw 0 faces +z, pitch down positive.
    pub yaw: f64,
    pub pitch: f64,
}

const MAX_EMITTERS: usize = 1200;
const MAX_PARTICLES: usize = 6000;

#[derive(Default)]
pub struct System {
    emitters: Vec<Emitter>,
    /// Sounds events asked for (`{"sound_effect": ..}`), with where.
    pub sounds: Vec<(String, [f64; 3])>,
    pub missing: std::collections::BTreeSet<String>,
}

fn num(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn len(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn unit(v: [f64; 3]) -> [f64; 3] {
    let l = len(v);
    if l > 1e-9 {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        [0.0; 3]
    }
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// One evaluation scope: an emitter's variables, temporaries and the game.
struct Scope<'a> {
    vars: &'a mut Vars,
    temps: &'a mut Vars,
    host: &'a mut dyn Host,
}

impl Scope<'_> {
    fn run(&mut self, p: &Program) -> Value {
        p.eval(&mut Env { vars: self.vars, temps: self.temps, host: self.host, this: 0.0 })
    }
    fn n(&mut self, c: &Comp) -> f64 {
        match c {
            Comp::Const(n) => *n,
            Comp::Expr(p) => num(self.run(p).num()),
        }
    }
    fn v3(&mut self, c: &C3) -> [f64; 3] {
        [self.n(&c[0]), self.n(&c[1]), self.n(&c[2])]
    }
    fn set(&mut self, k: &str, v: f64) {
        self.vars.put(sym(k), Value::Num(v));
    }
    fn curves(&mut self, def: &ParticleDef) {
        for c in &def.curves {
            let v = self.curve(c);
            self.vars.put(c.var, Value::Num(v));
        }
    }
    fn curve(&mut self, c: &Curve) -> f64 {
        let x = self.n(&c.input);
        if c.kind == CurveKind::Chain {
            let n = &c.chain;
            let (Some(first), Some(last)) = (n.first(), n.last()) else { return 0.0 };
            let range = self.n(&c.range);
            let x = if range != 0.0 { x / range } else { x };
            if x <= first.0 {
                return self.n(&first.1[1]);
            }
            if x >= last.0 {
                return self.n(&last.1[0]);
            }
            let i = n.windows(2).position(|w| x < w[1].0).unwrap_or(n.len() - 2);
            let (a, b) = (&n[i], &n[i + 1]);
            let dt = b.0 - a.0;
            let t = (x - a.0) / dt;
            let (p0, p3) = (self.n(&a.1[1]), self.n(&b.1[0]));
            let (s0, s3) = (self.n(&a.1[3]), self.n(&b.1[2]));
            return bezier([p0, p0 + s0 * dt / 3.0, p3 - s3 * dt / 3.0, p3], t);
        }
        let range = self.n(&c.range);
        let t = if range.abs() > 1e-9 { (x / range).clamp(0.0, 1.0) } else { 0.0 };
        let n = c.nodes.len();
        if n == 0 {
            return 0.0;
        }
        match c.kind {
            CurveKind::Bezier if n >= 4 => {
                let p = [self.n(&c.nodes[0]), self.n(&c.nodes[1]), self.n(&c.nodes[2]), self.n(&c.nodes[3])];
                bezier(p, t)
            }
            // The first and last nodes only shape the ends.
            CurveKind::CatmullRom if n >= 4 => {
                let segs = (n - 3) as f64;
                let at = t * segs;
                let i = (at.floor() as usize).min(n - 4);
                let f = at - i as f64;
                let p: Vec<f64> = (0..4).map(|k| self.n(&c.nodes[i + k])).collect();
                0.5 * (2.0 * p[1]
                    + (p[2] - p[0]) * f
                    + (2.0 * p[0] - 5.0 * p[1] + 4.0 * p[2] - p[3]) * f * f
                    + (3.0 * p[1] - p[0] - 3.0 * p[2] + p[3]) * f * f * f)
            }
            _ => {
                if n == 1 {
                    return self.n(&c.nodes[0]);
                }
                let at = t * (n - 1) as f64;
                let i = (at.floor() as usize).min(n - 2);
                let (a, b) = (self.n(&c.nodes[i]), self.n(&c.nodes[i + 1]));
                a + (b - a) * (at - i as f64)
            }
        }
    }
    fn particle_vars(&mut self, p: &Particle, own: &[bool; OWN.len()]) {
        static NAMES: std::sync::OnceLock<[Sym; OWN.len()]> = std::sync::OnceLock::new();
        let names = NAMES.get_or_init(|| OWN.map(sym));
        let life = if p.life.is_finite() { p.life } else { 0.0 };
        for (i, v) in [p.age, life, p.rand[0], p.rand[1], p.rand[2], p.rand[3]].into_iter().enumerate() {
            if own[i] {
                self.vars.put(names[i], Value::Num(v));
            }
        }
    }
}

/// The variables Bedrock gives each particle.
const OWN: [&str; 6] = ["particle_age", "particle_lifetime", "particle_random_1", "particle_random_2", "particle_random_3", "particle_random_4"];

fn bezier(p: [f64; 4], t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * u * p[0] + 3.0 * u * u * t * p[1] + 3.0 * u * t * t * p[2] + t * t * t * p[3]
}

/// What running an emitter hands back to the system.
#[derive(Default)]
struct Out {
    new: Vec<Emitter>,
    sounds: Vec<(String, [f64; 3])>,
    missing: Vec<String>,
}

impl Emitter {
    fn new(def: Arc<ParticleDef>, owner: u64, tag: u64, locator: Option<String>, bound: bool, vars: Vars, place: Place) -> Emitter {
        Emitter {
            def,
            owner,
            tag,
            locator,
            bound,
            in_world: false,
            place,
            velocity: [0.0; 3],
            vars,
            temps: Vars::default(),
            age: 0.0,
            loop_age: 0.0,
            loop_len: 0.0,
            sleep: 0.0,
            active: false,
            emitted: false,
            carry: 0.0,
            expired: false,
            started: false,
            single: None,
            toward: None,
            timeline: 0,
            particles: Vec::new(),
            // One without an owner has no update to wait for.
            idle: if owner == u64::MAX { 0.5 } else { 0.0 },
            behind: 0.0,
            due: false,
        }
    }

    fn done(&self) -> bool {
        self.expired && self.particles.is_empty()
    }

    fn fire(&mut self, names: &[String], at: [f64; 3], vel: [f64; 3], pack: &Pack, host: &mut dyn Host, out: &mut Out) {
        let def = self.def.clone();
        self.temps.clear();
        for n in names {
            if let Some(e) = def.events.get(n) {
                self.event(e, at, vel, pack, host, out);
            }
        }
    }

    fn event(&mut self, e: &Event, at: [f64; 3], vel: [f64; 3], pack: &Pack, host: &mut dyn Host, out: &mut Out) {
        if let Some(p) = &e.expression {
            Scope { vars: &mut self.vars, temps: &mut self.temps, host }.run(p);
        }
        if let Some(c) = &e.particle {
            match pack.particles.get(&c.effect) {
                Some(def) => {
                    let mut vars = Vars::default();
                    if let Some(p) = &c.pre {
                        // Runs in the new emitter, with this event's temporaries.
                        Scope { vars: &mut vars, temps: &mut self.temps, host }.run(p);
                    }
                    let mut em = Emitter::new(def.clone(), self.owner, self.tag, self.locator.clone(), c.bound && self.bound, vars, Place { pos: at, rot: self.place.rot });
                    // Bedrock leaves out the emitter's place for a bound child: the pack gives
                    // trails (gliding, arrows, vexes) world coordinates there.
                    em.in_world = c.bound && !def.local_pos && matches!(&def.parametric, Some((Some(_), _, _)));
                    if c.single {
                        em.single = Some(if c.with_velocity { vel } else { [0.0; 3] });
                    }
                    if out.new.len() < 256 {
                        out.new.push(em);
                    }
                }
                None => out.missing.push(c.effect.clone()),
            }
        }
        if let Some(s) = &e.sound {
            out.sounds.push((s.clone(), at));
        }
        for s in &e.sequence {
            self.event(s, at, vel, pack, host, out);
        }
        if !e.randomize.is_empty() {
            let total: f64 = e.randomize.iter().map(|r| r.0).sum();
            let mut x = host.random() * total;
            for (w, s) in &e.randomize {
                x -= w;
                if x <= 0.0 {
                    self.event(s, at, vel, pack, host, out);
                    break;
                }
            }
        }
    }

    /// One new particle.
    fn spawn(&mut self, pack: &Pack, host: &mut dyn Host, out: &mut Out) {
        let def = self.def.clone();
        let rand = [host.random(), host.random(), host.random(), host.random()];
        let mut p = Particle {
            pos: [0.0; 3],
            vel: [0.0; 3],
            dir: [0.0; 3],
            origin: [0.0; 3],
            face: [0.0, 1.0, 0.0],
            rot: 0.0,
            rot_rate: 0.0,
            age: 0.0,
            life: 0.0,
            rand,
            vars: None,
            timeline: 0,
            dead: false,
            quad: None,
        };
        let mut s = Scope { vars: &mut self.vars, temps: &mut self.temps, host };
        s.temps.clear();
        s.particle_vars(&p, &def.own);
        s.curves(&def);
        let offset = s.v3(&def.offset);
        // A point on the unit sphere, evenly.
        let ball = |h: &mut dyn Host| {
            let z = h.random() * 2.0 - 1.0;
            let a = h.random() * std::f64::consts::TAU;
            let r = (1.0 - z * z).max(0.0).sqrt();
            [r * a.cos(), z, r * a.sin()]
        };
        let mut rel = [0.0; 3];
        let mut out_dir = [0.0; 3];
        match &def.shape {
            // Out of a point is any way at all.
            Shape::Point if matches!(def.dir, Dir::Vec(_)) => {}
            Shape::Point => out_dir = ball(s.host),
            Shape::Sphere(radius) => {
                let radius = s.n(radius);
                let d = ball(s.host);
                let r = if def.surface { radius } else { radius * s.host.random().cbrt() };
                rel = [d[0] * r, d[1] * r, d[2] * r];
                out_dir = d;
            }
            Shape::Box(h) => {
                let h = s.v3(h);
                for i in 0..3 {
                    rel[i] = (s.host.random() * 2.0 - 1.0) * h[i];
                }
                if def.surface {
                    // One of the six faces.
                    let i = ((s.host.random() * 3.0) as usize).min(2);
                    rel[i] = if s.host.random() < 0.5 { -h[i] } else { h[i] };
                }
                out_dir = unit(rel);
            }
            Shape::Disc(radius, normal) => {
                let radius = s.n(radius);
                let n = unit(s.v3(normal));
                let n = if len(n) < 0.5 { [0.0, 1.0, 0.0] } else { n };
                let a = s.host.random() * std::f64::consts::TAU;
                let r = if def.surface { radius } else { radius * s.host.random().sqrt() };
                let side = if n[1].abs() > 0.99 { [1.0, 0.0, 0.0] } else { unit(cross([0.0, 1.0, 0.0], n)) };
                let up = cross(n, side);
                let (c, si) = (a.cos() * r, a.sin() * r);
                rel = [side[0] * c + up[0] * si, side[1] * c + up[1] * si, side[2] * c + up[2] * si];
                out_dir = unit(rel);
            }
        }
        let dir = match &def.dir {
            Dir::Out => out_dir,
            Dir::In => [-out_dir[0], -out_dir[1], -out_dir[2]],
            Dir::Vec(v) => unit(s.v3(v)),
        };
        let dir = self.toward.unwrap_or(dir);
        let mut at = [offset[0] + rel[0], offset[1] + rel[1], offset[2] + rel[2]];
        let mut vel = match &def.speed {
            Speed::Scalar(c) => {
                let v = s.n(c);
                [dir[0] * v, dir[1] * v, dir[2] * v]
            }
            Speed::Vec(v) => s.v3(v),
        };
        p.dir = dir;
        for (k, v) in ["direction.x", "direction.y", "direction.z"].iter().zip(dir) {
            s.set(k, v);
        }
        p.rot = s.n(&def.spin);
        p.rot_rate = s.n(&def.spin_rate);
        p.life = match &def.max_life {
            Comp::Const(n) => *n,
            c => s.n(c),
        };
        if let Some(extra) = self.single {
            for i in 0..3 {
                vel[i] += extra[i];
            }
        }
        if self.in_world {
            at = [0.0; 3];
        } else if !def.local_pos {
            for i in 0..3 {
                at[i] += self.place.pos[i];
            }
        }
        if def.local_vel {
            for i in 0..3 {
                vel[i] += self.velocity[i];
            }
        }
        p.pos = at;
        p.origin = at;
        p.vel = vel;
        if !def.p_update.is_empty() || def.parametric.is_some() {
            p.vars = Some(s.vars.clone());
        }
        if !def.p_create.is_empty() {
            let w = self.world(&p);
            self.fire(&def.p_create, w, vel, pack, host, out);
        }
        self.particles.push(p);
    }

    fn world(&self, p: &Particle) -> [f64; 3] {
        if !self.def.local_pos {
            return p.pos;
        }
        let v = if self.def.local_rot { self.place.turn(p.pos) } else { p.pos };
        [v[0] + self.place.pos[0], v[1] + self.place.pos[1], v[2] + self.place.pos[2]]
    }

    fn expire(&mut self, pack: &Pack, host: &mut dyn Host, out: &mut Out) {
        if !self.expired {
            self.expired = true;
            let def = self.def.clone();
            if !def.on_expire.is_empty() {
                self.fire(&def.on_expire, self.place.pos, [0.0; 3], pack, host, out);
            }
        }
    }

    fn step(&mut self, dt: f64, eye: &Eye, pack: &Pack, host: &mut dyn Host, world: &dyn World, out: &mut Out, room: usize) {
        let def = self.def.clone();
        if !self.started {
            self.started = true;
            for k in ["emitter_random_1", "emitter_random_2", "emitter_random_3", "emitter_random_4"] {
                let v = host.random();
                self.vars.insert(k.to_string(), Value::Num(v));
            }
            let mut s = Scope { vars: &mut self.vars, temps: &mut self.temps, host };
            s.set("emitter_age", 0.0);
            s.set("emitter_lifetime", 0.0);
            if let Some(p) = &def.init {
                // What started the effect gave it values: they stay over the effect's own.
                let given = s.vars.clone();
                s.temps.clear();
                s.run(p);
                s.vars.extend(given);
            }
            if self.single.is_some() {
                self.spawn(pack, host, out);
                self.expired = true;
            } else if !def.on_create.is_empty() {
                self.fire(&def.on_create, self.place.pos, [0.0; 3], pack, host, out);
            }
        } else {
            self.age += dt;
            self.loop_age += dt;
        }
        // The emitter's own life.
        if !self.expired {
            let mut s = Scope { vars: &mut self.vars, temps: &mut self.temps, host };
            s.temps.clear();
            s.set("emitter_age", self.loop_age);
            s.curves(&def);
            if let Some(p) = &def.update {
                s.run(p);
            }
            let was = self.active;
            let mut end = false;
            match &def.life {
                Life::Once(t) => {
                    if !self.emitted && !was {
                        self.loop_len = s.n(t);
                        s.set("emitter_lifetime", self.loop_len);
                        self.active = true;
                    } else if self.age >= self.loop_len {
                        self.active = false;
                        end = true;
                    }
                }
                Life::Looping(t, sleep) => {
                    if !was && self.sleep <= 0.0 {
                        self.loop_age = 0.0;
                        self.loop_len = s.n(t);
                        s.set("emitter_lifetime", self.loop_len);
                        self.active = true;
                        self.emitted = false;
                        self.timeline = 0;
                    } else if was && self.loop_age >= self.loop_len {
                        self.sleep = s.n(sleep);
                        if self.sleep > 0.0 {
                            self.active = false;
                        } else {
                            self.loop_age = 0.0;
                            self.loop_len = s.n(t);
                            self.emitted = false;
                            self.timeline = 0;
                        }
                    } else if !was {
                        self.sleep -= dt;
                    }
                }
                Life::Expr(act, exp) => {
                    if s.n(exp) != 0.0 {
                        end = true;
                    }
                    self.active = s.n(act) != 0.0;
                    if !self.active {
                        self.emitted = false;
                    }
                }
            }
            // An expiring emitter still makes its instant burst when it is new.
            if self.active || (end && !self.emitted && matches!(def.life, Life::Expr(..)) && self.age == 0.0) {
                match &def.rate {
                    Rate::Instant(n) if !self.emitted => {
                        let n = Scope { vars: &mut self.vars, temps: &mut self.temps, host }.n(n);
                        if self.active {
                            for _ in 0..(n.max(0.0).round() as usize).min(room) {
                                self.spawn(pack, host, out);
                            }
                        }
                        self.emitted = true;
                    }
                    Rate::Steady(rate, max) => {
                        let mut s = Scope { vars: &mut self.vars, temps: &mut self.temps, host };
                        let (rate, max) = (s.n(rate), s.n(max).max(0.0) as usize);
                        self.emitted = true;
                        self.carry += rate.max(0.0) * dt;
                        let mut n = self.carry.floor();
                        self.carry -= n;
                        while n >= 1.0 && self.particles.len() < max.min(room) {
                            self.spawn(pack, host, out);
                            n -= 1.0;
                        }
                    }
                    _ => self.emitted = true,
                }
            }
            while let Some((t, ev)) = def.timeline.get(self.timeline) {
                if self.loop_age < *t {
                    break;
                }
                self.timeline += 1;
                self.fire(ev, self.place.pos, [0.0; 3], pack, host, out);
            }
            if end {
                self.expire(pack, host, out);
            }
        }
        let mut particles = std::mem::take(&mut self.particles);
        for p in &mut particles {
            self.particle(p, dt, eye, pack, host, world, out);
        }
        particles.retain(|p| !p.dead);
        // Events may have made more meanwhile.
        particles.append(&mut self.particles);
        self.particles = particles;
    }

    #[allow(clippy::too_many_arguments)]
    fn particle(&mut self, p: &mut Particle, dt: f64, eye: &Eye, pack: &Pack, host: &mut dyn Host, world: &dyn World, out: &mut Out) {
        let def = self.def.clone();
        // Born this frame: drawn once where it starts.
        let dt = if p.quad.is_none() && p.age == 0.0 { 0.0 } else { dt };
        p.age += dt;
        let mut own = p.vars.take();
        let vars = own.as_mut().unwrap_or(&mut self.vars);
        let mut s = Scope { vars, temps: &mut self.temps, host };
        s.temps.clear();
        s.set("emitter_age", self.loop_age);
        s.particle_vars(p, &def.own);
        for e in &def.p_update {
            s.run(e);
        }
        s.curves(&def);
        // Bedrock ends a particle past its lifetime, or when the expression says so.
        let mut dead = p.age > p.life || def.expire.as_ref().is_some_and(|e| s.n(e) != 0.0);
        let mut contact: Option<f64> = None;
        if !dead {
            if let Some((pos, dir, rot)) = &def.parametric {
                if let Some(pos) = pos {
                    let r = s.v3(pos);
                    let before = p.pos;
                    p.pos = [p.origin[0] + r[0], p.origin[1] + r[1], p.origin[2] + r[2]];
                    if dt > 0.0 {
                        p.vel = [(p.pos[0] - before[0]) / dt, (p.pos[1] - before[1]) / dt, (p.pos[2] - before[2]) / dt];
                    }
                }
                if let Some(d) = dir {
                    p.vel = s.v3(d);
                }
                if let Some(r) = rot {
                    p.rot = s.n(r);
                }
            }
            if !matches!(&def.parametric, Some((Some(_), _, _))) {
                let a = s.v3(&def.accel);
                let drag = s.n(&def.drag);
                for i in 0..3 {
                    p.vel[i] += (a[i] - drag * p.vel[i]) * dt;
                }
                if !matches!(&def.parametric, Some((_, _, Some(_)))) {
                    let (ra, rd) = (s.n(&def.rot_accel), s.n(&def.rot_drag));
                    p.rot_rate += (ra - rd * p.rot_rate) * dt;
                    p.rot += p.rot_rate * dt;
                }
                let step = [p.vel[0] * dt, p.vel[1] * dt, p.vel[2] * dt];
                match &def.collision {
                    Some(c) if dt > 0.0 && s.n(&c.enabled) != 0.0 => {
                        let radius = s.n(&c.radius).clamp(0.0, 0.5);
                        let (bounce, drag) = (s.n(&c.restitution), s.n(&c.drag));
                        // In emitter space, blocks are looked up where the particle shows.
                        let shift = if def.local_pos { self.place.pos } else { [0.0; 3] };
                        let mut boxes = Vec::new();
                        for i in [1, 0, 2] {
                            let mut next = p.pos;
                            next[i] += step[i];
                            let w = [next[0] + shift[0], next[1] + shift[1], next[2] + shift[2]];
                            let was = [p.pos[0] + shift[0], p.pos[1] + shift[1], p.pos[2] + shift[2]];
                            match hit(world, was, w, radius, i, &mut boxes) {
                                Some(stop) => {
                                    contact = Some(contact.unwrap_or(0.0).max(p.vel[i].abs()));
                                    p.pos[i] = stop - shift[i];
                                    p.vel[i] *= -bounce;
                                    if p.vel[i].abs() < 0.02 {
                                        p.vel[i] = 0.0;
                                    }
                                    // Friction along the surface, in blocks a second lost each second.
                                    let sp = len(p.vel);
                                    if sp > 0.0 && drag > 0.0 {
                                        let k = ((sp - drag * dt) / sp).max(0.0);
                                        for v in &mut p.vel {
                                            *v *= k;
                                        }
                                    }
                                }
                                None => p.pos = next,
                            }
                        }
                        if contact.is_some() && c.expire {
                            dead = true;
                        }
                    }
                    _ => {
                        for i in 0..3 {
                            p.pos[i] += step[i];
                        }
                    }
                }
            }
        }
        if let Some(k) = def.kill {
            // The plane is measured from the emitter.
            let q = if def.local_pos { p.pos } else { [0, 1, 2].map(|i| p.pos[i] - self.place.pos[i]) };
            let o = if def.local_pos { p.origin } else { [0, 1, 2].map(|i| p.origin[i] - self.place.pos[i]) };
            let side = |v: [f64; 3]| k[0] * v[0] + k[1] * v[1] + k[2] * v[2] + k[3];
            if side(q) * side(o) < 0.0 {
                dead = true;
            }
        }
        // Drawn state, while the particle's variables are in scope.
        let mut size = [0.0; 2];
        let mut color = [1.0f32; 4];
        let mut uv = [0.0, 0.0, 1.0, 1.0];
        let mut custom = None;
        let draw = def.billboard && !dead && def.blend != Blend::Hidden;
        if draw {
            size = [s.n(&def.size[0]), s.n(&def.size[1])];
            uv = tex_rect(&def.uv, p, &mut s);
            if let Some(t) = &def.tint {
                color = tint(t, &mut s);
            }
            custom = def.custom_dir.as_ref().map(|d| s.v3(d));
        }
        p.vars = own;
        let at = self.world(p);
        let cell = [at[0].floor() as i32, at[1].floor() as i32, at[2].floor() as i32];
        if !dead && !(def.in_blocks.is_empty() && def.not_in_blocks.is_empty()) {
            let b = world.block(cell);
            if def.in_blocks.contains(&b) || (!def.not_in_blocks.is_empty() && !def.not_in_blocks.contains(&b)) {
                dead = true;
            }
        }
        if let (Some(speed), Some(c)) = (contact, &def.collision) {
            for (e, min) in &c.events {
                if speed >= *min {
                    self.fire(std::slice::from_ref(e), at, p.vel, pack, host, out);
                }
            }
        }
        while let Some((t, ev)) = def.p_timeline.get(p.timeline) {
            if p.age < *t {
                break;
            }
            p.timeline += 1;
            self.fire(ev, at, p.vel, pack, host, out);
        }
        if dead {
            p.dead = true;
            if !def.p_expire.is_empty() {
                // Events read the particle's own variables too.
                if let Some(v) = p.vars.take() {
                    let kept = std::mem::replace(&mut self.vars, v);
                    self.fire(&def.p_expire, at, p.vel, pack, host, out);
                    self.vars = kept;
                } else {
                    self.fire(&def.p_expire, at, p.vel, pack, host, out);
                }
            }
            return;
        }
        // The direction a `direction_*` billboard follows.
        let speed = len(p.vel);
        if let Some(d) = custom {
            if len(d) > 1e-6 {
                p.face = unit(d);
            }
        } else if speed > def.min_speed {
            p.face = unit(p.vel);
        }
        let face = if def.local_rot { self.place.turn(p.face) } else { p.face };
        p.quad = Some(if draw && size[0] != 0.0 && size[1] != 0.0 && color[3] > 0.0 {
            Quad { corners: corners(&def, at, size, p.rot, face, &self.place, eye), pos: at, uv, color, lit: def.lit }
        } else {
            Quad { corners: [at; 4], pos: at, uv: [0.0; 4], color: [0.0; 4], lit: false }
        });
    }
}

fn tint(t: &Tint, s: &mut Scope<'_>) -> [f32; 4] {
    let mut eval = |c: &[Comp; 4]| [s.n(&c[0]), s.n(&c[1]), s.n(&c[2]), s.n(&c[3])];
    let v = match t {
        Tint::Comps(c) => eval(c),
        Tint::Gradient(x, stops) => {
            let (Some(first), Some(last)) = (stops.first(), stops.last()) else { return [1.0; 4] };
            let x = s.n(x);
            let mut eval = |c: &[Comp; 4]| [s.n(&c[0]), s.n(&c[1]), s.n(&c[2]), s.n(&c[3])];
            if x <= first.0 {
                eval(&first.1)
            } else if x >= last.0 {
                eval(&last.1)
            } else {
                let i = stops.windows(2).position(|w| x < w[1].0).unwrap_or(stops.len() - 2);
                let (a, b) = (eval(&stops[i].1), eval(&stops[i + 1].1));
                let f = (x - stops[i].0) / (stops[i + 1].0 - stops[i].0).max(1e-9);
                [0, 1, 2, 3].map(|k| a[k] + (b[k] - a[k]) * f)
            }
        }
    };
    v.map(|x| x.clamp(0.0, 1.0) as f32)
}

fn tex_rect(uv: &Uv, p: &Particle, s: &mut Scope<'_>) -> [f64; 4] {
    match uv {
        Uv::Full => [0.0, 0.0, 1.0, 1.0],
        Uv::Static { tex, uv, size } => {
            let (u, v) = (s.n(&uv[0]), s.n(&uv[1]));
            let (w, h) = (s.n(&size[0]), s.n(&size[1]));
            [u / tex[0], v / tex[1], (u + w) / tex[0], (v + h) / tex[1]]
        }
        Uv::Flip { tex, base, size, step, fps, max, stretch, looped } => {
            let max = s.n(max).floor().max(1.0);
            let frame = if *stretch && p.life.is_finite() && p.life > 0.0 {
                (p.age / p.life * max).floor()
            } else {
                (p.age * s.n(fps)).floor()
            };
            let frame = if *looped { frame.rem_euclid(max) } else { frame.clamp(0.0, max - 1.0) };
            let u = s.n(&base[0]) + s.n(&step[0]) * frame;
            let v = s.n(&base[1]) + s.n(&step[1]) * frame;
            let (w, h) = (s.n(&size[0]), s.n(&size[1]));
            [u / tex[0], v / tex[1], (u + w) / tex[0], (v + h) / tex[1]]
        }
    }
}

/// The quad's corners: `size` is half its width and height, as in Bedrock.
fn corners(def: &ParticleDef, at: [f64; 3], size: [f64; 2], rot: f64, face: [f64; 3], place: &Place, eye: &Eye) -> [[f64; 3]; 4] {
    let (yaw, pitch) = (eye.yaw.to_radians(), eye.pitch.to_radians());
    // The way the camera looks, and its right and up.
    let look = [-yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos()];
    let cam_right = [-yaw.cos(), 0.0, -yaw.sin()];
    let cam_up = cross(cam_right, look);
    let to_eye = unit([eye.pos[0] - at[0], eye.pos[1] - at[1], eye.pos[2] - at[2]]);
    let up_y = [0.0, 1.0, 0.0];
    // Right and up for a quad whose front is `n`.
    let facing = |n: [f64; 3]| {
        let r = cross(up_y, n);
        let r = if len(r) < 1e-6 { cam_right } else { unit(r) };
        (r, cross(n, r))
    };
    let (r, u) = match def.facing {
        Facing::RotateXyz => (cam_right, cam_up),
        Facing::RotateY => (cam_right, up_y),
        Facing::LookatXyz => facing(to_eye),
        Facing::LookatY => (facing(unit([to_eye[0], 0.0, to_eye[2]])).0, up_y),
        Facing::LookatDirection => {
            // The width lies along the direction: streaks are wide, and trails turn by 90.
            let u = cross(to_eye, face);
            (face, if len(u) < 1e-6 { cam_up } else { unit(u) })
        }
        Facing::DirectionZ => facing(face),
        Facing::DirectionX => {
            let u = cross(cross(face, up_y), face);
            (face, if len(u) < 1e-6 { [0.0, 0.0, 1.0] } else { unit(u) })
        }
        Facing::DirectionY => {
            let r = cross(face, up_y);
            (if len(r) < 1e-6 { [1.0, 0.0, 0.0] } else { unit(r) }, face)
        }
        Facing::EmitterXy => (place.turn([1.0, 0.0, 0.0]), place.turn(up_y)),
        Facing::EmitterXz => (place.turn([1.0, 0.0, 0.0]), place.turn([0.0, 0.0, -1.0])),
        Facing::EmitterYz => (place.turn([0.0, 0.0, -1.0]), place.turn(up_y)),
    };
    let (s, c) = rot.to_radians().sin_cos();
    let point = |x: f64, y: f64| {
        // Counterclockwise as seen from the front.
        let (x, y) = (x * size[0], y * size[1]);
        let (x, y) = (x * c - y * s, x * s + y * c);
        [0, 1, 2].map(|i| at[i] + r[i] * x + u[i] * y)
    };
    [point(-1.0, 1.0), point(-1.0, -1.0), point(1.0, -1.0), point(1.0, 1.0)]
}

/// Moving along axis `i` from `was` to `to` with half-size `r`: where a solid box stops it.
fn hit(world: &dyn World, was: [f64; 3], to: [f64; 3], r: f64, i: usize, boxes: &mut Vec<[f64; 6]>) -> Option<f64> {
    if was[i] == to[i] {
        return None;
    }
    let r = r.max(0.001);
    let mut lo = [0i32; 3];
    let mut hi = [0i32; 3];
    for k in 0..3 {
        lo[k] = (was[k].min(to[k]) - r).floor() as i32;
        hi[k] = (was[k].max(to[k]) + r).floor() as i32;
        if hi[k] - lo[k] > 6 {
            return None;
        }
    }
    // A block below too: a fence's box reaches up out of its own block.
    lo[1] -= 1;
    let mut stop: Option<f64> = None;
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                boxes.clear();
                world.boxes([x, y, z], boxes);
                let o = [x as f64, y as f64, z as f64];
                'b: for b in boxes.iter() {
                    for k in 0..3 {
                        if k != i && (was[k] + r <= o[k] + b[k] + 1e-7 || was[k] - r >= o[k] + b[k + 3] - 1e-7) {
                            continue 'b;
                        }
                    }
                    if to[i] > was[i] {
                        let wall = o[i] + b[i] - r;
                        if was[i] <= wall + 1e-6 && to[i] > wall {
                            stop = Some(stop.map_or(wall, |s| s.min(wall)));
                        }
                    } else {
                        let wall = o[i] + b[i + 3] + r;
                        if was[i] >= wall - 1e-6 && to[i] < wall {
                            stop = Some(stop.map_or(wall, |s| s.max(wall)));
                        }
                    }
                }
            }
        }
    }
    stop
}

impl System {
    pub fn is_empty(&self) -> bool {
        self.emitters.is_empty()
    }

    /// Emitters and particles alive.
    pub fn count(&self) -> (usize, usize) {
        (self.emitters.len(), self.emitters.iter().map(|e| e.particles.len()).sum())
    }

    pub fn clear(&mut self) {
        self.emitters.clear();
    }

    /// Starts an effect. One that goes on until it is ended replaces its own earlier copy (a
    /// looping animation starts it again every time round), but not one started this frame (a
    /// gliding player has two trails).
    pub fn start(&mut self, pack: &Pack, s: Start) {
        let Some(def) = pack.particles.get(&s.effect) else {
            self.missing.insert(s.effect);
            return;
        };
        if def.endless() {
            for e in &mut self.emitters {
                if e.owner == s.owner && e.tag == s.tag && e.def.id == def.id && e.locator == s.locator && e.started && !e.expired {
                    e.expired = true;
                }
            }
        }
        if self.emitters.len() < MAX_EMITTERS {
            self.emitters.push(Emitter::new(def.clone(), s.owner, s.tag, s.locator, s.bound, s.vars, s.place));
        }
    }

    /// Starts an effect the game itself asks for, with nobody owning it. `one`: a single particle
    /// of it, as the game makes those of a `rate_manual` emitter, flying `toward` if given.
    pub fn start_loose(&mut self, pack: &Pack, effect: &str, place: Place, vars: Vars, one: bool, toward: Option<[f64; 3]>) {
        let Some(def) = pack.particles.get(effect) else {
            self.missing.insert(effect.to_string());
            return;
        };
        // Leaves half the room to the mod's own.
        if self.emitters.len() >= MAX_EMITTERS / 2 {
            return;
        }
        let mut e = Emitter::new(def.clone(), u64::MAX, 0, None, false, vars, place);
        e.single = one.then_some([0.0; 3]);
        e.toward = toward;
        self.emitters.push(e);
    }

    /// `alive`: the animations and controller states of `owner` with effects that played this
    /// frame. The endless emitters of any other have lost what started them and stop emitting.
    pub fn keep(&mut self, owner: u64, alive: &[u64]) {
        for e in &mut self.emitters {
            if e.owner == owner && e.tag != 0 && e.def.endless() && !alive.contains(&e.tag) {
                e.expired = true;
            }
        }
    }

    /// Whether `owner` has emitters (so its locators are worth finding).
    pub fn owns(&self, owner: u64) -> bool {
        self.emitters.iter().any(|e| e.owner == owner)
    }

    /// Advances `owner`'s emitters by `dt`, asking its own queries of `host`. `locate` gives
    /// where a locator is now (None: the owner's own place).
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        owner: u64,
        dt: f64,
        eye: &Eye,
        pack: &Pack,
        host: &mut dyn Host,
        world: &dyn World,
        locate: &mut dyn FnMut(Option<&str>) -> Option<Place>,
    ) {
        for e in self.emitters.iter_mut().filter(|e| e.owner == owner) {
            e.idle = 0.0;
            e.due = false;
        }
        self.run(|e| e.owner == owner, dt, eye, pack, &mut With(host), world, locate);
    }

    /// Advances every emitter whose owner has not updated it for a moment (out of view, or gone):
    /// its particles live out their lives, and an endless one ends. When there are many, each moves
    /// on no more than 60 times a second.
    pub fn update_orphans(&mut self, dt: f64, eye: &Eye, pack: &Pack, host: &mut dyn Host, world: &dyn World) {
        let many = self.emitters.len() > 100;
        for e in &mut self.emitters {
            e.behind = if e.idle > 0.12 { e.behind + dt } else { dt };
            e.idle += dt;
            e.due = !many || !e.started || e.behind >= 1.0 / 60.0;
            if e.idle > 1.0 && e.def.endless() {
                e.expired = true;
            }
        }
        self.run(|e| e.due && e.idle > 0.12, dt, eye, pack, &mut With(host), world, &mut |_| None);
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        pick: impl Fn(&Emitter) -> bool,
        dt: f64,
        eye: &Eye,
        pack: &Pack,
        host: &mut dyn Host,
        world: &dyn World,
        locate: &mut dyn FnMut(Option<&str>) -> Option<Place>,
    ) {
        let mut room = MAX_PARTICLES.saturating_sub(self.count().1);
        let mut out = Out::default();
        let mut born: Vec<Emitter> = Vec::new();
        for e in self.emitters.iter_mut().filter(|e| pick(e)) {
            let dt = if e.due { std::mem::take(&mut e.behind) } else { dt };
            if e.bound {
                if let Some(p) = locate(e.locator.as_deref()) {
                    if dt > 0.0 && e.started {
                        e.velocity = [0, 1, 2].map(|i| (p.pos[i] - e.place.pos[i]) / dt);
                    }
                    e.place = p;
                }
            }
            let had = e.particles.len();
            e.step(dt, eye, pack, host, world, &mut out, room);
            room = room.saturating_sub(e.particles.len().saturating_sub(had));
        }
        // Children start in the same frame, and theirs too.
        for _ in 0..8 {
            if out.new.is_empty() {
                break;
            }
            for mut e in std::mem::take(&mut out.new) {
                e.step(0.0, eye, pack, host, world, &mut out, room);
                room = room.saturating_sub(e.particles.len());
                born.push(e);
            }
        }
        self.emitters.extend(born.into_iter().chain(out.new));
        self.emitters.retain(|e| !e.done());
        self.emitters.truncate(MAX_EMITTERS);
        self.sounds.append(&mut out.sounds);
        self.missing.extend(out.missing);
    }

    /// Every visible particle: its texture, blend and quad.
    pub fn quads(&self, mut each: impl FnMut(&ParticleDef, &Quad)) {
        for e in &self.emitters {
            if !e.def.billboard {
                continue;
            }
            for p in &e.particles {
                if let Some(q) = p.quad.as_ref().filter(|q| q.color[3] > 0.0) {
                    each(&e.def, q);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct H(u64);
    impl Host for H {
        fn query(&mut self, _: &str, _: &[Value]) -> Option<Value> {
            None
        }
        fn random(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as f64 / (1u64 << 31) as f64
        }
    }
    /// Solid ground below y 0.
    struct Floor;
    impl World for Floor {
        fn boxes(&self, p: [i32; 3], out: &mut Vec<[f64; 6]>) {
            if p[1] < 0 {
                out.push([0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
            }
        }
        fn block(&self, _: [i32; 3]) -> String {
            "minecraft:air".into()
        }
    }
    const EYE: Eye = Eye { pos: [0.0, 1.6, -4.0], yaw: 0.0, pitch: 0.0 };

    fn pack(files: &[&str]) -> Pack {
        let mut p = Pack::default();
        for f in files {
            p.add_value("particles/x.json", &crate::json::from_str(f).unwrap());
        }
        p
    }
    fn begin(s: &mut System, p: &Pack, id: &str, y: f64) {
        s.start(p, Start { effect: id.into(), owner: 1, tag: 0, locator: None, bound: false, vars: Vars::default(), place: Place::at([0.0, y, 0.0]) });
    }

    const DROP: &str = r#"{"particle_effect":{"description":{"identifier":"t:a","basic_render_parameters":{"material":"particles_blend","texture":"textures/a"}},
        "components":{"minecraft:emitter_rate_instant":{"num_particles":3},"minecraft:emitter_lifetime_once":{"active_time":0},
        "minecraft:particle_lifetime_expression":{"max_lifetime":2},"minecraft:particle_motion_dynamic":{"linear_acceleration":[0,-10,0]},
        "minecraft:particle_motion_collision":{"collision_radius":0.1},
        "minecraft:particle_appearance_billboard":{"size":[0.5,0.25],"facing_camera_mode":"lookat_xyz","uv":{"texture_width":32,"texture_height":16,
        "flipbook":{"base_UV":[0,0],"size_UV":[16,16],"step_UV":[16,0],"max_frame":2,"stretch_to_lifetime":true}}}}}}"#;

    #[test]
    fn a_burst_falls_lands_and_ends() {
        let p = pack(&[DROP]);
        let mut s = System::default();
        begin(&mut s, &p, "t:a", 1.0);
        s.update(1, 0.05, &EYE, &p, &mut H(1), &Floor, &mut |_| None);
        assert_eq!(s.count(), (1, 3));
        let mut w = 0.0;
        s.quads(|_, q| w = q.corners[3][0] - q.corners[0][0]);
        assert!((w.abs() - 1.0).abs() < 1e-6, "size is half the width: {w}");
        for _ in 0..30 {
            s.update(1, 0.05, &EYE, &p, &mut H(1), &Floor, &mut |_| None);
        }
        let mut n = 0;
        s.quads(|_, q| {
            n += 1;
            assert!((q.pos[1] - 0.1).abs() < 1e-3, "rests on the ground at {}", q.pos[1]);
            assert_eq!(q.uv[0], 0.5);
        });
        assert_eq!(n, 3);
        for _ in 0..12 {
            s.update(1, 0.05, &EYE, &p, &mut H(1), &Floor, &mut |_| None);
        }
        assert!(s.is_empty());
    }

    #[test]
    fn a_blanked_effect_leaves_nothing_behind() {
        let blank = r#"{"particle_effect":{"description":{"identifier":"t:b","basic_render_parameters":{"material":"particles_alpha","texture":"textures/a"}},
            "components":{"minecraft:emitter_rate_instant":{"num_particles":0},"minecraft:emitter_lifetime_once":{},"minecraft:particle_lifetime_expression":{},
            "minecraft:particle_appearance_billboard":{"size":[0,0]}}}}"#;
        let p = pack(&[blank]);
        let mut s = System::default();
        s.start_loose(&p, "t:b", Place::at([0.0; 3]), Vars::default(), true, None);
        for _ in 0..10 {
            s.update_orphans(0.05, &EYE, &p, &mut H(1), &Floor);
        }
        assert!(s.is_empty());
    }

    #[test]
    fn an_event_starts_a_child_with_the_values_it_passes() {
        let parent = r#"{"particle_effect":{"description":{"identifier":"t:p","basic_render_parameters":{"material":"particles_opaque","texture":"textures/a"}},
            "events":{"go":{"sequence":[{"expression":"t.n=4;"},{"particle_effect":{"effect":"t:c","type":"emitter","pre_effect_expression":"v.n=t.n;"}}]}},
            "components":{"minecraft:emitter_rate_instant":{"num_particles":0},"minecraft:emitter_lifetime_once":{"active_time":0},
            "minecraft:emitter_lifetime_events":{"creation_event":"go"}}}}"#;
        let child = r#"{"particle_effect":{"description":{"identifier":"t:c","basic_render_parameters":{"material":"particles_add","texture":"textures/a"}},
            "components":{"minecraft:emitter_rate_instant":{"num_particles":"v.n"},"minecraft:emitter_lifetime_expression":{"activation_expression":1,"expiration_expression":1},
            "minecraft:particle_lifetime_expression":{"max_lifetime":1},"minecraft:particle_appearance_billboard":{"size":[1,1]}}}}"#;
        let p = pack(&[parent, child]);
        let mut s = System::default();
        begin(&mut s, &p, "t:p", 1.0);
        s.update(1, 0.05, &EYE, &p, &mut H(1), &Floor, &mut |_| None);
        assert_eq!(s.count().1, 4);
    }

    #[test]
    fn two_trails_lie_where_they_say() {
        let parent = r#"{"particle_effect":{"description":{"identifier":"t:p","basic_render_parameters":{"material":"particles_opaque","texture":"textures/a"}},
            "events":{"go":{"particle_effect":{"effect":"t:c","type":"emitter_bound","pre_effect_expression":"v.x=v.side;"}}},
            "components":{"minecraft:emitter_initialization":{"creation_expression":"v.side=0;"},"minecraft:emitter_rate_steady":{"spawn_rate":20,"max_particles":100},
            "minecraft:emitter_lifetime_expression":{},"minecraft:particle_lifetime_expression":{"max_lifetime":0},
            "minecraft:particle_lifetime_events":{"expiration_event":"go"},"minecraft:particle_appearance_billboard":{"size":[0,0]}}}}"#;
        let parent = parent.replace("v.x=v.side;", "v.x=t.s;").replace(r#""go":{"particle_effect""#, r#""go":{"expression":"t.s=v.side;","particle_effect""#);
        let child = r#"{"particle_effect":{"description":{"identifier":"t:c","basic_render_parameters":{"material":"particles_blend","texture":"textures/a"}},
            "components":{"minecraft:emitter_rate_instant":{"num_particles":1},"minecraft:emitter_lifetime_once":{"active_time":0},
            "minecraft:particle_lifetime_expression":{"max_lifetime":9},"minecraft:particle_motion_parametric":{"relative_position":["v.x",300,5]},
            "minecraft:particle_appearance_billboard":{"size":[1,1]}}}}"#;
        let p = pack(&[&parent, child]);
        let mut s = System::default();
        for side in [7.0, 0.0] {
            let mut vars = Vars::default();
            vars.insert("side".into(), Value::Num(side));
            s.start(&p, Start { effect: "t:p".into(), owner: 1, tag: 5, locator: None, bound: true, vars, place: Place::at([0.0, 300.0, 0.0]) });
        }
        for _ in 0..4 {
            s.update(1, 0.05, &EYE, &p, &mut H(1), &Floor, &mut |_| None);
        }
        let mut at = std::collections::BTreeSet::new();
        s.quads(|_, q| {
            at.insert(q.pos.map(|n| n as i32));
        });
        assert_eq!(at.into_iter().collect::<Vec<_>>(), [[0, 300, 5], [7, 300, 5]]);
    }
}
