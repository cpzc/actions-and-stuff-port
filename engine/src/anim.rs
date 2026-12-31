//! Bedrock animations (`animations/*.json`): bone channels, keyframes and timelines.

use crate::molang::{Compiler, Env, Program};
use crate::pose::{BoneTransform, Pose};
use crate::json::Value as Json;
use std::sync::Arc;

/// One axis of a channel value: a number or a Molang expression.
#[derive(Clone, Debug)]
pub enum Comp {
    Const(f64),
    Expr(Arc<Program>),
}

impl Comp {
    fn eval(&self, env: &mut Env<'_>) -> f64 {
        match self {
            Comp::Const(n) => *n,
            Comp::Expr(p) => p.eval_num(env),
        }
    }
}

pub type Vec3 = [Comp; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lerp {
    Linear,
    CatmullRom,
    Step,
}

#[derive(Clone, Debug)]
pub struct Key {
    pub time: f64,
    pub pre: Vec3,
    pub post: Vec3,
    pub lerp: Lerp,
}

#[derive(Clone, Debug)]
pub enum Channel {
    Static(Vec3),
    Keys(Vec<Key>),
}

#[derive(Clone, Debug, Default)]
pub struct BoneAnim {
    pub rotation: Option<Channel>,
    pub position: Option<Channel>,
    pub scale: Option<Channel>,
    /// `relative_to: {rotation: "entity"}`.
    pub rotation_relative: bool,
    /// The position reads `this`, which starts from the bone's place at rest (`Pack::rest`).
    pub position_reads_this: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopMode {
    Once,
    Loop,
    HoldOnLastFrame,
}

#[derive(Clone, Debug)]
pub struct Animation {
    pub id: String,
    pub length: f64,
    pub loop_mode: LoopMode,
    pub anim_time_update: Option<Arc<Program>>,
    pub blend_weight: Option<Arc<Program>>,
    pub start_delay: Option<Comp>,
    pub loop_delay: Option<Comp>,
    pub override_previous: bool,
    pub bones: Vec<(String, BoneAnim)>,
    pub timeline: Vec<(f64, Vec<Arc<Program>>)>,
    /// `sound_effects` and `particle_effects`, by time.
    pub effects: Vec<(f64, Effect)>,
}

/// A sound or particle an animation or controller state names (`{"effect": "ipeqwq"}`):
/// the short name resolves through the entity's own `sound_effects` / `particle_effects`.
#[derive(Clone, Debug)]
pub struct Effect {
    pub sound: bool,
    pub effect: String,
    pub locator: Option<String>,
    /// `pre_effect_script`, run in the new emitter's variables, with the names it mentions.
    pub pre: Option<(Arc<Program>, Vec<String>)>,
    /// `bind_to_actor`: the emitter follows the entity (the default).
    pub bind: bool,
}

/// The variables a script mentions, by the first part of their name (`v.color.r`: `color`).
pub fn mentioned(src: &str, out: &mut Vec<String>) {
    let s = src.to_ascii_lowercase();
    let b = s.as_bytes();
    for pat in ["v.", "variable."] {
        for (i, _) in s.match_indices(pat) {
            if i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'.') {
                continue;
            }
            let rest = &s[i + pat.len()..];
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len());
            let name = &rest[..end];
            if !name.is_empty() && !out.iter().any(|o| o == name) {
                out.push(name.to_string());
            }
        }
    }
}

/// `{"effect": ..}` or a list of them.
pub fn effects(v: Option<&Json>, sound: bool, c: &Compiler) -> Vec<Effect> {
    let one = |o: &Json| {
        Some(Effect {
            sound,
            effect: o.get("effect")?.as_str()?.to_string(),
            locator: o.get("locator").and_then(|l| l.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_ascii_lowercase()),
            pre: o.get("pre_effect_script").and_then(|s| s.as_str()).filter(|s| !s.trim().is_empty()).map(|s| {
                let mut names = Vec::new();
                mentioned(s, &mut names);
                (c.compile(s), names)
            }),
            bind: o.get("bind_to_actor").and_then(|b| b.as_bool()).unwrap_or(true),
        })
    };
    match v {
        Some(Json::Array(a)) => a.iter().filter_map(one).collect(),
        Some(o @ Json::Object(_)) => one(o).into_iter().collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn comp(v: &Json, c: &Compiler) -> Comp {
    match v {
        Json::Number(n) => Comp::Const(*n),
        Json::String(s) => {
            let p = c.compile(s);
            match p.constant() {
                Some(n) => Comp::Const(n),
                None => Comp::Expr(p),
            }
        }
        Json::Bool(b) => Comp::Const(if *b { 1.0 } else { 0.0 }),
        _ => Comp::Const(0.0),
    }
}

fn vec3(v: &Json, c: &Compiler) -> Option<Vec3> {
    match v {
        Json::Array(a) if a.len() >= 3 => Some([comp(&a[0], c), comp(&a[1], c), comp(&a[2], c)]),
        Json::Array(a) if !a.is_empty() => {
            let x = comp(&a[0], c);
            Some([x.clone(), x.clone(), x])
        }
        Json::Number(_) | Json::String(_) => {
            let x = comp(v, c);
            Some([x.clone(), x.clone(), x])
        }
        _ => None,
    }
}

fn channel(v: &Json, c: &Compiler) -> Option<Channel> {
    if let Json::Object(map) = v {
        let mut keys = Vec::new();
        for (t, kv) in map {
            let Ok(time) = t.trim().parse::<f64>() else { continue };
            let (pre, post, lerp) = match kv {
                Json::Object(o) => {
                    let pre = o.get("pre").and_then(|p| vec3(p, c));
                    let post = o.get("post").and_then(|p| vec3(p, c));
                    let (pre, post) = match (pre, post) {
                        (Some(a), Some(b)) => (a, b),
                        (Some(a), None) => (a.clone(), a),
                        (None, Some(b)) => (b.clone(), b),
                        (None, None) => continue,
                    };
                    let lerp = match o.get("lerp_mode").and_then(|l| l.as_str()) {
                        Some("catmullrom") => Lerp::CatmullRom,
                        Some("step") => Lerp::Step,
                        _ => Lerp::Linear,
                    };
                    (pre, post, lerp)
                }
                other => {
                    let Some(x) = vec3(other, c) else { continue };
                    (x.clone(), x, Lerp::Linear)
                }
            };
            keys.push(Key { time, pre, post, lerp });
        }
        keys.sort_by(|a, b| a.time.total_cmp(&b.time));
        if keys.is_empty() {
            return None;
        }
        return Some(Channel::Keys(keys));
    }
    vec3(v, c).map(Channel::Static)
}

/// Whether any script in `j` mentions `this`.
fn reads_this(j: &Json) -> bool {
    match j {
        Json::String(s) => s.contains("this"),
        Json::Array(a) => a.iter().any(reads_this),
        Json::Object(o) => o.values().any(reads_this),
        _ => false,
    }
}

impl Animation {
    pub fn parse(id: &str, j: &Json, c: &Compiler) -> Animation {
        let mut bones = Vec::new();
        let mut last_key = 0.0f64;
        if let Some(Json::Object(bs)) = j.get("bones") {
            for (name, b) in bs {
                let mut ba = BoneAnim::default();
                ba.rotation_relative = b.get("relative_to").and_then(|r| r.get("rotation")).and_then(Json::as_str) == Some("entity");
                ba.position_reads_this = b.get("position").is_some_and(reads_this);
                for (field, slot) in [
                    ("rotation", &mut ba.rotation),
                    ("position", &mut ba.position),
                    ("scale", &mut ba.scale),
                ] {
                    if let Some(v) = b.get(field) {
                        *slot = channel(v, c);
                        if let Some(Channel::Keys(k)) = slot {
                            last_key = last_key.max(k.last().map(|k| k.time).unwrap_or(0.0));
                        }
                    }
                }
                bones.push((name.to_ascii_lowercase(), ba));
            }
        }
        let mut timeline = Vec::new();
        if let Some(Json::Object(tl)) = j.get("timeline") {
            for (t, v) in tl {
                let Ok(time) = t.trim().parse::<f64>() else { continue };
                let progs = match v {
                    Json::String(s) => vec![c.compile(s)],
                    Json::Array(a) => a.iter().filter_map(|x| x.as_str()).map(|s| c.compile(s)).collect(),
                    _ => continue,
                };
                last_key = last_key.max(time);
                timeline.push((time, progs));
            }
            timeline.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        let mut effs = Vec::new();
        for (key, sound) in [("sound_effects", true), ("particle_effects", false)] {
            if let Some(Json::Object(m)) = j.get(key) {
                for (t, v) in m {
                    let Ok(time) = t.trim().parse::<f64>() else { continue };
                    effs.extend(effects(Some(v), sound, c).into_iter().map(|e| (time, e)));
                }
            }
        }
        effs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let loop_mode = match j.get("loop") {
            Some(Json::Bool(true)) => LoopMode::Loop,
            Some(Json::String(s)) if s == "hold_on_last_frame" => LoopMode::HoldOnLastFrame,
            Some(Json::String(s)) if s == "true" => LoopMode::Loop,
            _ => LoopMode::Once,
        };
        let length = j.get("animation_length").and_then(|v| v.as_f64()).unwrap_or(last_key);
        let prog = |k: &str| j.get(k).and_then(|v| v.as_str()).map(|s| c.compile(s));
        Animation {
            id: id.to_string(),
            length,
            loop_mode,
            anim_time_update: prog("anim_time_update"),
            blend_weight: j.get("blend_weight").map(|v| match v {
                Json::Number(n) => c.compile(&n.to_string()),
                Json::String(s) => c.compile(s),
                _ => c.compile("1"),
            }),
            start_delay: j.get("start_delay").map(|v| comp(v, c)),
            loop_delay: j.get("loop_delay").map(|v| comp(v, c)),
            override_previous: j.get("override_previous_animation").and_then(|v| v.as_bool()).unwrap_or(false),
            bones,
            timeline,
            effects: effs,
        }
    }
}

fn catmull(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1) + (-p0 + p2) * t + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2 + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

/// The channel's value at `time` (the env's `q.anim_time` must already be `time`).
fn sample(ch: &Channel, time: f64, env: &mut Env<'_>, this: [f64; 3]) -> [f64; 3] {
    let mut out = [0.0; 3];
    match ch {
        Channel::Static(v) => {
            for i in 0..3 {
                env.this = this[i];
                out[i] = v[i].eval(env);
            }
        }
        Channel::Keys(keys) => {
            let n = keys.len();
            let idx = keys.partition_point(|k| k.time <= time);
            if idx == 0 {
                for i in 0..3 {
                    env.this = this[i];
                    out[i] = keys[0].pre[i].eval(env);
                }
            } else if idx >= n {
                for i in 0..3 {
                    env.this = this[i];
                    out[i] = keys[n - 1].post[i].eval(env);
                }
            } else {
                let (k0, k1) = (&keys[idx - 1], &keys[idx]);
                let span = (k1.time - k0.time).max(1e-9);
                let a = ((time - k0.time) / span).clamp(0.0, 1.0);
                for i in 0..3 {
                    env.this = this[i];
                    out[i] = if k0.lerp == Lerp::Step {
                        k0.post[i].eval(env)
                    } else if k0.lerp == Lerp::CatmullRom || k1.lerp == Lerp::CatmullRom {
                        let p1 = k0.post[i].eval(env);
                        let p2 = k1.pre[i].eval(env);
                        let p0 = if idx >= 2 { keys[idx - 2].post[i].eval(env) } else { p1 };
                        let p3 = if idx + 1 < n { keys[idx + 1].pre[i].eval(env) } else { p2 };
                        catmull(p0, p1, p2, p3, a)
                    } else {
                        let s = k0.post[i].eval(env);
                        let e = k1.pre[i].eval(env);
                        s + (e - s) * a
                    };
                }
            }
        }
    }
    out
}

impl Animation {
    /// Adds this animation at `time`, weighted, to `pose`. `rest`: a bone's place at rest.
    pub fn apply(&self, time: f64, weight: f64, env: &mut Env<'_>, pose: &mut Pose, rest: &dyn Fn(&str) -> [f64; 3]) {
        if weight == 0.0 {
            return;
        }
        for (bone, ba) in &self.bones {
            let slot = match pose.bones.get_mut(bone) {
                Some(slot) => slot,
                None => pose.bones.entry(bone.clone()).or_default(),
            };
            let cur = *slot;
            let mut t: BoneTransform = cur;
            if let Some(ch) = &ba.rotation {
                let v = sample(ch, time, env, cur.rotation);
                for i in 0..3 {
                    t.rotation[i] = if self.override_previous { v[i] * weight } else { cur.rotation[i] + v[i] * weight };
                }
                t.relative |= ba.rotation_relative;
            }
            if let Some(ch) = &ba.position {
                let mut this = cur.position;
                if ba.position_reads_this {
                    let r = rest(bone);
                    this = [0, 1, 2].map(|i| this[i] + r[i]);
                }
                let v = sample(ch, time, env, this);
                for i in 0..3 {
                    t.position[i] = if self.override_previous { v[i] * weight } else { cur.position[i] + v[i] * weight };
                }
            }
            if let Some(ch) = &ba.scale {
                let v = sample(ch, time, env, cur.scale);
                for i in 0..3 {
                    let base = if self.override_previous { 1.0 } else { cur.scale[i] };
                    t.scale[i] = base * (1.0 + (v[i] - 1.0) * weight);
                }
            }
            if crate::runner::TRACE.load(std::sync::atomic::Ordering::Relaxed)
                && std::env::var("TRACEBONE").is_ok_and(|b| b == *bone)
            {
                eprintln!("  {} {bone}: rot {:.1?} pos {:.1?} (w {weight:.2})", self.id, t.rotation, t.position);
            }
            *slot = t;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::molang::{Host, Value, Vars};

    struct H(f64);
    impl Host for H {
        fn query(&mut self, n: &str, _: &[Value]) -> Option<Value> {
            (n == "anim_time").then_some(Value::Num(self.0))
        }
        fn random(&mut self) -> f64 {
            0.0
        }
    }

    #[test]
    fn keyframes_interpolate() {
        let c = Compiler::default();
        let j: Json = crate::json::from_str(
            r#"{"loop":true,"bones":{"RightArm":{"rotation":{"0":[0,0,0],"1":[90,0,0]},
                "position":[0,"q.anim_time * 2",0]}}}"#,
        )
        .unwrap();
        let a = Animation::parse("a", &j, &c);
        assert_eq!(a.length, 1.0);
        assert_eq!(a.loop_mode, LoopMode::Loop);
        let (mut v, mut t) = (Vars::default(), Vars::default());
        let mut h = H(0.5);
        let mut env = Env { vars: &mut v, temps: &mut t, host: &mut h, this: 0.0 };
        let mut pose = Pose::default();
        a.apply(0.5, 1.0, &mut env, &mut pose, &|_| [0.0; 3]);
        let b = pose.bones["rightarm"];
        assert!((b.rotation[0] - 45.0).abs() < 1e-9);
        assert!((b.position[1] - 1.0).abs() < 1e-9);
    }

    #[test]
    fn override_previous_replaces_scale() {
        let c = Compiler::default();
        let at = |over: bool| {
            let j: Json = crate::json::from_str(&format!(r#"{{"override_previous_animation":{over},"bones":{{"b":{{"scale":[2,1,0.5]}}}}}}"#)).unwrap();
            let a = Animation::parse("a", &j, &c);
            let (mut v, mut t) = (Vars::default(), Vars::default());
            let mut h = H(0.0);
            let mut env = Env { vars: &mut v, temps: &mut t, host: &mut h, this: 0.0 };
            let mut pose = Pose::default();
            pose.bones.insert("b".into(), BoneTransform { scale: [3.0, 3.0, 3.0], ..Default::default() });
            a.apply(0.0, 1.0, &mut env, &mut pose, &|_| [0.0; 3]);
            pose.bones["b"].scale
        };
        assert_eq!(at(true), [2.0, 1.0, 0.5]);
        assert_eq!(at(false), [6.0, 3.0, 1.5]);
    }

    #[test]
    fn catmull_hits_its_points() {
        assert!((catmull(0.0, 1.0, 2.0, 3.0, 0.0) - 1.0).abs() < 1e-12);
        assert!((catmull(0.0, 1.0, 2.0, 3.0, 1.0) - 2.0).abs() < 1e-12);
        assert!((catmull(0.0, 1.0, 2.0, 3.0, 0.5) - 1.5).abs() < 1e-12);
    }
}
