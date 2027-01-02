//! What the game's entity and hand draws can't give, as they only cut out: the enchantment
//! glint, outlines, halos and see-through parts. In the world these go through the mod's own
//! pipelines (`fx::layer`), over what the entity drew. The first-person hand is drawn after
//! those, so there the glint is laid on with a see-through model.

use crate::fx::{self, Space};
use mod_api::{BlockEntityDrawContext, ClientHost, Identifier, ModelRef};
use std::sync::Mutex;

/// What the materials file says of a material (`material_flags` in tools/bundle_pack.py).
#[derive(Clone, Copy, Default, Debug)]
pub struct Flags {
    /// Shows the glint texture (the draw's second) over the first.
    pub glint: bool,
    /// Added to the picture.
    pub add: bool,
    /// Added by its alpha, not whole.
    pub soft: bool,
    /// Drawn only round what was drawn before.
    pub outline: bool,
    /// Seen from the front only.
    pub cull: bool,
    /// Mixed into the picture by its alpha.
    pub blend: bool,
    /// Lit the same whichever way it faces.
    pub flat: bool,
    /// Draws nothing, but marks where a `plane` part shows.
    pub mark: bool,
    pub plane: bool,
    /// Seen from both sides.
    pub both: bool,
    /// Its texture moves by the controller's `uv_anim`.
    pub moves: bool,
}

pub fn flags(materials: &std::collections::HashMap<String, String>, mat: &str) -> Flags {
    let f = materials.get(&format!("@{mat}")).map_or("", |s| s.as_str());
    Flags { glint: f.contains('g'), add: f.contains('a'), soft: f.contains('s'), outline: f.contains('o'), cull: f.contains('c'), blend: f.contains('b'), flat: f.contains('l'), mark: f.contains('q'), plane: f.contains('p'), both: f.contains('d'), moves: f.contains('u') }
}

/// A glint texture's brightest colour, or None for a plain black one (the glint switched off).
pub fn peak(materials: &std::collections::HashMap<String, String>, texture: Option<&String>) -> Option<[f32; 3]> {
    let t = texture?.to_ascii_lowercase();
    // Java's own glint: the pack doesn't ship it.
    if t.ends_with("enchanted_item_glint") {
        return Some([0.80, 0.60, 1.0]);
    }
    let mut n = materials.get(&format!("*{t}"))?.split(',').filter_map(|s| s.parse::<f32>().ok());
    Some([n.next()?, n.next()?, n.next()?])
}

/// Where the current draw stands in the world; None while the hand draws.
static SPACE: Mutex<Option<Space>> = Mutex::new(None);
/// The first-person hand's own space, while it draws.
static HAND: Mutex<Option<Space>> = Mutex::new(None);
/// The viewer's eye in the draw's space.
static EYE: Mutex<Option<[f32; 3]>> = Mutex::new(Some([0.0; 3]));
/// The same on a screen: far off, as a screen has no depth to its view.
static FAR: Mutex<[f32; 3]> = Mutex::new([0.0, 0.0, 1000.0]);
/// What the viewer sees through the last `mark` face, in the draw's space.
static MARK: Mutex<Option<Window>> = Mutex::new(None);
/// The see-through quad model.
static PANE: Mutex<Option<ModelRef>> = Mutex::new(None);

/// The player on a screen stands turned to `yaw` and tipped by `pitch`.
pub fn on_screen(yaw: f32, pitch: f32) {
    let (yaw, tip) = (yaw.to_radians(), -pitch.to_radians());
    *FAR.lock().unwrap() = [-tip.cos() * yaw.sin(), -tip.sin(), -tip.cos() * yaw.cos()].map(|v| v * 1000.0);
}

/// `space` for a draw in the world, `hand` for the first-person hand; neither on a screen.
pub fn begin(space: Option<Space>, hand: Option<Space>) {
    *EYE.lock().unwrap() = match (space, hand) {
        (Some(s), _) => fx::eye_in(&s),
        (None, Some(_)) => Some([0.0; 3]),
        (None, None) => Some(*FAR.lock().unwrap()),
    };
    *SPACE.lock().unwrap() = space;
    *HAND.lock().unwrap() = hand;
    *MARK.lock().unwrap() = None;
    *LIT.lock().unwrap() = relight();
}

/// Whether this draw is the first-person hand's.
pub fn in_hand() -> bool {
    HAND.lock().unwrap().is_some()
}

pub fn mark(corners: [[f32; 3]; 4]) {
    let eye = if in_world() { *EYE.lock().unwrap() } else { None };
    *MARK.lock().unwrap() = eye.map(|eye| Window::new(corners, eye));
}

/// How bright Bedrock draws entities where Java's light is full.
pub const LIGHT: f32 = 0.93;

/// How a face is lit by where it faces.
#[derive(Clone, Copy, PartialEq)]
pub enum Shade {
    /// Bedrock's own entity materials.
    Turned,
    /// The pack's, the same all round.
    Flat,
    /// Glows.
    Full,
}

/// The last `shade` (`as u8`), which `LIT` has too.
static SHADE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(Shade::Flat as u8);

pub fn shade(s: Shade) {
    // Asked for every face, and seldom another than the last.
    if SHADE.swap(s as u8, std::sync::atomic::Ordering::Relaxed) == s as u8 {
        return;
    }
    if let Some(l) = LIT.lock().unwrap().as_mut() {
        l.shade = s;
    }
}

fn shaded() -> Shade {
    [Shade::Turned, Shade::Flat, Shade::Full][SHADE.load(std::sync::atomic::Ordering::Relaxed) as usize]
}

fn turned(space: &Space, n: [f32; 3]) -> f32 {
    let w = space.turned_normal(n);
    LIGHT * ((1.0 + w[1]) * 0.275 - 0.1 * w[0] * w[0] + 0.1 * w[2] * w[2] + 0.45)
}

/// Java's two entity lights in the world.
const JAVA: [[f32; 3]; 2] = [[0.1617, 0.8085, -0.5659], [-0.1617, 0.8085, 0.5659]];

/// Whether the Nether's lights shine, the second of which comes straight against the first.
static NETHER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn enter(dimension: &str) {
    NETHER.store(dimension.contains("nether"), std::sync::atomic::Ordering::Relaxed);
}

/// The current draw's faces, shaded as Bedrock shades them. Horizon takes no normal from a mod:
/// it works each face's out from its first three corners. So a face goes out as its two
/// triangles, each a quad whose second corner lies a hair off the first, to the side that has
/// Java's lights give the brightness wanted.
#[derive(Clone, Copy)]
pub struct Light {
    space: Space,
    /// The world's up and Java's lights, in the context's axes.
    up: [f32; 3],
    lights: [[f32; 3]; 2],
    shade: Shade,
}

pub type Corner = ([f32; 3], [f32; 2]);

/// How `draw_part_quad` lights the faces it is given. None on a screen, which has lights of its own.
pub fn light() -> Option<Light> {
    *LIT.lock().unwrap()
}

/// What `light` gives, kept as it is asked for every face.
static LIT: Mutex<Option<Light>> = Mutex::new(None);

fn relight() -> Option<Light> {
    let space = (*SPACE.lock().unwrap()).or(*HAND.lock().unwrap())?;
    let mut lights = JAVA.map(|l| space.unturned(l));
    let shade = shaded();
    if NETHER.load(std::sync::atomic::Ordering::Relaxed) {
        lights[1] = lights[0].map(|v| -v);
    }
    Some(Light { space, up: space.unturned([0.0, 1.0, 0.0]), lights, shade })
}

impl Light {
    /// Java's brightness of a face that looks along `n`.
    fn java(&self, n: [f32; 3]) -> f32 {
        let on = |l: [f32; 3]| dot(l, n).max(0.0);
        (0.4 + 0.6 * (on(self.lights[0]) + on(self.lights[1]))).min(1.0)
    }

    /// The face that looks along `n` as quads. None: Java's own shade is right as it is.
    pub fn quads(&self, c: [Corner; 4], n: [f32; 3]) -> Option<[[Corner; 4]; 2]> {
        let want = match self.shade {
            Shade::Full => 1.0,
            Shade::Flat => LIGHT,
            Shade::Turned => turned(&self.space, n),
        };
        if (self.java(n) - want).abs() < 0.012 {
            return None;
        }
        // The other half's sides run the other way, so its hair does too.
        let (i, h) = self.hair([c[0].0, c[1].0, c[2].0], want);
        let half = |t: [Corner; 3], by: f32| [t[i], ([0, 1, 2].map(|k| t[i].0[k] + h[k] * by), t[i].1), t[(i + 1) % 3], t[(i + 2) % 3]];
        Some([half([c[0], c[1], c[2]], HAIR), half([c[2], c[3], c[0]], -HAIR)])
    }

    /// The corner of the triangle a hair is split off, and which way (one long), for the first
    /// three corners to look where Java's light is `want`.
    fn hair(&self, t: [[f32; 3]; 3], want: f32) -> (usize, [f32; 3]) {
        let nether = dot(self.lights[0], self.lights[1]) < 0.0;
        let top = if nether { self.lights[0] } else { self.up };
        // About the side that lies flattest: from there the normal reaches highest.
        let mut best = (f32::MAX, 0, [0.0; 3]);
        for i in 0..3 {
            let e = sub(t[(i + 1) % 3], t[i]);
            let l = dot(e, e).sqrt().max(1e-9);
            let e = e.map(|v| v / l);
            let rise = dot(e, top).abs();
            if rise < best.0 {
                best = (rise, i, e);
            }
        }
        let (_, i, e) = best;
        let rise = dot(e, top);
        let a = [0, 1, 2].map(|k| top[k] - e[k] * rise);
        let l = dot(a, a).sqrt().max(1e-9);
        let a = a.map(|v| v / l);
        let b = cross(e, a);
        // Each light along the circle of normals: x cos + y sin.
        let on = self.lights.map(|l| [dot(l, a), dot(l, b)]);
        let sum = (want - 0.4) / 0.6;
        let mut found = (f32::MAX, a);
        for [x, y] in [[on[0][0] + on[1][0], on[0][1] + on[1][1]], on[0], on[1]] {
            let r = (x * x + y * y).sqrt().max(1e-6);
            // Cos and sin of the turn off the light's own angle.
            let c = (sum / r).clamp(-1.0, 1.0);
            let s = (1.0 - c * c).sqrt();
            for s in [s, -s] {
                let (mc, ms) = ((x * c - y * s) / r, (y * c + x * s) / r);
                let got: f32 = on.iter().map(|[x, y]| (x * mc + y * ms).max(0.0)).sum();
                let off = ((0.4 + 0.6 * got).min(1.0) - want).abs();
                if off < found.0 {
                    found = (off, [0, 1, 2].map(|k| a[k] * mc + b[k] * ms));
                }
                if off < 0.002 {
                    return (i, cross(e, found.1));
                }
            }
        }
        (i, cross(e, found.1))
    }
}

/// The ways up a model can have (`upward`).
pub const UPS: [[f32; 3]; 6] = [[0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0]];

/// A model's face as quads that look along `up` to Java's lights, which shine on it in full
/// then, whichever way it faces.
pub fn upward(c: [Corner; 4], up: [f32; 3]) -> [[Corner; 4]; 2] {
    let mut best = (f32::MAX, 0, [0.0; 3]);
    for i in 0..3 {
        let e = sub(c[(i + 1) % 3].0, c[i].0);
        let l = dot(e, e).sqrt();
        let rise = dot(e, up).abs() / l;
        if l > 1e-6 && rise < best.0 {
            best = (rise, i, e.map(|v| v / l));
        }
    }
    let (_, i, e) = best;
    let h = cross(e, up);
    let l = dot(h, h).sqrt().max(1e-6);
    let half = |t: [Corner; 3], by: f32| [t[i], ([0, 1, 2].map(|k| t[i].0[k] + h[k] / l * by), t[i].1), t[(i + 1) % 3], t[(i + 2) % 3]];
    [half([c[0], c[1], c[2]], HAIR), half([c[2], c[3], c[0]], -HAIR)]
}

/// How far the second corner lies off the first, in blocks.
const HAIR: f32 = 0.0005;

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// `texture|mark`, a texture's other copy on the sheets, in one buffer for every face.
fn marked<R>(texture: &str, mark: char, f: impl FnOnce(&str) -> R) -> R {
    thread_local! {
        static NAME: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    }
    NAME.with_borrow_mut(|n| {
        n.clear();
        n.push_str(texture);
        n.push('|');
        n.push(mark);
        f(n)
    })
}

/// Draws a face of what an outline may not cover again, over the outlines of the frame.
pub fn relay(corners: [[f32; 3]; 4], uv: [f32; 4], texture: &str, color: [f32; 4], light: u32) {
    if !fx::lined() {
        return;
    }
    let Some(space) = *SPACE.lock().unwrap() else { return };
    let color = [color[0] * LIGHT, color[1] * LIGHT, color[2] * LIGHT, 1.0];
    marked(texture, '2', |name| fx::layer(&space, corners, uv, name, color, Some(light), fx::Turn::Over, false, true));
}

/// Lays a plain colour over a face, mixed in by its alpha, in the shape of `texture`: all of what
/// the cut-out draw shows of it, or (`add`) added by its own alpha.
pub fn wash(corners: [[f32; 3]; 4], uv: [f32; 4], texture: &str, color: [f32; 4], light: Option<u32>, add: bool, cull: bool) {
    let Some(space) = *SPACE.lock().unwrap() else { return };
    let k = if light.is_some() { LIGHT } else { 1.0 };
    let color = [color[0] * k, color[1] * k, color[2] * k, color[3]];
    fx::layer(&space, corners, uv, &format!("{texture}|{}", if add { 'w' } else { 'v' }), color, light, fx::Turn::Glow, add, cull);
}

/// Whether faces are lit by where they look (`light`): in the world and the hand.
pub fn lit() -> bool {
    in_world() || HAND.lock().unwrap().is_some()
}

pub fn in_world() -> bool {
    SPACE.lock().unwrap().is_some()
}

pub fn resolve(host: &dyn ClientHost) {
    let r = Identifier::from_parts(crate::NS, "fx/pane").ok().map(|id| host.render_assets().model(&id));
    crate::debug(&format!("glint pane model: {}", matches!(r, Some(Ok(_)))));
    *PANE.lock().unwrap() = r.and_then(Result::ok);
}

/// A textured layer over the entity. False when it can't be drawn so: the caller has its own way.
/// `inside`: it is the far side of an inside-out part.
pub fn face(corners: [[f32; 3]; 4], uv: [f32; 4], texture: &str, color: [f32; 4], light: Option<u32>, f: Flags, inside: bool) -> bool {
    // Glows added whole have their own copy on the sheets.
    if f.add && !f.soft {
        return marked(texture, '1', |name| on_layer(corners, uv, name, color, light, f, inside));
    }
    on_layer(corners, uv, texture, color, light, f, inside)
}

fn on_layer(corners: [[f32; 3]; 4], uv: [f32; 4], name: &str, color: [f32; 4], light: Option<u32>, f: Flags, inside: bool) -> bool {
    let turn = if f.outline { fx::Turn::Line } else { fx::Turn::Glow };
    let Some(space) = *SPACE.lock().unwrap() else {
        // Outlines, soft glows and the far side of a potion's glass lie behind the hand, which
        // the game draws over them.
        let Some(hand) = *HAND.lock().unwrap() else { return false };
        // No shimmer on the arm's outline: its mark is out of view.
        if f.plane {
            return true;
        }
        let glass = f.blend && inside && !f.outline;
        let light = light.filter(|_| glass);
        let color = if glass { [color[0] * LIGHT, color[1] * LIGHT, color[2] * LIGHT, color[3]] } else { color };
        return (f.outline || f.add && f.soft || glass) && fx::layer(&hand, corners, uv, name, color, light, turn, f.add, glass && f.cull);
    };
    if f.outline && f.blend {
        let color = [color[0] * LIGHT, color[1] * LIGHT, color[2] * LIGHT, color[3]];
        if !f.plane {
            return fx::layer(&space, corners, uv, name, color, light, turn, false, false);
        }
        // Only where the mark is in line with it.
        let Some(window) = *MARK.lock().unwrap() else { return true };
        let mut room = [[0.0; 3]; 8];
        let part = window.clip(corners, &mut room);
        let mut i = 1;
        while i + 1 < part.len() {
            let last = part[(i + 2).min(part.len() - 1)];
            fx::layer(&space, [part[0], part[i], part[i + 1], last], uv, name, color, light, fx::Turn::Shine, false, false);
            i += 2;
        }
        return true;
    }
    let color = if f.blend && light.is_some() { [color[0] * LIGHT, color[1] * LIGHT, color[2] * LIGHT, color[3]] } else { color };
    fx::layer(&space, corners, uv, name, color, light, turn, f.add, f.cull)
}

/// What an eye sees through, or in front of, a four-cornered face: the planes through the eye and
/// the face's sides, each facing in.
#[derive(Clone, Copy)]
struct Window {
    eye: [f32; 3],
    sides: [[f32; 3]; 4],
}

impl Window {
    fn new(window: [[f32; 3]; 4], eye: [f32; 3]) -> Window {
        let mid = [0, 1, 2].map(|k| window.iter().map(|c| c[k]).sum::<f32>() / 4.0);
        let sides = [0, 1, 2, 3].map(|i| {
            let n = cross(sub(window[i], eye), sub(window[(i + 1) % 4], eye));
            if dot(n, sub(mid, eye)) < 0.0 { n.map(|v| -v) } else { n }
        });
        Window { eye, sides }
    }

    /// The part of a flat shape that is seen so, kept in `room` (each side adds a corner at most).
    fn clip<'a>(&self, shape: [[f32; 3]; 4], room: &'a mut [[f32; 3]; 8]) -> &'a [[f32; 3]] {
        let from_eye = shape.map(|p| sub(p, self.eye));
        // Most shapes lie wholly past one side.
        if self.sides.iter().any(|n| from_eye.iter().all(|p| dot(*n, *p) < 0.0)) {
            return &[];
        }
        room[..4].copy_from_slice(&shape);
        let mut len = 4;
        for n in &self.sides {
            let mut at = [0.0; 8];
            for i in 0..len {
                at[i] = dot(*n, sub(room[i], self.eye));
            }
            if at[..len].iter().all(|a| *a >= 0.0) {
                continue;
            }
            let was = *room;
            let mut m = 0;
            let mut put = |p: [f32; 3]| {
                // Rounding could cross a side more than twice.
                if m < room.len() {
                    room[m] = p;
                    m += 1;
                }
            };
            for j in 0..len {
                let k = (j + 1) % len;
                if at[j] >= 0.0 {
                    put(was[j]);
                }
                if (at[j] >= 0.0) != (at[k] >= 0.0) {
                    let t = at[j] / (at[j] - at[k]);
                    put([0, 1, 2].map(|c| was[j][c] + (was[k][c] - was[j][c]) * t));
                }
            }
            len = m;
        }
        &room[..len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upward_faces_look_up() {
        let at = |p: [[f32; 3]; 4]| p.map(|p| (p, [0.0; 2]));
        for p in [
            [[0.0, 1.0, 0.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
            [[1.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            [[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 0.0, 0.0]],
            [[0.0, 0.0, 1.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 1.0]],
        ] {
            for up in UPS {
                for q in upward(at(p), up) {
                    let n = cross(sub(q[1].0, q[0].0), sub(q[2].0, q[0].0));
                    assert!(dot(n, up) / dot(n, n).sqrt() > 0.99, "{n:?}");
                }
            }
        }
    }

    #[test]
    fn turns_cut_where_a_texture_starts_over() {
        let face = [[0.0, 1.0, 0.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]];
        assert_eq!(turns(face, [0.25, 0.0, 0.75, 1.0]), [(face, [0.25, 0.0, 0.75, 1.0])]);
        // Either way round.
        for (uv, mid) in [([0.75, 0.0, 1.25, 0.5], 1.0), ([1.25, 0.0, 0.75, 0.5], 1.0)] {
            let out = turns(face, uv);
            assert_eq!(out.len(), 2);
            assert_eq!((out[0].1[2], out[1].1[0]), (mid, mid));
            assert!((out[0].0[2][0] - 0.5).abs() < 1e-6 && (out[1].0[0][0] - 0.5).abs() < 1e-6);
        }
    }

    #[test]
    fn clip_keeps_what_the_window_shows() {
        let window = [[-1.0, 1.0, -1.0], [-1.0, -1.0, -1.0], [1.0, -1.0, -1.0], [1.0, 1.0, -1.0]];
        let clip = |shape: [[f32; 3]; 4], window, eye| Window::new(window, eye).clip(shape, &mut [[0.0; 3]; 8]).to_vec();
        let shape = [[0.0, 1.0, -2.0], [0.0, 0.0, -2.0], [6.0, 0.0, -2.0], [6.0, 1.0, -2.0]];
        let out = clip(shape, window, [0.0; 3]);
        let x = out.iter().map(|p| p[0]).fold(0.0, f32::max);
        assert!((x - 2.0).abs() < 1e-5, "{out:?}");
        // All in view: as it was.
        let small = [[0.0, 1.0, -2.0], [0.0, 0.0, -2.0], [1.0, 0.0, -2.0], [1.0, 1.0, -2.0]];
        assert_eq!(clip(small, window, [0.0; 3]), small);
        assert!(clip([[5.0, 1.0, -2.0], [5.0, 0.0, -2.0], [6.0, 0.0, -2.0], [6.0, 1.0, -2.0]], window, [0.0; 3]).is_empty());
    }

    #[test]
    fn faces_give_bedrock_shade() {
        begin(Some(Space::body([0.0; 3], 30.0)), None);
        let (s, c) = 0.6f32.sin_cos();
        // Level, tilted, looking down, and a long thin upright one.
        for dimension in ["minecraft:the_nether", "minecraft:overworld"] {
            enter(dimension);
            for (right, down) in [([1.0, 0.0, 0.0], [0.0, -1.0, 0.0]), ([c, s, 0.0], [s, -c, 0.0]), ([c, 0.0, s], [s * s, -c, -s * c]), ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]), ([0.03, 0.0, 0.0], [0.0, -1.0, 0.0])] {
                let at = |u: f32, v: f32| ([0, 1, 2].map(|k| right[k] * u + down[k] * v), [u, v]);
                let face = [at(0.0, 0.0), at(0.0, 1.0), at(1.0, 1.0), at(1.0, 0.0)];
                let n = facing(face.map(|c| c.0));
                for (how, want) in [(Shade::Flat, LIGHT), (Shade::Full, 1.0), (Shade::Turned, turned(&Space::body([0.0; 3], 30.0), n))] {
                    shade(how);
                    let l = light().unwrap();
                    for q in l.quads(face, n).into_iter().flatten() {
                        let m = cross(sub(q[1].0, q[0].0), sub(q[2].0, q[0].0));
                        let len = dot(m, m).sqrt();
                        let got = l.java(m.map(|v| v / len));
                        // The Nether's one line of light can not be faced from every side.
                        let near = if dimension.contains("nether") { 0.07 } else { 0.01 };
                        assert!((got - want).abs() < near, "{got} for {want}");
                        // The other triangle is the face's own, seen from the same side.
                        assert!(dot(cross(sub(q[2].0, q[0].0), sub(q[3].0, q[0].0)), n) > 0.0);
                    }
                }
            }
        }
        begin(None, None);
    }
}

/// Bedrock's glint colour (`GlintColor`), which the texture is multiplied by.
const GLINT: [f32; 3] = [0.5, 0.25, 0.8];

/// The glint over one face; `uv` in fractions of the texture.
pub fn glint(d: &mut dyn BlockEntityDrawContext, corners: [[f32; 3]; 4], uv: [f32; 4], peak: [f32; 3]) {
    // Bedrock lays the texture twice, and all of it twice: 2 * (2 * peak * GLINT)². Halved here.
    let c = [0, 1, 2].map(|i| (peak[i] * GLINT[i] * std::f32::consts::SQRT_2).min(1.0));
    if let Some(space) = *SPACE.lock().unwrap() {
        fx::glint(&space, corners, uv, c);
        return;
    }
    // A screen shows bits of other pictures along the see-through model's edges.
    if !lit() {
        return;
    }
    // Added, near enough: mixed in at the strength of its brightest channel.
    let color = hand_glint(uv, peak);
    pane(d, corners, color, color.iter().fold(0.0f32, |a, c| a.max(*c)).min(1.0));
}

/// What the glint adds at the middle of `uv`. Bedrock adds it squared (blend source: its own
/// colour).
fn hand_glint(uv: [f32; 4], peak: [f32; 3]) -> [f32; 3] {
    let k = fx::glint_at([(uv[0] + uv[2]) * 0.5, (uv[1] + uv[3]) * 0.5]);
    [0, 1, 2].map(|i| {
        let c = 2.0 * k * (peak[i] * GLINT[i] * std::f32::consts::SQRT_2).min(1.0);
        c * c
    })
}

/// The way a face looks (corners down, then right).
fn facing(c: [[f32; 3]; 4]) -> [f32; 3] {
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let (a, b) = (sub(c[1], c[0]), sub(c[3], c[0]));
    let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
    n.map(|v| v / l)
}

/// Mixes `color` (already times `a`) into a rectangle at strength `a`.
fn pane(d: &mut dyn BlockEntityDrawContext, c: [[f32; 3]; 4], color: [f32; 3], a: f32) {
    let Some(model) = *PANE.lock().unwrap() else { return };
    if a < 0.02 {
        return;
    }
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let len = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let (x, y) = (sub(c[2], c[1]), sub(c[0], c[1]));
    let (lx, ly) = (len(x), len(y));
    if lx < 1e-6 || ly < 1e-6 {
        return;
    }
    let (x, y) = (x.map(|v| v / lx), y.map(|v| v / ly));
    let z = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
    let (axis, angle) = axis_angle([x, y, z]);
    let ch = |v: f32| (v / a * 255.0).round().clamp(0.0, 255.0) as u32;
    let tint = ((a * 255.0).round() as u32) << 24 | ch(color[0]) << 16 | ch(color[1]) << 8 | ch(color[2]);
    let off = z.map(|v| v * 0.0006);
    let light = d.light();
    d.set_light(240 | 240 << 8);
    d.push();
    d.translate([c[1][0] + off[0], c[1][1] + off[1], c[1][2] + off[2]]);
    d.rotate_about(axis, angle, [0.0; 3]);
    d.scale([lx, ly, 1.0]);
    let _ = d.model(model, tint);
    d.pop();
    d.set_light(light);
}

/// A turn given by where it takes the axes, as an axis and degrees.
pub(crate) fn axis_angle(m: [[f32; 3]; 3]) -> ([f32; 3], f32) {
    let angle = ((m[0][0] + m[1][1] + m[2][2] - 1.0) / 2.0).clamp(-1.0, 1.0).acos();
    let v = [m[1][2] - m[2][1], m[2][0] - m[0][2], m[0][1] - m[1][0]];
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-3 {
        return (v.map(|c| c / l), angle.to_degrees());
    }
    if angle < 1.0 {
        return ([0.0, 1.0, 0.0], 0.0);
    }
    // Half a turn: the axis is the longest column of the matrix plus one.
    let i = (0..3).max_by(|&a, &b| m[a][a].total_cmp(&m[b][b])).unwrap_or(0);
    let mut v = m[i];
    v[i] += 1.0;
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    (v.map(|c| c / l), 180.0)
}

/// The solid parts of a face as rectangles [s0, s1, t0, t1] (fractions along and down it).
/// `uv` in fractions of the mask. `single`: texel by texel.
pub fn solid_parts(mask: &crate::Mask, uv: [f32; 4], single: bool) -> Vec<[f32; 4]> {
    let (w, h) = (mask.w as f32, mask.h as f32);
    let (x0, x1, y0, y1) = (uv[0] * w, uv[2] * w, uv[1] * h, uv[3] * h);
    let (xa, xb, ya, yb) = (x0.min(x1), x0.max(x1), y0.min(y1), y0.max(y1));
    if xb - xa < 0.05 || yb - ya < 0.05 {
        let on = mask.solid(((xa + xb) * 0.5).floor() as i64, ((ya + yb) * 0.5).floor() as i64);
        return if on { vec![[0.0, 1.0, 0.0, 1.0]] } else { Vec::new() };
    }
    let s = |x: f32| ((x.clamp(xa, xb) - x0) / (x1 - x0)).clamp(0.0, 1.0);
    let t = |y: f32| ((y.clamp(ya, yb) - y0) / (y1 - y0)).clamp(0.0, 1.0);
    let mut out: Vec<[i64; 4]> = Vec::new();
    for y in (ya + 0.01).floor() as i64..(yb - 0.01).ceil() as i64 {
        let mut x = (xa + 0.01).floor() as i64;
        let end = (xb - 0.01).ceil() as i64;
        while x < end {
            if !mask.solid(x, y) {
                x += 1;
                continue;
            }
            let from = x;
            while x < end && mask.solid(x, y) && !(single && x > from) {
                x += 1;
            }
            // The same run a row up grows down.
            match out.iter_mut().rev().find(|r| !single && r[3] == y && r[0] == from && r[1] == x) {
                Some(r) => r[3] = y + 1,
                None => out.push([from, x, y, y + 1]),
            }
        }
    }
    out.into_iter().map(|r| [s(r[0] as f32), s(r[1] as f32), t(r[2] as f32), t(r[3] as f32)]).collect()
}

/// Lays the glint over the solid parts of a face seen from its front, `uv` in fractions of the
/// texture (`mask`; none: all of it is solid). `tint`: the face's own. `whole`: the face may be
/// left out where this paints all of it, which it then says.
pub fn shine(d: &mut dyn BlockEntityDrawContext, corners: [[f32; 3]; 4], uv: [f32; 4], mask: Option<&crate::Mask>, peak: [f32; 3], tint: u32, whole: bool) -> bool {
    if seen_from_behind(corners) {
        return false;
    }
    let mut all = whole;
    let parts = match mask {
        Some(m) => solid_parts(m, uv, !in_world()),
        None => vec![[0.0, 1.0, 0.0, 1.0]],
    };
    let [tl, bl, br, tr] = corners;
    let at = |s: f32, t: f32| [0, 1, 2].map(|k| (tl[k] * (1.0 - s) + tr[k] * s) * (1.0 - t) + (bl[k] * (1.0 - s) + br[k] * s) * t);
    for [s0, s1, t0, t1] in parts {
        let (u, v) = (|s: f32| uv[0] + (uv[2] - uv[0]) * s, |t: f32| uv[1] + (uv[3] - uv[1]) * t);
        let (part, puv) = ([at(s0, t0), at(s0, t1), at(s1, t1), at(s1, t0)], [u(s0), v(t0), u(s1), v(t1)]);
        // The hand and the screens have no adding pass, but where the texel's colour is known the sum is too:
        // it is painted over the texel whole.
        let texel = mask.filter(|_| !in_world()).and_then(|m| {
            m.color(((puv[0] + puv[2]) * 0.5 * m.w as f32).floor() as i64, ((puv[1] + puv[3]) * 0.5 * m.h as f32).floor() as i64)
        });
        let hand = *HAND.lock().unwrap();
        if let Some(c) = texel {
            brush(d, corners, part, c, tint, hand_glint(puv, peak), hand.as_ref(), whole);
            continue;
        }
        all = false;
        glint(d, part, puv, peak);
    }
    all
}

/// Paints a part of a face in a texel's colour `c` under `tint`, as lit there, with `add` on top:
/// over the face, unless it stands for it (`whole`).
#[allow(clippy::too_many_arguments)]
fn brush(d: &mut dyn BlockEntityDrawContext, face: [[f32; 3]; 4], part: [[f32; 3]; 4], c: [u8; 3], tint: u32, add: [f32; 3], space: Option<&Space>, whole: bool) {
    let lit = match (shaded(), space) {
        // A screen has lights of its own.
        (Shade::Full, _) | (_, None) => 1.0,
        (Shade::Flat, _) => LIGHT,
        (Shade::Turned, Some(s)) => turned(s, facing(face)),
    };
    let light = d.light();
    let lamp = fx::lamp(light);
    let sum = [0, 1, 2].map(|i| (c[i] as f32 / 255.0 * (tint >> (16 - 8 * i) & 0xFF) as f32 / 255.0 * lit * lamp[i] + add[i]).min(1.0));
    let off = facing(face).map(|v| if whole { 0.0 } else if crate::MIRROR_FACES.load(std::sync::atomic::Ordering::Relaxed) { -v * 0.0006 } else { v * 0.0006 });
    let part = part.map(|c| [0, 1, 2].map(|k| c[k] + off[k]));
    let how = shaded();
    shade(Shade::Full);
    d.set_light(240 | 240 << 8);
    let color = sum.iter().fold(0, |t, c| t << 8 | (c * 255.0).round() as u32);
    crate::draw_plain(d, part, color);
    d.set_light(light);
    shade(how);
}

/// The part of a face between fractions `s` along and `t` down it.
fn cut(c: [[f32; 3]; 4], s: [f32; 2], t: [f32; 2]) -> [[f32; 3]; 4] {
    let [tl, bl, br, tr] = c;
    let at = |s: f32, t: f32| [0, 1, 2].map(|k| (tl[k] * (1.0 - s) + tr[k] * s) * (1.0 - t) + (bl[k] * (1.0 - s) + br[k] * s) * t);
    [at(s[0], t[0]), at(s[0], t[1]), at(s[1], t[1]), at(s[1], t[0])]
}

/// Adds the texture `shine` (at `over`, in fractions of it, past which it repeats) to a face
/// where the hand or a screen shows it, texel by texel of the face's own (`mask`, at `uv`).
pub fn gleam(d: &mut dyn BlockEntityDrawContext, corners: [[f32; 3]; 4], uv: [f32; 4], mask: &crate::Mask, tint: u32, over: [f32; 4], shine: &crate::Mask) -> u32 {
    let hand = *HAND.lock().unwrap();
    if hand.is_some() && seen_from_behind(corners) {
        return 0;
    }
    let mut n = 0;
    for [s0, s1, t0, t1] in solid_parts(mask, uv, true) {
        let (s, t) = ((s0 + s1) * 0.5, (t0 + t1) * 0.5);
        let at = |r: [f32; 4], m: &crate::Mask| [(r[0] + (r[2] - r[0]) * s) * m.w as f32, (r[1] + (r[3] - r[1]) * t) * m.h as f32].map(|v| v.floor() as i64);
        let ([x, y], [u, v]) = (at(uv, mask), at(over, shine));
        let Some(c) = mask.color(x, y) else { continue };
        let Some(add) = shine.color(u.rem_euclid(shine.w as i64), v.rem_euclid(shine.h as i64)) else { continue };
        brush(d, corners, cut(corners, [s0, s1], [t0, t1]), c, tint, add.map(|v| v as f32 / 255.0), hand.as_ref(), false);
        n += 1;
    }
    n
}

/// A face cut where its texture (`uv` in fractions of it) starts over.
pub fn turns(corners: [[f32; 3]; 4], uv: [f32; 4]) -> Vec<([[f32; 3]; 4], [f32; 4])> {
    // Where along a side from `a` to `b` a whole number lies, its ends with them.
    let stops = |a: f32, b: f32| {
        let (lo, hi) = (a.min(b), a.max(b));
        let mut v = vec![0.0];
        v.extend((lo.floor() as i32 + 1..=hi.ceil() as i32).map(|i| i as f32).filter(|i| *i > lo + 1e-4 && *i < hi - 1e-4).map(|i| (i - a) / (b - a)));
        v.push(1.0);
        v.sort_by(f32::total_cmp);
        v
    };
    let (across, down) = (stops(uv[0], uv[2]), stops(uv[1], uv[3]));
    let mix = |a: f32, b: f32, f: f32| a + (b - a) * f;
    let mut out = Vec::new();
    for t in down.windows(2) {
        for s in across.windows(2) {
            out.push((cut(corners, [s[0], s[1]], [t[0], t[1]]), [mix(uv[0], uv[2], s[0]), mix(uv[1], uv[3], t[0]), mix(uv[0], uv[2], s[1]), mix(uv[1], uv[3], t[1])]));
        }
    }
    out
}

/// `shine` for what is drawn as a model of its own.
pub fn sheen(space: &Space, corners: [[f32; 3]; 4], uv: [f32; 4], mask: Option<&crate::Mask>, peak: [f32; 3]) {
    if seen_from_behind(corners) {
        return;
    }
    let c = [0, 1, 2].map(|i| (peak[i] * GLINT[i] * std::f32::consts::SQRT_2).min(1.0));
    let [tl, bl, br, tr] = corners;
    let at = |s: f32, t: f32| [0, 1, 2].map(|k| (tl[k] * (1.0 - s) + tr[k] * s) * (1.0 - t) + (bl[k] * (1.0 - s) + br[k] * s) * t);
    let (u, v) = (|s: f32| uv[0] + (uv[2] - uv[0]) * s, |t: f32| uv[1] + (uv[3] - uv[1]) * t);
    for [s0, s1, t0, t1] in mask.map_or_else(|| vec![[0.0, 1.0, 0.0, 1.0]], |m| solid_parts(m, uv, false)) {
        fx::glint(space, [at(s0, t0), at(s0, t1), at(s1, t1), at(s1, t0)], [u(s0), v(t0), u(s1), v(t1)], c);
    }
}

/// How a face of an inside-out bone shows: from its front only (the far side of a rim round the
/// model), unless its material shows both sides, which turns it to the viewer. None: not at all.
pub fn inner(f: &Flags, c: [[f32; 3]; 4], uv: [f32; 4]) -> Option<([[f32; 3]; 4], [f32; 4])> {
    let both = f.both && !f.outline;
    // A screen has no eye: there the draw itself leaves out what is turned away.
    let away = if lit() { seen_from_behind(c) } else { both };
    match (away, both) {
        (false, _) => Some((c, uv)),
        (true, true) => Some(([c[3], c[2], c[1], c[0]], [uv[2], uv[1], uv[0], uv[3]])),
        (true, false) => None,
    }
}

/// Whether the viewer sees the back of a face of the current draw (corners top left, bottom left,
/// bottom right, top right from its front).
pub fn seen_from_behind(c: [[f32; 3]; 4]) -> bool {
    let eye = *EYE.lock().unwrap();
    // A mirrored draw's faces come wound the other way.
    behind(eye, c) != crate::MIRROR_FACES.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn behind(eye: Option<[f32; 3]>, c: [[f32; 3]; 4]) -> bool {
    let Some(eye) = eye else { return false };
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let (a, b, t) = (sub(c[1], c[0]), sub(c[3], c[0]), sub(eye, c[0]));
    let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    n[0] * t[0] + n[1] * t[1] + n[2] * t[2] < 0.0
}
