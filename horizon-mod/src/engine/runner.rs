//! Runs one client entity frame by frame, as Bedrock does: `initialize` once, then
//! each frame `pre_animation`, then every `animate` entry (animations and
//! controllers) into one pose.

use crate::anim::{Animation, Comp, LoopMode};
use crate::controller::Controller;
use crate::molang::{equal, Env, FxMap, Host, Program, Value, Vars};
use crate::pack::{EntityDef, Pack, Play};
use crate::pose::Pose;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Default, Clone)]
struct AnimState {
    active: bool,
    time: f64,
    delay_left: f64,
    finished: bool,
    /// A looping animation's `loop_delay` still to wait at its end (a blink's pause).
    loop_wait: f64,
    /// Marks what this play of the animation started (`Fired::tag`).
    tag: u64,
}

#[derive(Default, Clone)]
struct CtrlState {
    entered: bool,
    state: usize,
    state_time: f64,
    /// Marks what this stay in the state started (`Fired::tag`).
    tag: u64,
    children: FxMap<String, Slot>,
    /// The states being faded out, the oldest first.
    fades: Vec<Fade>,
}

/// A state that was left and still shows while its `blend_transition` runs.
#[derive(Clone)]
struct Fade {
    state: usize,
    slots: FxMap<String, Slot>,
    elapsed: f64,
    length: f64,
}

#[derive(Clone)]
enum Slot {
    Anim(AnimState),
    Ctrl(Box<CtrlState>),
}

/// How many states one controller fades out at a time.
const MAX_FADES: usize = 4;

/// A new mark for an animation or state that starts effects.
fn new_tag() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The queries that only compare their arguments.
pub fn compare(name: &str, args: &[Value]) -> Option<Value> {
    Some(match name {
        "any" => Value::bool(args.len() > 1 && args[1..].iter().any(|a| equal(&args[0], a))),
        "all" => Value::bool(args.len() > 1 && args[1..].iter().all(|a| equal(&args[0], a))),
        "in_range" => {
            let v = args.first().map(|a| a.num()).unwrap_or(0.0);
            let lo = args.get(1).map(|a| a.num()).unwrap_or(0.0);
            let hi = args.get(2).map(|a| a.num()).unwrap_or(0.0);
            Value::bool(v >= lo && v <= hi)
        }
        "approx_eq" => Value::bool(args.len() > 1 && args[1..].iter().all(|a| (a.num() - args[0].num()).abs() < 1e-6)),
        _ => return None,
    })
}

thread_local! {
    /// The game's answers to the queries with fixed arguments (`Ask::id`), each with the pass it
    /// was given in. Nothing the game answers from changes within a pass, and A&S's player asks
    /// the same few over and over: `q.is_in_ui` 171 times a frame.
    static ANSWERS: std::cell::RefCell<Vec<(u64, Value)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A new pass: one run of an entity's scripts, or of its render controllers.
fn new_pass() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The queries `Layer` answers itself: they change while the scripts run.
fn own_query(name: &str) -> bool {
    matches!(
        name,
        "anim_time" | "delta_time" | "life_time" | "state_time" | "any_animation_finished" | "all_animations_finished" | "bone_orientation_trs"
    )
}

/// The queries the runtime answers itself, before the game.
struct Layer<'a> {
    inner: &'a mut dyn Host,
    anim_time: f64,
    delta_time: f64,
    life_time: f64,
    state_time: f64,
    any_finished: bool,
    all_finished: bool,
    unknown: &'a mut BTreeMap<String, u64>,
    pack: &'a Pack,
    def: &'a EntityDef,
    /// The last frame's pose, for `q.bone_orientation_trs` (Bedrock answers from the last
    /// frame too).
    last: &'a Pose,
    trs_mats: &'a mut TrsMats,
    /// Which answers in `ANSWERS` still hold; 0: none are kept.
    pass: u64,
}

/// Locator `name`'s frame in model pixels for `pose`, looked up in the drawn geometries first,
/// then in the entity's others.
pub fn locate(pack: &Pack, def: &EntityDef, pose: &Pose, drawn: &[&str], name: &str) -> Option<crate::geo::Mat4> {
    let mut ids: Vec<&str> = drawn.to_vec();
    let mut rest: Vec<(&String, &String)> = def.geometry.iter().collect();
    rest.sort_by_key(|(short, _)| (short.as_str() != "default", short.as_str()));
    ids.extend(rest.iter().map(|(_, id)| id.as_str()));
    let geo = ids.iter().filter_map(|id| pack.geometries.get(*id)).find(|g| g.locators.contains_key(name))?;
    geo.locator(&geo.bone_matrices(pose), name)
}

/// A bone's transform in entity space as Bedrock's `q.bone_orientation_trs` gives it:
/// translation in model pixels, Euler rotation in degrees, scale. The bone is looked up in
/// the entity's geometries, `default` first.
pub fn bone_trs(pack: &Pack, def: &EntityDef, pose: &Pose, bone: &str) -> Option<[[f64; 3]; 3]> {
    bone_trs_cached(pack, def, pose, bone, &mut Vec::new())
}

/// The bone matrices of `pose` per geometry id, kept while that pose stays the same
/// (`q.bone_orientation_trs` asks several times a frame, each a whole-skeleton solve).
type TrsMats = Vec<(String, Vec<crate::geo::Mat4>)>;

fn bone_trs_cached(pack: &Pack, def: &EntityDef, pose: &Pose, bone: &str, cache: &mut TrsMats) -> Option<[[f64; 3]; 3]> {
    let key: std::borrow::Cow<str> =
        if bone.bytes().any(|b| b.is_ascii_uppercase()) { bone.to_ascii_lowercase().into() } else { bone.into() };
    let mut ids: Vec<(&String, &String)> = def.geometry.iter().collect();
    ids.sort_by_key(|(short, _)| (short.as_str() != "default", short.as_str()));
    for (_, id) in ids {
        let Some(geo) = pack.geometries.get(id.as_str()) else { continue };
        let Some(&i) = geo.by_key.get(key.as_ref()) else { continue };
        let at = match cache.iter().position(|(g, _)| g == id) {
            Some(at) => at,
            None => {
                cache.push((id.clone(), geo.bone_matrices(pose)));
                cache.len() - 1
            }
        };
        // An attachable answers in its wearer's frame (hand and all), as Bedrock does: A&S
        // turns the torch's flame to the camera from it.
        let mat = match pose.entity_root {
            Some(e) => e.mul(&cache[at].1[i]),
            None => cache[at].1[i],
        };
        let p = mat.point(geo.bones[i].pivot);
        let m = mat.0;
        let col = |c: usize| [m[c][0] as f64, m[c][1] as f64, m[c][2] as f64];
        let len = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        let s = [len(col(0)), len(col(1)), len(col(2))];
        // r(row, col) of the rotation part, scale divided out; R = Rz * Ry * Rx.
        let r = |row: usize, c: usize| if s[c] > 1e-9 { col(c)[row] / s[c] } else { 0.0 };
        let y = (-r(2, 0)).clamp(-1.0, 1.0).asin();
        let (x, z) = if y.cos().abs() > 1e-6 {
            (r(2, 1).atan2(r(2, 2)), r(1, 0).atan2(r(0, 0)))
        } else {
            ((-r(1, 2)).atan2(r(1, 1)), 0.0)
        };
        // The engine's model space mirrors x against Bedrock's (see geo.rs): flip it back.
        return Some([
            [-p[0] as f64, p[1] as f64, p[2] as f64],
            [-x.to_degrees(), -y.to_degrees(), z.to_degrees()],
            s,
        ]);
    }
    None
}

impl Host for Layer<'_> {
    fn ask(&mut self, name: &str, args: &[Value], id: u32) -> Option<Value> {
        let (id, pass) = (id as usize, self.pass);
        if pass == 0 {
            return self.query(name, args);
        }
        if let Some(v) = ANSWERS.with_borrow(|a| a.get(id).filter(|(p, _)| *p == pass).map(|(_, v)| v.clone())) {
            return Some(v);
        }
        let v = self.query(name, args)?;
        if !own_query(name) {
            ANSWERS.with_borrow_mut(|a| {
                if a.len() <= id {
                    a.resize(id + 1, (0, Value::ZERO));
                }
                a[id] = (pass, v.clone());
            });
        }
        Some(v)
    }
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        Some(match name {
            "anim_time" => Value::Num(self.anim_time),
            "delta_time" => Value::Num(self.delta_time),
            "life_time" => Value::Num(self.life_time),
            "state_time" => Value::Num(self.state_time),
            "any_animation_finished" => Value::bool(self.any_finished),
            "all_animations_finished" => Value::bool(self.all_finished),
            "any" | "all" | "in_range" | "approx_eq" => return compare(name, args),
            "bone_orientation_trs" => {
                let bone = args.first().and_then(|a| a.as_str()).unwrap_or("");
                match bone_trs_cached(self.pack, self.def, self.last, bone, self.trs_mats) {
                    Some(m) => Value::Trs(Arc::new(m)),
                    None => Value::ZERO,
                }
            }
            _ => match self.inner.query(name, args) {
                Some(v) => v,
                None => {
                    match self.unknown.get_mut(name) {
                        Some(n) => *n += 1,
                        None => {
                            self.unknown.insert(name.to_string(), 1);
                        }
                    }
                    Value::ZERO
                }
            },
        })
    }
    fn context(&mut self, name: &str) -> Option<Value> {
        self.inner.context(name)
    }
    fn foreign_variable(&mut self, entity: u64, path: &str) -> Option<Value> {
        self.inner.foreign_variable(entity, path)
    }
    fn foreign_query(&mut self, entity: u64, name: &str, args: &[Value]) -> Option<Value> {
        self.inner.foreign_query(entity, name, args)
    }
    fn random(&mut self) -> f64 {
        self.inner.random()
    }
}

/// One frame's shared state while walking the animate tree.
struct Frame<'a> {
    pack: &'a Pack,
    def: &'a EntityDef,
    vars: &'a mut Vars,
    temps: &'a mut Vars,
    host: &'a mut dyn Host,
    dt: f64,
    life_time: f64,
    unknown: &'a mut BTreeMap<String, u64>,
    missing: &'a mut BTreeSet<String>,
    depth: u32,
    last: &'a Pose,
    trs_mats: &'a mut TrsMats,
    fired: &'a mut Vec<Fired>,
    alive: &'a mut Vec<u64>,
    /// `Layer::pass`.
    pass: u64,
}

/// A sound or particle an animation reached this frame, resolved to its full id.
#[derive(Clone, Debug)]
pub struct Fired {
    pub sound: bool,
    /// `oreville_ans:cuagqk_2d`.
    pub id: String,
    pub locator: Option<String>,
    /// The animation or controller state it belongs to (`Runner::alive`).
    pub tag: u64,
    /// `bind_to_actor`.
    pub bind: bool,
    /// A particle's starting variables: the entity's own that it mentions, then what
    /// `pre_effect_script` set.
    pub vars: Vars,
}

#[derive(Clone, Copy, Default)]
struct Times {
    /// What `this` reads (render controller colours: 1).
    this: f64,
    anim_time: f64,
    state_time: f64,
    any_finished: bool,
    all_finished: bool,
}

impl Frame<'_> {
    fn eval(&mut self, p: &Program, t: Times) -> Value {
        let mut layer = Layer {
            inner: &mut *self.host,
            anim_time: t.anim_time,
            delta_time: self.dt,
            life_time: self.life_time,
            state_time: t.state_time,
            any_finished: t.any_finished,
            all_finished: t.all_finished,
            unknown: &mut *self.unknown,
            pack: self.pack,
            def: self.def,
            last: self.last,
            trs_mats: &mut *self.trs_mats,
            pass: self.pass,
        };
        let mut env = Env { vars: &mut *self.vars, temps: &mut *self.temps, host: &mut layer, this: t.this };
        p.eval(&mut env)
    }

    fn comp(&mut self, c: &Comp, t: Times) -> f64 {
        match c {
            Comp::Const(n) => *n,
            Comp::Expr(p) => self.eval(p, t).num(),
        }
    }

    /// Plays the entry `short` (an animation or controller) into `pose`.
    fn entry(&mut self, short: &str, weight: f64, slots: &mut FxMap<String, Slot>, pose: &mut Pose, t: Times) {
        let Some(play) = self.pack.play(self.def, short) else {
            self.missing.insert(format!("(short name) {short}"));
            return;
        };
        if weight <= 0.0 {
            // Off this frame: a non-looping animation starts again when it comes back.
            if let Some(Slot::Anim(a)) = slots.get_mut(short) {
                a.active = false;
            }
            return;
        }
        fn slot<'s>(slots: &'s mut FxMap<String, Slot>, short: &str, new: fn() -> Slot) -> &'s mut Slot {
            if !slots.contains_key(short) {
                slots.insert(short.to_string(), new());
            }
            slots.get_mut(short).unwrap()
        }
        match play {
            Play::Anim(anim) => {
                if TRACE.load(std::sync::atomic::Ordering::Relaxed) {
                    eprintln!("trace anim {} w {weight:.2}", anim.id);
                }
                if let Slot::Anim(st) = slot(slots, short, || Slot::Anim(AnimState::default())) {
                    self.animation(anim, st, weight, pose, t);
                }
            }
            Play::Ctrl(ctl) => {
                if self.depth > 16 {
                    return;
                }
                if let Slot::Ctrl(st) = slot(slots, short, || Slot::Ctrl(Box::default())) {
                    self.depth += 1;
                    self.controller(ctl, st, weight, pose, t);
                    self.depth -= 1;
                }
            }
            Play::Missing(full) => {
                if !self.missing.contains(full) {
                    self.missing.insert(full.clone());
                }
            }
        }
    }

    fn fire(&mut self, e: &crate::anim::Effect, tag: u64) {
        let def = self.def;
        let map = if e.sound { &def.sound_effects } else { &def.particle_effects };
        let Some(id) = map.get(&e.effect) else { return };
        let mut vars = Vars::default();
        if !e.sound {
            let none = Vec::new();
            let own = self.pack.particles.get(id).map(|d| &d.mentions).unwrap_or(&none);
            let pre = e.pre.as_ref().map(|p| &p.1).unwrap_or(&none);
            for name in own.iter().chain(pre) {
                if let Some(v) = self.vars.get(name) {
                    vars.insert(name.clone(), v.clone());
                }
            }
            if let Some((p, _)) = &e.pre {
                let kept = std::mem::replace(self.vars, vars);
                self.eval(p, Times::default());
                vars = std::mem::replace(self.vars, kept);
            }
        }
        self.fired.push(Fired { sound: e.sound, id: id.clone(), locator: e.locator.clone(), tag, bind: e.bind, vars });
    }

    fn timeline(&mut self, anim: &Animation, tag: u64, from: f64, to: f64, inclusive_from: bool) {
        for (time, e) in &anim.effects {
            let hit = if inclusive_from { *time >= from && *time <= to } else { *time > from && *time <= to };
            if hit {
                self.fire(e, tag);
            }
        }
        for (time, progs) in &anim.timeline {
            let hit = if inclusive_from { *time >= from && *time <= to } else { *time > from && *time <= to };
            if hit {
                for p in progs {
                    self.eval(p, Times { anim_time: *time, ..Times::default() });
                }
            }
        }
    }

    fn animation(&mut self, anim: &Animation, st: &mut AnimState, weight: f64, pose: &mut Pose, outer: Times) {
        if !st.active {
            *st = AnimState { active: true, tag: new_tag(), ..AnimState::default() };
            if let Some(d) = &anim.start_delay {
                st.delay_left = self.comp(d, outer);
            }
            if st.delay_left <= 0.0 {
                self.timeline(anim, st.tag, 0.0, 0.0, true);
            }
        }
        if st.delay_left > 0.0 {
            st.delay_left -= self.dt;
            // The start's events wait for the delay, as the animation does.
            if st.delay_left <= 0.0 {
                self.timeline(anim, st.tag, 0.0, 0.0, true);
            }
            return;
        }
        if st.finished && anim.loop_mode == LoopMode::Once {
            return;
        }
        if !anim.effects.is_empty() {
            self.alive.push(st.tag);
        }
        if st.loop_wait > 0.0 {
            // Held on the last frame until the loop delay is over, then from the start.
            st.loop_wait -= self.dt;
            if st.loop_wait <= 0.0 {
                st.loop_wait = 0.0;
                st.time = 0.0;
                self.timeline(anim, st.tag, 0.0, 0.0, true);
            }
        }
        let prev = st.time;
        let t = Times { anim_time: prev, ..outer };
        let mut next = if st.loop_wait > 0.0 {
            prev
        } else {
            match &anim.anim_time_update {
                Some(p) => self.eval(p, t).num(),
                None => prev + self.dt,
            }
        };
        let len = anim.length;
        match anim.loop_mode {
            LoopMode::Loop if len > 0.0 && next >= len && st.loop_wait <= 0.0 => {
                self.timeline(anim, st.tag, prev, len, false);
                // Bedrock's `q.all_animations_finished` counts a looping animation once it has
                // played through once; without this A&S's trident (`huqnch`, a 0.25 s pole flip)
                // never reaches its steady hold and flicks the trident 4 times a second.
                st.finished = true;
                // `loop_delay` (Bedrock 1.20+): seconds to hold the end before looping; A&S's
                // blinks are 0.15 s with a random 0.5-2.5 s pause, else they blink nonstop.
                let wait = anim.loop_delay.as_ref().map(|d| self.comp(d, t)).unwrap_or(0.0);
                if wait > 0.0 {
                    next = len;
                    st.loop_wait = wait;
                } else {
                    next %= len;
                    self.timeline(anim, st.tag, 0.0, next, true);
                }
            }
            LoopMode::HoldOnLastFrame | LoopMode::Once if next >= len => {
                self.timeline(anim, st.tag, prev, len, false);
                next = len;
                st.finished = true;
            }
            _ => self.timeline(anim, st.tag, prev, next, false),
        }
        st.time = next;
        // Waiting out `loop_delay`, the animation is not applied: a static blink (the breeze's
        // pupils scaled over its eyes for 0.15 s) would otherwise hold its eyes shut all pause.
        if st.loop_wait > 0.0 {
            return;
        }
        let t = Times { anim_time: next, ..outer };
        let w = match &anim.blend_weight {
            Some(p) => weight * self.eval(p, t).num(),
            None => weight,
        };
        let mut layer = Layer {
            inner: &mut *self.host,
            anim_time: next,
            delta_time: self.dt,
            life_time: self.life_time,
            state_time: outer.state_time,
            any_finished: outer.any_finished,
            all_finished: outer.all_finished,
            unknown: &mut *self.unknown,
            pack: self.pack,
            def: self.def,
            last: self.last,
            trs_mats: &mut *self.trs_mats,
            pass: self.pass,
        };
        let mut env = Env { vars: &mut *self.vars, temps: &mut *self.temps, host: &mut layer, this: 0.0 };
        let (pack, def) = (self.pack, self.def);
        anim.apply(next, w, &mut env, pose, &|bone| pack.rest(def, bone));
    }

    fn finished(slots: &FxMap<String, Slot>, names: &[(String, Option<Arc<Program>>)]) -> (bool, bool) {
        let mut any = false;
        let mut all = !names.is_empty();
        for (n, _) in names {
            let done = matches!(slots.get(n), Some(Slot::Anim(a)) if a.finished);
            any |= done;
            all &= done;
        }
        (any, all)
    }

    fn run_state(&mut self, ctl: &Controller, idx: usize, slots: &mut FxMap<String, Slot>, weight: f64, pose: &mut Pose, t: Times) {
        let state = &ctl.states[idx];
        for (short, blend) in &state.animations {
            let w = match blend {
                Some(p) => weight * self.eval(p, t).num(),
                None => weight,
            };
            self.entry(short, w, slots, pose, t);
        }
    }

    fn controller(&mut self, ctl: &Controller, st: &mut CtrlState, weight: f64, pose: &mut Pose, outer: Times) {
        if ctl.states.is_empty() {
            return;
        }
        if !st.entered {
            st.entered = true;
            st.state = ctl.initial;
            st.state_time = 0.0;
            st.tag = new_tag();
            st.children.clear();
            for p in &ctl.states[st.state].on_entry {
                self.eval(p, outer);
            }
            for e in &ctl.states[st.state].effects {
                self.fire(e, st.tag);
            }
        }
        let (any, all) = Self::finished(&st.children, &ctl.states[st.state].animations);
        let t = Times { state_time: st.state_time, any_finished: any, all_finished: all, ..outer };
        let mut target = None;
        for (to, cond) in &ctl.states[st.state].transitions {
            if self.eval(cond, t).truthy() {
                target = ctl.state_index(to);
                if target.is_some() {
                    break;
                }
            }
        }
        if let Some(next) = target {
            for p in &ctl.states[st.state].on_exit {
                self.eval(p, t);
            }
            // Bedrock: `blend_transition` counts "when transitioning away from this state". A state
            // without one is cut off, but what was still fading out behind it goes on fading.
            let blend = ctl.states[st.state].blend_transition;
            let slots = std::mem::take(&mut st.children);
            if blend > 0.0 {
                if st.fades.len() == MAX_FADES {
                    st.fades.remove(0);
                }
                st.fades.push(Fade { state: st.state, slots, elapsed: 0.0, length: blend });
            }
            st.state = next;
            st.state_time = 0.0;
            st.tag = new_tag();
            for p in &ctl.states[next].on_entry {
                self.eval(p, Times { state_time: 0.0, ..outer });
            }
            for e in &ctl.states[next].effects {
                self.fire(e, st.tag);
            }
        }
        if !ctl.states[st.state].effects.is_empty() {
            self.alive.push(st.tag);
        }
        st.state_time += self.dt;
        if TRACE.load(std::sync::atomic::Ordering::Relaxed) {
            eprintln!("trace ctrl {} state {} w {weight:.2}", ctl.id, ctl.states[st.state].name);
        }
        let (any, all) = Self::finished(&st.children, &ctl.states[st.state].animations);
        let t = Times { state_time: st.state_time, any_finished: any, all_finished: all, ..outer };
        let mut children = std::mem::take(&mut st.children);
        let mut fades = std::mem::take(&mut st.fades);
        let fade_in = |f: &Fade| ctl.states[f.state].fade_in(f.elapsed, f.length);
        match fades.last_mut() {
            None => self.run_state(ctl, st.state, &mut children, weight, pose, t),
            Some(f) if ctl.states[f.state].shortest => {
                // Both states run whole on copies of the pose so far, then the two results are
                // blended with each rotation taking the short way round.
                let shown = fade_in(f);
                let mut a = pose.clone();
                self.run_state(ctl, st.state, &mut children, weight, &mut a, t);
                let mut b = pose.clone();
                self.run_state(ctl, f.state, &mut f.slots, weight, &mut b, t);
                *pose = Pose::lerp_shortest(&a, &b, shown);
            }
            Some(_) => {
                // Each fade covers everything older than it.
                let mut left = 1.0;
                for i in (0..=fades.len()).rev() {
                    let shown = if i == 0 { 1.0 } else { fade_in(&fades[i - 1]) };
                    let w = weight * left * shown;
                    match fades.get_mut(i) {
                        Some(f) => self.run_state(ctl, f.state, &mut f.slots, w, pose, t),
                        None => self.run_state(ctl, st.state, &mut children, w, pose, t),
                    }
                    left *= 1.0 - shown;
                }
            }
        }
        for f in &mut fades {
            f.elapsed += self.dt;
        }
        // A finished fade hides everything older.
        if let Some(i) = fades.iter().rposition(|f| f.elapsed >= f.length) {
            fades.drain(..=i);
        }
        st.children = children;
        st.fades = fades;
    }
}

/// A running client entity.
/// One render controller's output for a frame.
#[derive(Clone, Debug)]
pub struct Draw {
    pub controller: String,
    /// Full geometry id.
    pub geometry: String,
    /// Texture paths, in layer order.
    pub textures: Vec<String>,
    /// The same textures with their short names (`default`), for `texture_meshes`.
    pub named_textures: Vec<(String, String)>,
    /// The entity's textures its `texture_meshes` are cut from but the controller doesn't paint
    /// with (an outline: the item's shape in a plain colour).
    pub shapes: Vec<(String, String)>,
    /// Bone pattern to material name, in order; the last match wins.
    pub materials: Vec<(String, String)>,
    /// Lowercase names of bones `part_visibility` hides (with their children's own cubes).
    pub hidden: Vec<String>,
    /// `overlay_color` evaluated, clamped to 0..1: the texture mixes toward rgb by `a`.
    pub overlay: Option<[f32; 4]>,
    /// While hurt: `is_hurt_color` (Bedrock's red, `[1, 0, 0, 0.5]`, when the controller has
    /// none), mixed in like `overlay`.
    pub hurt: Option<[f32; 4]>,
    /// `color`, clamped to 0..1 (multiply; `a` fades the layer).
    pub color: Option<[f32; 4]>,
    /// `uv_anim`: offset u, v, scale u, v in whole-texture units.
    pub uv_anim: Option<[f32; 4]>,
    /// `ignore_lighting`.
    pub full_bright: bool,
    /// `light_color_multiplier` (1 when absent).
    pub light_mult: f32,
}

/// Debug: print every animation that plays (for the offline checks).
pub static TRACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct Runner {
    pack: Arc<Pack>,
    def: Arc<EntityDef>,
    vars: Vars,
    temps: Vars,
    slots: FxMap<String, Slot>,
    life_time: f64,
    initialized: bool,
    /// Queries the game didn't answer, with how often they were asked.
    pub unknown_queries: BTreeMap<String, u64>,
    /// Animations or controllers named but not in the pack.
    pub missing: BTreeSet<String>,
    /// The entity is flashing red (hurt): `draws` runs the render controllers' `is_hurt_color`.
    pub hurt: bool,
    /// The entity is burning: `draws` uses the controllers' `on_fire_color` as the overlay.
    pub burning: bool,
    /// The last frame's pose, for `q.bone_orientation_trs`.
    last_pose: Pose,
    /// One of this entity's animations reads `q.bone_orientation_trs`.
    keep_last: bool,
    /// `last_pose`'s bone matrices, solved on the first `q.bone_orientation_trs` that needs them.
    trs_mats: TrsMats,
    /// Sounds and particles reached since the last `take_fired`.
    fired: Vec<Fired>,
    /// The tags of what played with effects in the last frame.
    alive: Vec<u64>,
    /// Where an attachable sits in its wearer's frame (`set_entity_root`).
    entity_root: Option<crate::geo::Mat4>,
    /// The pass `eval` belongs to (`Layer::pass`): `render`'s, else 0.
    pass: u64,
}

impl Runner {
    /// An attachable's place in its wearer's frame (its item bone, model pixels): its
    /// `q.bone_orientation_trs` answers there, from the next frame on.
    pub fn set_entity_root(&mut self, m: Option<crate::geo::Mat4>) {
        self.entity_root = m;
        self.last_pose.entity_root = m;
        self.trs_mats.clear();
    }

    pub fn new(pack: Arc<Pack>, def: Arc<EntityDef>) -> Runner {
        let keep_last = def.animations.values().any(|full| pack.trs_users.contains(full));
        Runner {
            keep_last,
            pack,
            def,
            vars: Vars::default(),
            temps: Vars::default(),
            slots: FxMap::default(),
            life_time: 0.0,
            initialized: false,
            unknown_queries: BTreeMap::new(),
            missing: BTreeSet::new(),
            hurt: false,
            burning: false,
            last_pose: Pose::default(),
            trs_mats: Vec::new(),
            fired: Vec::new(),
            alive: Vec::new(),
            entity_root: None,
            pass: 0,
        }
    }

    /// The sounds and particles this entity's animations reached since the last call.
    pub fn take_fired(&mut self) -> Vec<Fired> {
        std::mem::take(&mut self.fired)
    }

    /// Every animation and state with effects that played in the last frame, by `Fired::tag`.
    pub fn alive(&self) -> &[u64] {
        &self.alive
    }

    pub fn for_entity(pack: Arc<Pack>, identifier: &str) -> Option<Runner> {
        let def = pack.entities.get(identifier)?.clone();
        Some(Runner::new(pack, def))
    }

    /// The client entity or attachable this runner plays.
    pub fn pack(&self) -> &Arc<Pack> {
        &self.pack
    }

    pub fn def(&self) -> &Arc<EntityDef> {
        &self.def
    }

    /// Variables the engine sets itself (`v.is_first_person`, `v.attack_time`...).
    pub fn set_var(&mut self, name: &str, value: impl Into<Value>) {
        // Set every frame: an existing lowercase name is overwritten in place, no key allocated.
        if !name.bytes().any(|b| b.is_ascii_uppercase()) {
            if let Some(slot) = self.vars.get_mut(name) {
                *slot = value.into();
                return;
            }
        }
        self.vars.insert(name.to_ascii_lowercase(), value.into());
    }

    /// This entity's own variables, for an attachable's `parent_setup` to write into.
    pub fn vars_mut(&mut self) -> &mut Vars {
        &mut self.vars
    }

    /// Evaluates this attachable's `parent_setup` programs against `vars` (the wearer's), as
    /// Bedrock runs them on the parent entity: `c.item_slot` says which slot this is.
    pub fn eval_setup(&mut self, vars: &mut Vars, host: &mut dyn Host) {
        let pack = self.pack.clone();
        let def = self.def.clone();
        let pass = new_pass();
        for p in &def.parent_setup {
            let mut f = Frame {
                pack: &pack,
                def: &def,
                vars,
                temps: &mut self.temps,
                host,
                dt: 0.0,
                life_time: self.life_time,
                unknown: &mut self.unknown_queries,
                missing: &mut self.missing,
                depth: 0,
                last: &self.last_pose,
                trs_mats: &mut self.trs_mats,
                fired: &mut self.fired,
                alive: &mut self.alive,
                pass,
            };
            f.eval(p, Times::default());
        }
    }

    pub fn var(&self, name: &str) -> Value {
        self.vars.get(name).cloned().unwrap_or(Value::ZERO)
    }

    pub fn vars(&self) -> &Vars {
        &self.vars
    }

    /// Evaluates `p` against this entity's variables, as its scripts would.
    pub fn eval(&mut self, host: &mut dyn Host, p: &Program) -> Value {
        self.eval_this(host, p, 0.0)
    }

    /// `eval` with `this` reading `this`.
    pub fn eval_this(&mut self, host: &mut dyn Host, p: &Program, this: f64) -> Value {
        let pack = self.pack.clone();
        let def = self.def.clone();
        let mut f = Frame {
            pack: &pack,
            def: &def,
            vars: &mut self.vars,
            temps: &mut self.temps,
            host,
            dt: 0.0,
            life_time: self.life_time,
            unknown: &mut self.unknown_queries,
            missing: &mut self.missing,
            depth: 0,
            last: &self.last_pose,
            trs_mats: &mut self.trs_mats,
            fired: &mut self.fired,
            alive: &mut self.alive,
            pass: self.pass,
        };
        // Outside an animation its clock runs from the entity's start (a skull's fading flash).
        let anim_time = f.life_time;
        f.eval(p, Times { this, anim_time, ..Times::default() })
    }

    /// What the entity draws this frame: each active render controller's geometry, texture
    /// and material per bone, and which bones show. Call after `frame`.
    pub fn render(&mut self, host: &mut dyn Host) -> Vec<Draw> {
        self.pass = new_pass();
        let out = self.render_pass(host);
        self.pass = 0;
        out
    }

    fn render_pass(&mut self, host: &mut dyn Host) -> Vec<Draw> {
        use crate::render::{matches, name_of, Pick};
        fn resolve(r: &mut Runner, host: &mut dyn Host, p: &Pick) -> Option<String> {
            match p {
                Pick::Name(n) => Some(n.clone()),
                Pick::Expr(e) => name_of(&r.eval(host, e)),
                Pick::Array(items, idx) => {
                    let i = r.eval(host, idx).num();
                    let i = if i.is_finite() && i > 0.0 { i as usize } else { 0 };
                    let item = items.get(i.min(items.len().saturating_sub(1)))?.clone();
                    resolve(r, host, &item)
                }
            }
        }
        let def = self.def.clone();
        let pack = self.pack.clone();
        let mut out = Vec::new();
        for (id, cond) in &def.render_controllers {
            if let Some(c) = cond {
                if self.eval(host, c).num() == 0.0 {
                    continue;
                }
            }
            let Some(rc) = pack.render_controllers.get(id).cloned().or_else(|| crate::render::builtin(id)) else {
                self.missing.insert(id.clone());
                continue;
            };
            // Evaluated before the rest, as A&S's hurt and colour scripts set variables.
            let hurt = if self.hurt {
                Some(match &rc.hurt_color {
                    Some(c) => self.channels(host, c, 0.0),
                    None => [1.0, 0.0, 0.0, 0.5],
                })
            } else {
                None
            };
            let color = rc.color.as_ref().map(|c| self.channels(host, c, 1.0));
            let Some(geo_short) = rc.geometry.as_ref().and_then(|g| resolve(self, host, g)) else { continue };
            let Some(geometry) = def.geometry.get(&geo_short).cloned() else { continue };
            // Short name and path together, so a texture mesh can name its own texture.
            let mut named_textures: Vec<(String, String)> = Vec::new();
            for t in &rc.textures {
                let Some(short) = resolve(self, host, t) else { continue };
                if let Some(path) = def.textures.get(&short) {
                    named_textures.push((short, path.clone()));
                } else if short.starts_with("textures/") {
                    // A path the game set (`v.trim_path`, an armour trim pattern's texture).
                    named_textures.push((short.clone(), short));
                } else if let (1, Some(path)) = (rc.textures.len(), def.textures.get("default")) {
                    // A name the entity doesn't have (A&S's 3D arrow): Bedrock shows its first.
                    named_textures.push(("default".to_string(), path.clone()));
                }
            }
            let textures = named_textures.iter().map(|(_, p)| p.clone()).collect();
            let mut shapes: Vec<(String, String)> = Vec::new();
            if let Some(g) = pack.geometries.get(&geometry) {
                for m in g.bones.iter().flat_map(|b| &b.texture_meshes) {
                    let have = |l: &[(String, String)]| l.iter().any(|(s, _)| *s == m.texture);
                    if have(&named_textures) || have(&shapes) {
                        continue;
                    }
                    if let Some(path) = def.textures.get(&m.texture) {
                        shapes.push((m.texture.clone(), path.clone()));
                    }
                }
            }
            let mut materials: Vec<(String, String)> = rc
                .materials
                .iter()
                .filter_map(|(pat, m)| {
                    let short = resolve(self, host, m)?;
                    Some((pat.clone(), def.materials.get(&short).cloned().unwrap_or(short)))
                })
                .collect();
            // A controller that names none draws with the entity's own.
            if rc.materials.is_empty() {
                materials.extend(def.materials.get("default").map(|m| ("*".to_string(), m.clone())));
            }
            let mut hidden = Vec::new();
            if !rc.part_visibility.is_empty() {
                if let Some(g) = pack.geometries.get(&geometry) {
                    let vis: Vec<(String, bool)> =
                        rc.part_visibility.iter().map(|(pat, e)| (pat.clone(), self.eval(host, e).num() != 0.0)).collect();
                    for b in &g.bones {
                        let shown = vis.iter().rev().find(|(pat, _)| matches(pat, &b.key)).map(|(_, v)| *v).unwrap_or(true);
                        if !shown {
                            hidden.push(b.key.clone());
                        }
                    }
                }
            }
            let src = if self.burning && rc.on_fire.is_some() { rc.on_fire.as_ref() } else { rc.overlay.as_ref() };
            let overlay = src.map(|o| {
                let mut v = [0f32; 4];
                for (i, p) in o.iter().enumerate() {
                    let x = self.eval(host, p).num();
                    v[i] = if x.is_finite() { x.clamp(0.0, 1.0) as f32 } else { 0.0 };
                }
                v
            });
            let uv_anim = rc.uv_anim.as_ref().map(|u| {
                let mut v = [0f32; 4];
                for (i, p) in u.iter().enumerate() {
                    let x = self.eval(host, p).num();
                    v[i] = if x.is_finite() { x as f32 } else if i < 2 { 0.0 } else { 1.0 };
                }
                v
            });
            let full_bright = rc.ignore_lighting.as_ref().is_some_and(|p| self.eval(host, p).truthy());
            let light_mult = rc.light_mult.as_ref().map(|p| self.eval(host, p).num()).filter(|x| x.is_finite()).unwrap_or(1.0) as f32;
            out.push(Draw {
                controller: id.clone(),
                geometry,
                textures,
                named_textures,
                shapes,
                materials,
                hidden,
                overlay,
                hurt,
                color,
                uv_anim,
                full_bright,
                light_mult,
            });
        }
        out
    }

    /// A colour's four channels, clamped to 0..1.
    fn channels(&mut self, host: &mut dyn Host, c: &[Arc<Program>; 4], this: f64) -> [f32; 4] {
        let mut v = [0f32; 4];
        for (i, p) in c.iter().enumerate() {
            let x = self.eval_this(host, p, this).num();
            v[i] = if x.is_finite() { x.clamp(0.0, 1.0) as f32 } else { 0.0 };
        }
        v
    }

    /// Advances `dt` seconds and returns the pose.
    /// Debug: every controller's current state (`short:state` by index, `~` while fading
    /// from another), nested controllers in brackets.
    pub fn ctrl_states(&self) -> String {
        fn walk(m: &FxMap<String, Slot>, out: &mut String) {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for k in keys {
                if let Some(Slot::Ctrl(c)) = m.get(k) {
                    out.push_str(&format!(" {k}:{}", c.state));
                    for f in &c.fades {
                        out.push_str(&format!("~{}@{:.2}/{:.2}", f.state, f.elapsed, f.length));
                    }
                    if c.children.values().any(|v| matches!(v, Slot::Ctrl(_))) {
                        out.push_str(" [");
                        walk(&c.children, out);
                        out.push_str(" ]");
                    }
                }
            }
        }
        let mut s = String::new();
        walk(&self.slots, &mut s);
        s
    }
    pub fn frame(&mut self, host: &mut dyn Host, dt: f64) -> Pose {
        self.life_time += dt;
        self.temps.clear();
        self.alive.clear();
        let pack = self.pack.clone();
        let def = self.def.clone();
        let mut slots = std::mem::take(&mut self.slots);
        let mut pose = Pose::default();
        {
            let mut f = Frame {
                pack: &pack,
                def: &def,
                vars: &mut self.vars,
                temps: &mut self.temps,
                host,
                dt,
                life_time: self.life_time,
                unknown: &mut self.unknown_queries,
                missing: &mut self.missing,
                depth: 0,
                last: &self.last_pose,
                trs_mats: &mut self.trs_mats,
                fired: &mut self.fired,
                alive: &mut self.alive,
                pass: new_pass(),
            };
            let t = Times::default();
            if !self.initialized {
                for p in &def.initialize {
                    f.eval(p, t);
                }
            }
            for p in &def.pre_animation {
                f.eval(p, t);
            }
            for (short, blend) in &def.animate {
                let w = match blend {
                    Some(p) => f.eval(p, t).num(),
                    None => 1.0,
                };
                f.entry(short, w, &mut slots, &mut pose, t);
            }
        }
        self.initialized = true;
        self.slots = slots;
        // Only `q.bone_orientation_trs` reads the last pose: skip the copy until one asks.
        if self.keep_last {
            self.last_pose = pose.clone();
            self.last_pose.entity_root = self.entity_root.or(pose.entity_root);
            self.trs_mats.clear();
        }
        pose
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct H;
    impl Host for H {
        fn query(&mut self, _: &str, _: &[Value]) -> Option<Value> {
            None
        }
        fn random(&mut self) -> f64 {
            0.0
        }
    }

    #[test]
    fn start_events_wait_for_the_start_delay() {
        let mut pack = Pack::default();
        pack.add_bundle_json(
            r#"{"files":[["animations/a.json",{"animations":{"animation.a":{"loop":true,"animation_length":1,"start_delay":"0.5",
                "timeline":{"0.0":"v.hit = v.hit + 1;"},"bones":{"b":{"rotation":[1,0,0]}}}}}],
               ["entity/e.json",{"minecraft:client_entity":{"description":{"identifier":"t:e","animations":{"a":"animation.a"},
                "scripts":{"initialize":["v.hit = 0;"],"animate":["a"]}}}}]]}"#,
        );
        let mut r = Runner::for_entity(Arc::new(pack), "t:e").unwrap();
        for _ in 0..4 {
            r.frame(&mut H, 0.1);
        }
        assert_eq!(r.var("hit").num(), 0.0);
        for _ in 0..4 {
            r.frame(&mut H, 0.1);
        }
        assert_eq!(r.var("hit").num(), 1.0);
    }

    /// Leaving `up` fades it out over its own `blend_transition`; a state without one is cut,
    /// and changing state again in mid-fade does not make the pose jump.
    #[test]
    fn a_state_fades_out_by_its_own_blend() {
        let mut pack = Pack::default();
        pack.add_bundle_json(
            r#"{"files":[["animations/a.json",{"animations":{"animation.up":{"loop":true,"bones":{"b":{"rotation":[10,0,0]}}},
                    "animation.down":{"loop":true,"bones":{"b":{"rotation":[-10,0,0]}}}}}],
               ["animation_controllers/c.json",{"animation_controllers":{"controller.animation.c":{"initial_state":"up","states":{
                    "up":{"animations":["up"],"blend_transition":1.0,"transitions":[{"down":"v.go==1"}]},
                    "down":{"animations":["down"],"transitions":[{"none":"v.go==2"}]},
                    "none":{"blend_transition":5,"transitions":[{"up":"v.go==3"}]}}}}}],
               ["entity/e.json",{"minecraft:client_entity":{"description":{"identifier":"t:e","animations":{"up":"animation.up","down":"animation.down","c":"controller.animation.c"},
                "scripts":{"animate":["c"]}}}}]]}"#,
        );
        let mut r = Runner::for_entity(Arc::new(pack), "t:e").unwrap();
        let mut x = |go: f64| {
            r.set_var("go", go);
            r.frame(&mut H, 0.25).bones.get("b").map_or(0.0, |b| b.rotation[0])
        };
        assert_eq!(x(0.0), 10.0);
        let got = [x(1.0), x(1.0), x(1.0), x(2.0), x(2.0)];
        assert_eq!(got, [10.0, 5.0, 0.0, 2.5, 0.0]);
    }
}
