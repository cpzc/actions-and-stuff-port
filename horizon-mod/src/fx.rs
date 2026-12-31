//! Draws the pack's particle effects (`engine/particle.rs` simulates them) in the world: textured
//! quads through the mod's own render pipelines, one blended and one additive per texture sheet.

use crate::geo::Mat4;
use crate::molang::{Host as Script, Value};
use crate::pack::Pack;
use crate::particle::{Blend, Eye, Place, Quad, Start, System, World};
use crate::runner::{self, Fired, Runner};
use mod_api::{ClientHost, Identifier, PackType};
use mod_api::{Camera, LevelRef, LightLayer, PipelineBlend, PipelineQuad, PipelineTexture, RenderPipeline, RenderPipelineRef, WorldDepth};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use crate::molang::FxMap;
use std::time::Instant;

/// A sheet's width and height (`FX_SIDE` in tools/bundle_pack.py).
const SIDE: f64 = 1024.0;

/// Part of a texture: where it was (x, y, w, h) and where it is (sheet, x, y).
struct Piece {
    from: [f64; 4],
    sheet: usize,
    to: [f64; 2],
}

struct Fx {
    sys: System,
    pack: Option<Arc<Pack>>,
    textures: FxMap<String, ([f64; 2], Vec<Piece>)>,
    /// The last light `layer` was given, its colour, and the `day` it was worked out in.
    lamp: (u32, f32, [f32; 3]),
    /// Per sheet: blended, additive.
    pipes: Vec<[Option<RenderPipelineRef>; 2]>,
    last: Instant,
    /// Per entity: its last two tick positions.
    tracks: HashMap<u32, ([[f64; 3]; 2], u32)>,
    logged: std::collections::BTreeSet<String>,
    dimension: String,
    /// This frame's layers over entities (`layer`, `glint`).
    layers: Vec<Layer>,
    glint: Option<RenderPipelineRef>,
    /// The sky's brightness, for `layer`.
    day: f32,
}

#[derive(Clone)]
enum Paint {
    Glint,
    /// Sheet, and added rather than mixed in.
    Sheet(usize, bool),
}

/// Which layers go first: lines, what covers them, what shines on that, then all else.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
pub enum Turn {
    Line,
    Shine,
    Over,
    Glow,
}

#[derive(Clone)]
pub struct Layer {
    turn: Turn,
    /// In the hand's space, which moves with the camera until it is drawn.
    hand: bool,
    paint: Paint,
    corners: [[f64; 3]; 4],
    uv: [f32; 4],
    color: [f32; 4],
}

static FX: Mutex<Option<Fx>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Fx) -> R) -> R {
    let mut g = FX.lock().unwrap_or_else(|p| p.into_inner());
    f(g.get_or_insert_with(|| Fx {
        sys: System::default(),
        pack: None,
        textures: FxMap::default(),
        lamp: (u32::MAX, 0.0, [1.0; 3]),
        pipes: Vec::new(),
        last: Instant::now(),
        tracks: HashMap::new(),
        logged: Default::default(),
        dimension: String::new(),
        layers: Vec::new(),
        glint: None,
        day: 1.0,
    }))
}

fn sheets() -> usize {
    crate::settings::registered().get("sheets").and_then(|n| n.as_f64()).unwrap_or(0.0) as usize
}

fn pipe_id(sheet: usize, add: bool) -> Option<Identifier> {
    Identifier::from_parts(crate::NS, &format!("fx_{sheet:02}{}", if add { "_add" } else { "" })).ok()
}

pub fn register(event: &mut mod_api::RegisterRenderPipelinesEvent<'_>) {
    if let Ok(id) = Identifier::from_parts(crate::NS, "glint") {
        event.pipelines.push(RenderPipeline::new(id.clone(), id, PipelineBlend::Additive, WorldDepth::Tested).optional());
    }
    let Ok(shader) = Identifier::from_parts(crate::NS, "fx") else { return };
    for sheet in 0..sheets() {
        let Ok(sprite) = Identifier::from_parts(crate::NS, &format!("block/fx_{sheet:02}")) else { continue };
        for (add, blend) in [(false, PipelineBlend::Translucent), (true, PipelineBlend::Additive)] {
            let Some(id) = pipe_id(sheet, add) else { continue };
            event.pipelines.push(RenderPipeline::new(id, shader.clone(), blend, WorldDepth::Tested).optional().textured(PipelineTexture::Sprite(sprite.clone())));
        }
    }
}

/// Finds the pipelines again: every resource reload makes the old handles stale.
pub fn resolve(host: &dyn ClientHost) {
    let get = |sheet, add| {
        let r = host.render_assets().render_pipeline(&pipe_id(sheet, add)?);
        if let Err(e) = &r {
            crate::debug(&format!("particle pipeline {sheet} additive {add}: {e:?}"));
        }
        r.ok()
    };
    let pipes: Vec<_> = (0..sheets()).map(|s| [get(s, false), get(s, true)]).collect();
    crate::debug(&format!("particle pipelines: {} of {}", pipes.iter().flatten().flatten().count(), pipes.len() * 2));
    let glint = Identifier::from_parts(crate::NS, "glint").ok().and_then(|id| host.render_assets().render_pipeline(&id).ok());
    *BITS.lock().unwrap_or_else(|p| p.into_inner()) = Some(Bits::read(host));
    with(|fx| {
        fx.pipes = pipes;
        fx.glint = glint;
    });
}

/// Reads where each particle texture lies on the sheets.
pub fn load(host: &dyn ClientHost) {
    let Some(bytes) = Identifier::from_parts(crate::NS, "ans/fx.json").ok().and_then(|id| host.resource(PackType::ClientResources, &id)) else { return };
    load_text(&String::from_utf8_lossy(&bytes));
}

/// The particle sheets' index out of its file.
pub fn load_text(text: &str) {
    let Ok(j) = crate::json::from_str(text) else { return };
    let mut textures = FxMap::default();
    for (name, v) in j.as_object().into_iter().flat_map(|m| m.iter()) {
        let Some([w, h, pieces]) = v.as_array().and_then(|a| a.get(..3)) else { continue };
        let pieces = pieces.as_array().into_iter().flatten().filter_map(|p| {
            let n: Vec<f64> = p.as_array()?.iter().filter_map(|n| n.as_f64()).collect();
            (n.len() == 7).then(|| Piece { from: [n[0], n[1], n[2], n[3]], sheet: n[4] as usize, to: [n[5], n[6]] })
        });
        textures.insert(name.to_string(), ([w.as_f64().unwrap_or(1.0), h.as_f64().unwrap_or(1.0)], pieces.collect()));
    }
    crate::debug(&format!("{} particle textures", textures.len()));
    with(|fx| fx.textures = textures);
}

/// Where a draw context stands in the world: its axes (as columns) and origin.
#[derive(Clone, Copy)]
pub struct Space {
    axes: [[f64; 3]; 3],
    origin: [f64; 3],
    /// What the context's z is multiplied by (`Space::view`).
    depth: f64,
    hand: bool,
    /// Radians the hand is turned about x, after y (`SWAY`).
    sway: [f64; 2],
}

impl Space {
    /// At an entity's feet, turned with its body.
    pub fn body(origin: [f64; 3], yaw: f64) -> Space {
        let (s, c) = yaw.to_radians().sin_cos();
        Space { axes: [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]], origin, depth: 1.0, hand: false, sway: [0.0; 2] }
    }

    /// The first-person hand's view space. The hand has its own 70 degree lens, so the depth is
    /// changed to look the same, in place and size, through the world's.
    pub fn view(cam: &Camera) -> Space {
        let v = cam.view.map(|n| n as f64);
        let lens = cam.projection[5].abs() as f64 * 35f64.to_radians().tan();
        Space { axes: [0, 1, 2].map(|i| [v[i], v[4 + i], v[8 + i]]), origin: cam.position, depth: if lens > 0.01 { lens } else { 1.0 }, hand: true, sway: sway(cam) }
    }

    /// A point of the hand's context as the world's lens sees it, before the view's turn.
    fn held(&self, c: [f64; 3]) -> [f64; 3] {
        let v = self.swayed(c);
        [v[0], v[1], v[2] * self.depth]
    }

    fn swayed(&self, c: [f64; 3]) -> [f64; 3] {
        let ((sx, cx), (sy, cy)) = (self.sway[0].sin_cos(), self.sway[1].sin_cos());
        let [x, y, z] = [c[0] * cy + c[2] * sy, c[1], c[2] * cy - c[0] * sy];
        [x, y * cx - z * sx, y * sx + z * cx]
    }

    /// A direction of the context in the world, one long.
    pub fn turned_normal(&self, n: [f32; 3]) -> [f32; 3] {
        let w = self.turn(n.map(|c| c as f64));
        let l = w.iter().map(|c| c * c).sum::<f64>().sqrt().max(1e-9);
        w.map(|c| (c / l) as f32)
    }

    /// A direction of the world in the context.
    pub fn unturned(&self, n: [f32; 3]) -> [f32; 3] {
        self.axes.map(|a| (0..3).map(|i| a[i] * n[i] as f64).sum::<f64>() as f32)
    }

    fn turn(&self, v: [f64; 3]) -> [f64; 3] {
        [0, 1, 2].map(|i| (0..3).map(|k| self.axes[k][i] * v[k]).sum())
    }

    pub fn origin(&self) -> [f64; 3] {
        self.origin
    }

    /// The frame `m`, from pixels to the context's space, as a model instance's transform (a
    /// model has 16 pixels to its block).
    pub fn turned(&self, m: &Mat4) -> [f32; 12] {
        let mut out = [0.0; 12];
        for c in 0..4 {
            let v = self.turn([0, 1, 2].map(|r| m.0[c][r] as f64));
            for r in 0..3 {
                out[r * 4 + c] = v[r] as f32 * if c < 3 { 16.0 } else { 1.0 };
            }
        }
        out
    }

    /// The frame `m` (to the context's space) as an emitter's place.
    fn place(&self, m: &Mat4) -> Place {
        let o = m.point([0.0; 3]).map(|n| n as f64);
        let at = self.turn(self.held(o));
        let cols = [0, 1, 2].map(|c| {
            let v = self.turn(self.swayed([0, 1, 2].map(|r| m.0[c][r] as f64)));
            let l = v.iter().map(|n| n * n).sum::<f64>().sqrt().max(1e-9);
            v.map(|n| n / l)
        });
        Place { pos: [0, 1, 2].map(|i| self.origin[i] + at[i]), rot: [0, 1, 2].map(|r| [0, 1, 2].map(|c| cols[c][r])) }
    }
}

/// `LocalPlayer.xBob` and `yBob` as they were and are: the hand lags behind a turning view. The
/// game turns the hand's context by a tenth of the gap, which what is drawn apart from it needs too.
static SWAY: Mutex<Option<[[f64; 2]; 2]>> = Mutex::new(None);

fn short_way(degrees: f64) -> f64 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

/// Once a client tick, with the player's pitch and yaw.
pub fn follow(pitch: f64, yaw: f64) {
    let mut s = SWAY.lock().unwrap();
    let [_, was] = s.unwrap_or([[pitch, yaw]; 2]);
    *s = Some([was, [was[0] + (pitch - was[0]) * 0.5, was[1] + short_way(yaw - was[1]) * 0.5]]);
}

fn sway(cam: &Camera) -> [f64; 2] {
    let Some([was, is]) = *SWAY.lock().unwrap() else { return [0.0; 2] };
    let [x, y] = [0, 1].map(|i| was[i] + (is[i] - was[i]) * cam.partial_tick as f64);
    [(cam.pitch as f64 - x) * 0.1, short_way(cam.yaw as f64 - y) * 0.1].map(f64::to_radians)
}

/// How bright the glint is at `uv` (fractions of the texture) now: two bands crossing at a slant,
/// as Bedrock lays its glint texture twice. The same sum as shaders/pipeline/glint.wgsl.
pub fn glint_at(uv: [f32; 2]) -> f32 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let t = START.get_or_init(Instant::now).elapsed().as_secs_f32();
    let band = |turn: f32, speed: f32| {
        let (s, c) = turn.to_radians().sin_cos();
        let u = uv[0] * c - uv[1] * s + t * speed;
        1.0 - (2.0 * (u - u.floor()) - 1.0).abs()
    };
    0.1 + 0.45 * (band(-50.0, 0.33) + band(10.0, -0.21))
}

/// The colour a packed light gives what it falls on.
pub fn lamp(light: u32) -> [f32; 3] {
    with(|fx| lightmap((light >> 8 & 0xFF) as f32 / 240.0, (light & 0xFF) as f32 / 240.0, fx.day))
}

/// The viewer's eye in a context's own space.
pub fn eye_in(space: &Space) -> Option<[f32; 3]> {
    let eye = (*EYE.lock().unwrap())?;
    let d = [0, 1, 2].map(|i| eye[i] - space.origin[i]);
    Some([0, 1, 2].map(|k| (0..3).map(|i| space.axes[k][i] * d[i]).sum::<f64>() as f32))
}

static EYE: Mutex<Option<[f64; 3]>> = Mutex::new(None);

fn world(space: &Space, corners: [[f32; 3]; 4]) -> [[f64; 3]; 4] {
    corners.map(|c| {
        let v = space.turn(c.map(|n| n as f64));
        [0, 1, 2].map(|i| space.origin[i] + v[i])
    })
}

/// Lays the glint over a face, `uv` in fractions of its texture.
pub fn glint(space: &Space, corners: [[f32; 3]; 4], uv: [f32; 4], color: [f32; 3]) {
    let corners = world(space, corners);
    with(|fx| fx.layers.push(Layer { turn: Turn::Glow, hand: false, paint: Paint::Glint, corners, uv, color: [color[0], color[1], color[2], 1.0] }));
}

/// Counts down the frames since an outline was in view.
static LINES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(30);

/// Whether outlines were in view lately: else nothing needs drawing over them (`Turn::Over`).
pub fn lined() -> bool {
    LINES.load(std::sync::atomic::Ordering::Relaxed) > 0
}

/// Lays a texture over a face, added or mixed in. False when the texture is on no sheet.
#[allow(clippy::too_many_arguments)]
pub fn layer(space: &Space, corners: [[f32; 3]; 4], uv: [f32; 4], texture: &str, color: [f32; 4], light: Option<u32>, turn: Turn, add: bool, cull: bool) -> bool {
    with(|fx| {
        let Some((size, pieces)) = fx.textures.get(texture) else { return false };
        if cull && crate::glow::behind(eye_in(space), corners) {
            return true;
        }
        let Some((sheet, uv)) = on_sheet(*size, pieces, uv.map(|n| n as f64)) else { return true };
        let mut color = color;
        if let Some(l) = light {
            // Whole models share one light.
            if (fx.lamp.0, fx.lamp.1) != (l, fx.day) {
                fx.lamp = (l, fx.day, lightmap((l >> 8 & 0xFF) as f32 / 240.0, (l & 0xFF) as f32 / 240.0, fx.day));
            }
            let k = fx.lamp.2;
            for i in 0..3 {
                color[i] *= k[i];
            }
        }
        let hand = space.hand;
        let corners = if hand { corners.map(|c| space.held(c.map(|n| n as f64))) } else { world(space, corners) };
        fx.layers.push(Layer { turn, hand, paint: Paint::Sheet(sheet, add), corners, uv: uv.map(|n| n as f32), color });
        true
    })
}

/// Whether the pack's sheets have this picture.
pub fn has(texture: &str) -> bool {
    with(|fx| fx.textures.contains_key(texture))
}

/// How many layers this frame has so far.
pub fn layers_len() -> usize {
    with(|fx| fx.layers.len())
}

/// A copy of the layers added since there were `from`.
pub fn layers_since(from: usize) -> Vec<Layer> {
    with(|fx| fx.layers.get(from..).map(<[Layer]>::to_vec).unwrap_or_default())
}

/// Adds `layers` again, moved by `by`.
pub fn repeat(layers: &[Layer], by: [f64; 3]) {
    with(|fx| {
        fx.layers.extend(layers.iter().map(|l| {
            let mut l = l.clone();
            for c in &mut l.corners {
                *c = [c[0] + by[0], c[1] + by[1], c[2] + by[2]];
            }
            l
        }))
    })
}

static TICK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Once a client tick, for `smooth`.
pub fn tick() {
    TICK.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// `pos` (which moves once a tick) smoothed over the frames in between.
pub fn smooth(id: u32, pos: [f64; 3], partial: f64) -> [f64; 3] {
    with(|fx| {
        let now = TICK.load(std::sync::atomic::Ordering::Relaxed);
        let (t, seen) = fx.tracks.entry(id).or_insert(([pos; 2], now));
        // Also when it stands still, or it would swing between its last two places for good.
        if *seen != now {
            *t = [t[1], pos];
            *seen = now;
        } else {
            t[1] = pos;
        }
        let far = (0..3).any(|i| (t[1][i] - t[0][i]).abs() > 4.0);
        if far { pos } else { [0, 1, 2].map(|i| t[0][i] + (t[1][i] - t[0][i]) * partial.clamp(0.0, 1.0)) }
    })
}

/// The level as the simulation reads it, each block once a frame.
struct Blocks<'a> {
    host: &'a dyn ClientHost,
    level: Option<LevelRef>,
    seen: RefCell<HashMap<[i32; 3], Vec<[f64; 6]>>>,
}

impl<'a> Blocks<'a> {
    fn new(host: &'a dyn ClientHost) -> Self {
        Blocks { host, level: host.level(host.dimension()), seen: Default::default() }
    }

    /// The colour the light at `p` gives, as Java's light map makes it at default brightness.
    fn light(&self, p: [f64; 3], day: f32) -> [f32; 3] {
        let Some(l) = self.level else { return [1.0; 3] };
        let at = p.map(|c| c.floor() as i32);
        let level = |layer| l.brightness(self.host, layer, at).unwrap_or(15).clamp(0, 15) as f32 / 15.0;
        lightmap(level(LightLayer::Block), level(LightLayer::Sky), day)
    }
}

/// Java's light map at default brightness, from block and sky light (0 to 1).
fn lightmap(block: f32, sky: f32, day: f32) -> [f32; 3] {
    let curve = |f: f32| f / (4.0 - 3.0 * f);
    let (block, sky) = (curve(block.clamp(0.0, 1.0)) * 1.4, curve(sky.clamp(0.0, 1.0)) * day);
    let lamp = [block, block * ((block * 0.6 + 0.4) * 0.6 + 0.4), block * (block * block * 0.6 + 0.4)];
    lamp.map(|c| {
        let c = ((c + sky) * 0.96 + 0.03).clamp(0.0, 1.0);
        (c + 1.0 - (1.0 - c).powi(4)) * 0.5
    })
}

impl World for Blocks<'_> {
    fn boxes(&self, pos: [i32; 3], out: &mut Vec<[f64; 6]>) {
        let mut seen = self.seen.borrow_mut();
        // Not `LevelRef::block_shape`, which answers only on the server.
        out.extend(seen.entry(pos).or_insert_with(|| self.host.block_collision(pos)).iter().copied());
    }

    fn block(&self, pos: [i32; 3]) -> String {
        self.level.and_then(|l| l.block(self.host, pos)).map(|k| k.id(self.host).to_string()).unwrap_or_default()
    }
}

fn eye(cam: &Camera) -> Eye {
    Eye { pos: cam.position, yaw: cam.yaw as f64, pitch: cam.pitch as f64 }
}

/// Starts the particles `r`'s animations reached and moves those of `owner` on by `dt`. `base`
/// is the draw's matrix from model pixels to its context, `space` that context in the world,
/// `drawn` the geometries drawn. `eye`: the player's own frame, where what names no locator
/// starts at the eyes (Bedrock's position of a player; a mob's is its feet).
#[allow(clippy::too_many_arguments)]
pub fn run(host: &dyn ClientHost, r: &Runner, owner: u64, fired: Vec<Fired>, pose: &crate::pose::Pose, drawn: &[&str], base: &Mat4, space: &Space, eye_of: Option<(&Mat4, &Space)>, game: &mut dyn Script, dt: f64) {
    with(|fx| {
        if fired.is_empty() && !fx.sys.owns(owner) {
            return;
        }
        let Some(cam) = host.camera() else { return };
        let pack = r.pack().clone();
        let whole = match eye_of {
            Some((base, space)) => {
                let mut p = space.place(base);
                p.pos[1] += 1.62;
                p
            }
            None => space.place(base),
        };
        let place = |name: Option<&str>| {
            let m = name.and_then(|n| runner::locate(&pack, r.def(), pose, drawn, n));
            m.map_or(whole.clone(), |m| space.place(&base.mul(&m)))
        };
        // In effects Bedrock gives a player's place at the eyes.
        let mut at = eye_of.map_or(space, |(_, s)| s).origin;
        if r.def().identifier == "minecraft:player" {
            at[1] += 1.62;
        }
        let game = &mut Placed { game, at };
        fx.sys.keep(owner, r.alive());
        for f in fired {
            if fx.logged.insert(f.id.clone()) {
                crate::debug(&format!("particle {} at {:?}", f.id, f.locator));
            }
            let place = place(f.locator.as_deref());
            fx.sys.start(&pack, Start { effect: f.id, owner, tag: f.tag, locator: f.locator, bound: f.bind, vars: f.vars, place });
        }
        fx.sys.update(owner, dt, &eye(&cam), &pack, game, &Blocks::new(host), &mut |name| Some(place(name)));
        fx.pack = Some(pack);
    });
}

/// Rain hitting the ground: the pack's splashes in place of Java's (whose sprite the bundler
/// empties), once a tick on random spots within 10 blocks, as `LevelRenderer.tickRain` picks them.
pub fn rain(host: &dyn ClientHost) {
    const EFFECT: &str = "oreville_ans:qhbvmn";
    const OWNER: u64 = u64::MAX;
    let Some(level) = host.level(host.dimension()) else { return };
    if level.is_raining(host) != Some(true) || host.is_paused() {
        return;
    }
    let Some(cam) = host.camera() else { return };
    let Some(pack) = crate::LOADED.lock().unwrap().as_ref().map(|l| l.pack.clone()) else { return };
    if !pack.particles.contains_key(EFFECT) {
        return;
    }
    let mut spots = Vec::new();
    for _ in 0..24 {
        let x = cam.position[0] + crate::random() * 20.0 - 10.0;
        let z = cam.position[2] + crate::random() * 20.0 - 10.0;
        let (top, bottom) = ([x, cam.position[1] + 10.0, z], [x, cam.position[1] - 10.0, z]);
        // `is_raining_at` answers only on the server.
        let Some(hit) = level.clip(host, top, bottom, mod_api::ClipBlock::Collider, mod_api::ClipFluid::Any) else { continue };
        let y = hit.location[1];
        let above = [x.floor() as i32, (y + 0.01).floor() as i32, z.floor() as i32];
        if hit.miss || hit.inside || level.can_see_sky(host, above) != Some(true) || level.precipitation_at(host, above) != Some(mod_api::BiomePrecipitation::Rain) {
            continue;
        }
        spots.push([x, y + 0.15, z]);
    }
    with(|fx| {
        for pos in spots {
            let place = Space::body(pos, 0.0).place(&Mat4::IDENTITY);
            fx.sys.start(&pack, Start { effect: EFFECT.into(), owner: OWNER, tag: 0, locator: None, bound: false, vars: Default::default(), place });
        }
        fx.pack = Some(pack);
    });
}

/// How a particle of the game's becomes one of the pack's effects.
#[derive(Clone, Copy, PartialEq)]
enum How {
    /// One particle each.
    One,
    /// One each, flying the way the game sent it.
    Toward,
    /// The game sends many at once where Bedrock starts one emitter: once in so many seconds
    /// within so many blocks.
    Once(f64, f64),
}

/// The game's particle, the pack's effect and how. A name may come twice, told apart by where
/// it is (`Swap::effect`).
const SWAPS: [(&str, &str, How); 32] = [
    // Bedrock's own code plays the pack's blast for every explosion, at the size and speed that
    // the pack gives the dragon's.
    ("explosion", "minecraft:dragon_death_explosion_emitter", How::Once(0.0, 0.0)),
    ("explosion_emitter", "minecraft:dragon_death_explosion_emitter", How::Once(0.0, 0.0)),
    ("campfire_cosy_smoke", "minecraft:campfire_smoke_particle", How::One),
    ("campfire_signal_smoke", "minecraft:campfire_tall_smoke_particle", How::One),
    ("small_flame", "minecraft:candle_flame_particle", How::One),
    ("heart", "minecraft:heart_particle", How::One),
    ("happy_villager", "minecraft:villager_happy", How::One),
    ("portal", "minecraft:mob_portal", How::One),
    ("portal", "minecraft:end_chest", How::Once(0.1, 0.8)),
    ("portal", "minecraft:portal_east_west", How::Once(0.05, 0.8)),
    ("portal", "minecraft:portal_north_south", How::Once(0.05, 0.8)),
    ("reverse_portal", "minecraft:portal_reverse_particle", How::One),
    ("enchant", "minecraft:enchanting_table_particle", How::Toward),
    ("entity_effect", "minecraft:mobspell_emitter", How::One),
    ("effect", "minecraft:splash_spell_emitter", How::Once(0.5, 3.0)),
    ("instant_effect", "minecraft:splash_spell_emitter", How::Once(0.5, 3.0)),
    ("crit", "minecraft:critical_hit_emitter", How::Once(0.25, 2.5)),
    ("crit", "minecraft:basic_crit_particle", How::One),
    ("totem_of_undying", "minecraft:totem_particle", How::Once(2.0, 4.0)),
    ("dragon_breath", "minecraft:dragon_breath_trail", How::One),
    ("splash", "minecraft:water_splash_particle_manual", How::One),
    ("fishing", "minecraft:water_wake_particle", How::One),
    ("glow", "minecraft:glow_particle", How::One),
    ("firefly", "minecraft:firefly_particle", How::One),
    ("noxious_gas", "minecraft:noxious_gas_particle", How::Once(0.5, 0.8)),
    ("sulfur_bubbles", "minecraft:sulfur_bubble_particle", How::Once(4.0, 3.0)),
    ("sulfur_cube_goo", "minecraft:sulfur_cube_goo", How::Once(0.5, 1.0)),
    ("red_poplar_leaves", "minecraft:red_poplar_leaves_particle", How::One),
    ("orange_poplar_leaves", "minecraft:orange_poplar_leaves_particle", How::One),
    ("yellow_poplar_leaves", "minecraft:yellow_poplar_leaves_particle", How::One),
    ("pause_mob_growth", "minecraft:pause_mob_growth", How::Once(0.5, 2.0)),
    ("reset_mob_growth", "minecraft:reset_mob_growth", How::Once(0.5, 2.0)),
];

/// An ender dragon without health.
const DYING: &str = "dying dragon";
/// One on its last flight, to where it dies.
const FADING: &str = "fading dragon";
/// Next to these an `explosion` is a puff, not a blast.
const PUFFS: [(&str, f64); 2] = [("minecraft:shulker_bullet", 2.5), ("minecraft:mooshroom", 2.5)];

/// Particles that are the pack's only next to one of these: the entity, the game's particle, the
/// pack's effect, how near, and how. The first that fits counts, before `SWAPS`.
const TRAILS: [(&str, &str, &str, f64, How); 12] = [
    // A dying dragon's puffs are blank in the pack until it bursts.
    (DYING, "explosion", "minecraft:dragon_dying_explosion", 12.0, How::One),
    (DYING, "explosion_emitter", "minecraft:dragon_death_explosion_emitter", 12.0, How::Once(0.0, 0.0)),
    (FADING, "explosion", "minecraft:dragon_dying_explosion", 12.0, How::One),
    (FADING, "explosion_emitter", "minecraft:dragon_dying_explosion", 12.0, How::One),
    ("minecraft:shulker_bullet", "end_rod", "minecraft:shulker_bullet", 1.5, How::One),
    ("minecraft:phantom", "mycelium", "minecraft:phantom_trail", 5.0, How::One),
    ("minecraft:arrow", "entity_effect", "minecraft:arrow_spell_emitter", 1.5, How::One),
    ("minecraft:arrow", "effect", "minecraft:arrow_spell_emitter", 1.5, How::One),
    ("minecraft:ravager", "poof", "minecraft:knockback_roar_particle", 1.6, How::Once(1.0, 3.0)),
    ("minecraft:dragon_fireball", "dragon_breath", "minecraft:dragon_breath_trail", 2.0, How::One),
    ("minecraft:area_effect_cloud", "dragon_breath", "minecraft:dragon_breath_lingering", 7.0, How::One),
    ("minecraft:ender_dragon", "dragon_breath", "minecraft:dragon_breath_fire", 16.0, How::One),
];

struct Swap {
    java: &'static str,
    /// What it is next to one of `TRAILS`.
    trail: Option<(&'static str, How)>,
    pos: [f64; 3],
    vel: [f64; 3],
    color: [f32; 4],
}

#[derive(Default)]
struct Swaps {
    /// The game's particles whose effect the pack has.
    known: Vec<&'static str>,
    /// Where the entities of `TRAILS` are, and the arrows.
    near: Vec<(&'static str, [f64; 3])>,
    asked: Vec<Swap>,
    /// Blocks that broke: name, place and tint.
    broken: Vec<(String, [i32; 3], u32, f64)>,
    /// Those of `TRAILS` the pack has.
    trails: Vec<&'static str>,
    /// Whether the pack has `BREAK`.
    breaks: bool,
    /// What `How::Once` started lately.
    lately: Vec<(&'static str, [f64; 3], Instant)>,
}

static SWAPPED: Mutex<Option<Swaps>> = Mutex::new(None);

/// Whether the pack has its own `minecraft:death_explosion_emitter`.
static BLANK_DEATHS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn blank_deaths() -> bool {
    BLANK_DEATHS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Where a dying dragon was last drawn.
static DIES: Mutex<Option<([f64; 3], Instant)>> = Mutex::new(None);

pub(crate) fn dies(at: [f64; 3]) {
    *DIES.lock().unwrap_or_else(|p| p.into_inner()) = Some((at, Instant::now()));
}

fn apart(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// The game is about to make a particle (src/mixins/add_particle.rs): true when the pack has an
/// effect for it, which `swapped` starts instead.
pub fn swap(java: &str, pos: [f64; 3], vel: [f64; 3], color: [f32; 4], eye: [f64; 3], level: u8, far: bool) -> bool {
    if crate::mod_off() {
        return false;
    }
    let mut g = SWAPPED.lock().unwrap_or_else(|p| p.into_inner());
    let Some(s) = g.as_mut() else { return false };
    if java == "explosion" && s.near.iter().any(|n| PUFFS.iter().any(|p| p.0 == n.0 && apart(n.1, pos) < p.1)) {
        return false;
    }
    let trail = TRAILS.iter().find(|t| t.1 == java && s.trails.contains(&t.2) && match t.0 {
        // The game keeps the dragon's clouds to itself, but only their breath lies still.
        "minecraft:area_effect_cloud" => vel == [0.0; 3],
        DYING if DIES.lock().unwrap_or_else(|p| p.into_inner()).is_some_and(|(at, when)| when.elapsed().as_secs_f64() < 1.0 && apart(at, pos) < t.3) => true,
        near => s.near.iter().any(|n| n.0 == near && apart(n.1, pos) < t.3),
    });
    let Some(java) = trail.map(|t| t.1).or_else(|| s.known.iter().copied().find(|k| *k == java)) else { return false };
    // As the game's own: within 32 blocks unless it is one to be seen from afar, and fewer or
    // none as the Particles option says.
    let thinned = level >= 2 || (level == 1 && crate::random() < 1.0 / 3.0);
    if (far || (apart(pos, eye) <= 32.0 && !thinned)) && s.asked.len() < 1024 {
        // Java fills a cloud with several times what Bedrock does.
        if trail.is_none_or(|t| t.0 != "minecraft:area_effect_cloud") || crate::random() < 0.2 {
            s.asked.push(Swap { java, trail: trail.map(|t| (t.2, t.4)), pos, vel, color });
        }
    }
    true
}

/// What a block breaks into (`minecraft:block_destruct`, which Bedrock's own code gives a
/// strength of 4, half a block's reach and full speed, going by pictures of it).
const BREAK: &str = "minecraft:block_destruct";

/// A block breaks (src/mixins/destroy_bits.rs): true when `swapped` starts the pack's burst.
pub fn broke(block: &str, pos: [i32; 3], tint: u32, eye: [f64; 3], level: u8) -> bool {
    if crate::mod_off() {
        return false;
    }
    let mut g = SWAPPED.lock().unwrap_or_else(|p| p.into_inner());
    let Some(s) = g.as_mut().filter(|s| s.breaks) else { return false };
    let near = apart(pos.map(|c| c as f64 + 0.5), eye) <= 32.0;
    if near && level < 2 && s.broken.len() < 64 {
        // As many bits as its cube: on Decreased the game leaves a third of them out.
        s.broken.push((block.to_string(), pos, tint, if level == 1 { 3.5 } else { 4.0 }));
    }
    true
}

fn burst(host: &dyn ClientHost, block: &str, tint: u32, intensity: f64) -> Option<crate::molang::Vars> {
    let mut g = BITS.lock().unwrap_or_else(|p| p.into_inner());
    if g.as_ref().is_none_or(|b| b.version != host.block_sprites_version()) {
        *g = Some(Bits::read(host));
    }
    let bits = g.as_ref()?;
    let n = *bits.named.get(block.trim_start_matches("minecraft:"))?;
    let c = |s: u32| (tint >> s & 255) as f64 / 255.0;
    let mut vars = crate::molang::Vars::default();
    for (k, v) in [
        ("emitter_intensity", Value::Num(intensity)),
        ("emitter_radius", Value::Num(0.5)),
        ("velocity_scalar", Value::Num(1.0)),
        ("emitter_texture_coordinate", Value::Rgba([n as f64 + 1.0, 0.0, 0.0, 0.0])),
        ("emitter_texture_size", Value::Rgba([1.0, 1.0, 0.0, 0.0])),
        ("color", Value::Rgba([c(16), c(8), c(0), 1.0])),
    ] {
        vars.insert(k.into(), v);
    }
    Some(vars)
}

/// Once a client tick: starts the pack's effects for the particles `swap` took.
pub fn swapped(host: &dyn ClientHost) {
    let Some(pack) = crate::LOADED.lock().unwrap().as_ref().map(|l| l.pack.clone()) else { return };
    let Some(level) = host.level(host.dimension()) else { return };
    let Some(cam) = host.camera() else { return };
    let around = level.entities_in(host, cam.position.map(|c| c - 40.0), cam.position.map(|c| c + 40.0)).unwrap_or_default();
    let near: Vec<_> = around.into_iter().filter_map(|e| {
        let kind = e.kind(host)?.id(host).to_string();
        let kind = TRAILS.iter().map(|t| t.0).chain(["minecraft:arrow", "minecraft:spectral_arrow", "minecraft:mooshroom"]).find(|k| *k == kind)?;
        // A mob that died goes up in the same puffs.
        let health = mod_api::LivingRef::new(e).health(host);
        let alive = health.is_none_or(|h| h > 0.0);
        let kind = match kind {
            "minecraft:ender_dragon" if !alive => DYING,
            "minecraft:ender_dragon" if health.is_some_and(|h| h <= 1.0) => FADING,
            _ if !alive => return None,
            _ => kind,
        };
        Some((kind, e.position(host)?))
    }).collect();
    let (asked, broken) = {
        let mut g = SWAPPED.lock().unwrap_or_else(|p| p.into_inner());
        let s = g.get_or_insert_with(|| {
            BLANK_DEATHS.store(pack.particles.contains_key("minecraft:death_explosion_emitter"), std::sync::atomic::Ordering::Relaxed);
            let known: Vec<_> = SWAPS.iter().filter(|s| pack.particles.contains_key(s.1)).map(|s| s.0).collect();
            crate::debug(&format!("the pack's own for {} of the game's {} particles", known.len(), SWAPS.len()));
            Swaps { known, trails: TRAILS.iter().map(|t| t.2).filter(|t| pack.particles.contains_key(*t)).collect(), breaks: pack.particles.contains_key(BREAK), ..Default::default() }
        });
        s.near = near;
        (std::mem::take(&mut s.asked), std::mem::take(&mut s.broken))
    };
    let broken: Vec<_> = broken.into_iter().filter_map(|(block, pos, tint, n)| Some((pos, burst(host, &block, tint, n)?))).collect();
    if asked.is_empty() && broken.is_empty() {
        return;
    }
    let mut go = Vec::new();
    {
        let mut g = SWAPPED.lock().unwrap_or_else(|p| p.into_inner());
        let Some(s) = g.as_mut() else { return };
        s.lately.retain(|l| l.2.elapsed().as_secs_f64() < 5.0);
        for a in asked {
            let cell = a.pos.map(|c| c.floor() as i32);
            let mut at = a.pos;
            let effect = match a.java {
                _ if a.trail.is_some() => a.trail.map_or("", |t| t.0),
                "portal" => match level.block(host, cell).map(|b| b.id(host).to_string()).as_deref() {
                    Some("minecraft:ender_chest") => {
                        at = [cell[0] as f64 + 0.5, cell[1] as f64, cell[2] as f64 + 0.5];
                        "minecraft:end_chest"
                    }
                    Some("minecraft:nether_portal") => {
                        at = [cell[0] as f64 + 0.5, cell[1] as f64, cell[2] as f64 + 0.5];
                        // The portal's plane: the game sends its bits away from it.
                        let beside = [[1, 0, 0], [-1, 0, 0]].iter().any(|d: &[i32; 3]| {
                            level.block(host, [cell[0] + d[0], cell[1], cell[2]]).is_some_and(|b| b.id(host).to_string() == "minecraft:nether_portal")
                        });
                        if beside { "minecraft:portal_north_south" } else { "minecraft:portal_east_west" }
                    }
                    _ => "minecraft:mob_portal",
                },
                // A flying arrow's sparks, not a blow's.
                "crit" if s.near.iter().any(|n| n.0.ends_with("arrow") && apart(n.1, a.pos) < 3.0) => "minecraft:basic_crit_particle",
                _ => SWAPS.iter().find(|w| w.0 == a.java).map_or("", |w| w.1),
            };
            let how = a.trail.map(|t| t.1).unwrap_or_else(|| SWAPS.iter().find(|w| w.0 == a.java && w.1 == effect).map_or(How::One, |w| w.2));
            if let How::Once(secs, reach) = how {
                if s.lately.iter().any(|l| l.0 == effect && apart(l.1, at) < reach && l.2.elapsed().as_secs_f64() < secs) {
                    continue;
                }
                s.lately.push((effect, at, Instant::now()));
            }
            // Its emitter's box starts at the block's corner.
            if effect == "minecraft:portal_reverse_particle" {
                at = [cell[0] as f64, a.pos[1], cell[2] as f64];
            }
            let mut vars = crate::molang::Vars::default();
            for (k, c) in ["color.r", "color.g", "color.b", "color.a"].iter().zip(a.color) {
                vars.insert(k.to_string(), Value::Num(c as f64));
            }
            vars.insert("num_particles".into(), Value::Num(10.0));
            if effect == "minecraft:dragon_breath_fire" {
                let speed = a.vel.iter().map(|v| v * v).sum::<f64>().sqrt();
                vars.insert("actor.speed".into(), Value::Num(speed));
                for (k, v) in ["actor.direction_x", "actor.direction_y", "actor.direction_z"].iter().zip(a.vel) {
                    vars.insert(k.to_string(), Value::Num(v / speed.max(1e-6)));
                }
            }
            for (k, v) in [("cloud_radius", 0.5), ("cloud_lifetime", 0.05), ("particle_multiplier", 1.0)] {
                vars.insert(k.into(), Value::Num(v));
            }
            go.push((effect, at, vars, how, a.vel));
        }
    }
    with(|fx| {
        for (pos, vars) in broken {
            let place = Space::body(pos.map(|c| c as f64 + 0.5), 0.0).place(&Mat4::IDENTITY);
            fx.sys.start_loose(&pack, BREAK, place, vars, false, None);
        }
        for (effect, at, vars, how, vel) in go {
            // Each flame is 17 embers of ten seconds: they leave room for the rest.
            if effect == "minecraft:candle_flame_particle" && fx.sys.count().0 > 300 {
                continue;
            }
            let place = Space::body(at, 0.0).place(&Mat4::IDENTITY);
            fx.sys.start_loose(&pack, effect, place, vars, !matches!(how, How::Once(..)), (how == How::Toward).then_some(vel));
        }
        fx.pack = Some(pack);
    });
}

/// Answers for emitters whose entity is gone, and those that never had one.
/// The owner's queries, with its place between two ticks: trails are laid from it.
struct Placed<'a> {
    game: &'a mut dyn Script,
    at: [f64; 3],
}

impl Script for Placed<'_> {
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        if name == "position" {
            return Some(Value::Num(self.at[args.first().map_or(0.0, |a| a.num()).clamp(0.0, 2.0) as usize]));
        }
        self.game.query(name, args)
    }
    fn context(&mut self, name: &str) -> Option<Value> {
        self.game.context(name)
    }
    fn foreign_variable(&mut self, entity: u64, path: &str) -> Option<Value> {
        self.game.foreign_variable(entity, path)
    }
    fn foreign_query(&mut self, entity: u64, name: &str, args: &[Value]) -> Option<Value> {
        self.game.foreign_query(entity, name, args)
    }
    fn random(&mut self) -> f64 {
        self.game.random()
    }
}

struct Nobody;

impl Script for Nobody {
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
        (name == "is_pack_setting_enabled").then(|| Value::bool(crate::settings::selected(args.first().and_then(|a| a.as_str()).unwrap_or(""), None)))
    }
    fn random(&mut self) -> f64 {
        crate::random()
    }
}

/// What the pack takes for the block textures, which the pipelines can't reach: each is drawn
/// texel by texel in plain colour.
const TERRAIN: &str = "atlas.terrain";
const WHITE: &str = "textures/oreville/ans/dgk";

/// The pictures blocks break into, 16 by 16 RGBA: picture n lies at u = n + 1 to n + 2 on `TERRAIN`.
#[derive(Default)]
struct Bits {
    version: u64,
    of: HashMap<mod_api::BlockKey, usize>,
    /// The same by block name, without `minecraft:`.
    named: HashMap<String, usize>,
    pictures: Vec<Vec<u8>>,
}

const EDGE: usize = 16;

impl Bits {
    /// Reads every block's picture at once, since reading any unpacks them all.
    fn read(host: &dyn ClientHost) -> Bits {
        let started = Instant::now();
        let mut bits = Bits { version: host.block_sprites_version(), ..Default::default() };
        let known = mod_api::HostBlockStates::block_states(host);
        let states: Vec<_> = host.block_keys().into_iter().filter_map(|k| Some((k, mod_api::BlockState::of(&known, k, &[]).ok()?))).collect();
        let all: Vec<_> = states.iter().map(|s| s.1).collect();
        let (who, sprites): (Vec<_>, Vec<_>) = states.iter().zip(host.block_sprites(&all)).filter_map(|(s, b)| Some((s.0, b?.particle?))).unzip();
        for (key, px) in who.iter().zip(host.sprite_pixels(&sprites).unwrap_or_default()) {
            let Some(px) = px.filter(|p| !p.is_empty()) else { continue };
            let edge = ((px.len() / 4) as f64).sqrt() as usize;
            let at = |i: usize| (i * 2 + 1) * edge / (EDGE * 2);
            bits.of.insert(*key, bits.pictures.len());
            bits.named.insert(key.id(host).to_string().trim_start_matches("minecraft:").to_string(), bits.pictures.len());
            bits.pictures.push((0..EDGE * EDGE).flat_map(|i| { let p = (at(i / EDGE) * edge + at(i % EDGE)) * 4; [px[p], px[p + 1], px[p + 2], px[p + 3]] }).collect());
        }
        crate::debug(&format!("block bits: {} pictures in {:?}", bits.pictures.len(), started.elapsed()));
        bits
    }
}

static BITS: Mutex<Option<Bits>> = Mutex::new(None);

#[derive(Clone, Copy)]
pub struct Ground {
    /// Its picture's place on `TERRAIN`.
    pub at: f64,
    pub color: [f64; 4],
}

/// The picture and tint of the block under `feet`.
pub fn ground(host: &dyn ClientHost, level: LevelRef, feet: [f64; 3]) -> Option<Ground> {
    let pos = [feet[0].floor() as i32, (feet[1] - 0.2).floor() as i32, feet[2].floor() as i32];
    let state = level.block_state(host, pos)?;
    let mut g = BITS.lock().unwrap_or_else(|p| p.into_inner());
    if g.as_ref().is_none_or(|b| b.version != host.block_sprites_version()) {
        *g = Some(Bits::read(host));
    }
    let key = state.block();
    let n = *g.as_ref()?.of.get(&key)?;
    // As Java's own bits: a grass block breaks into plain dirt.
    let grass = key.id(host).to_string() == "minecraft:grass_block";
    let tint = if grass { None } else { host.block_tint_color(state, 0, pos) }.unwrap_or(0xFFFFFF);
    let c = |s: u32| (tint >> s & 255) as f64 / 255.0;
    Some(Ground { at: n as f64 + 1.0, color: [c(16), c(8), c(0), 1.0] })
}

/// Cuts a quad with part of a block's picture on it into its texels: corners and colour.
fn texels(corners: [[f64; 3]; 4], uv: [f64; 4], px: &[u8], mut each: impl FnMut([[f64; 3]; 4], [f32; 3])) {
    let n = EDGE as f64;
    // Where the texels' edges cross the quad, from 0 to 1.
    let cuts = |a: f64, b: f64| {
        let mut v = vec![0.0];
        if (b - a).abs() > 1e-6 {
            let (lo, hi) = (a.min(b) * n, a.max(b) * n);
            v.extend((lo.floor() as i64 + 1..hi.ceil() as i64).map(|k| (k as f64 / n - a) / (b - a)).filter(|f| *f > 1e-3 && *f < 1.0 - 1e-3));
        }
        v.push(1.0);
        v.sort_by(f64::total_cmp);
        v
    };
    let (us, vs) = (cuts(uv[0], uv[2]), cuts(uv[1], uv[3]));
    // Corners: top left, bottom left, bottom right, top right.
    let at = |u: f64, v: f64| {
        [0, 1, 2].map(|i| (corners[0][i] * (1.0 - v) + corners[1][i] * v) * (1.0 - u) + (corners[3][i] * (1.0 - v) + corners[2][i] * v) * u)
    };
    for v in vs.windows(2) {
        for u in us.windows(2) {
            let spot = |a: f64, b: f64, f: f64| (((a + (b - a) * f).rem_euclid(1.0) * n) as usize).min(EDGE - 1);
            let i = (spot(uv[1], uv[3], (v[0] + v[1]) / 2.0) * EDGE + spot(uv[0], uv[2], (u[0] + u[1]) / 2.0)) * 4;
            if px[i + 3] >= 128 {
                each([at(u[0], v[0]), at(u[0], v[1]), at(u[1], v[1]), at(u[1], v[0])], [0, 1, 2].map(|c| px[i + c] as f32 / 255.0));
            }
        }
    }
}

/// A quad's texture coordinates on its sheet.
fn on_sheet(size: [f64; 2], pieces: &[Piece], uv: [f64; 4]) -> Option<(usize, [f64; 4])> {
    let mut px = [uv[0] * size[0], uv[1] * size[1], uv[2] * size[0], uv[3] * size[1]];
    let mut mid = [(px[0] + px[2]) / 2.0, (px[1] + px[3]) / 2.0];
    for i in 0..2 {
        // A texture repeats past its edges.
        let turns = (mid[i] / size[i]).floor() * size[i];
        mid[i] -= turns;
        px[i] -= turns;
        px[i + 2] -= turns;
    }
    let p = pieces.iter().find(|p| (0..2).all(|i| mid[i] >= p.from[i] && mid[i] < p.from[i] + p.from[i + 2]))?;
    let on = |v: f64, i: usize| (p.to[i] + (v - p.from[i]).clamp(0.01, p.from[i + 2] - 0.01)) / SIDE;
    Some((p.sheet, [on(px[0], 0), on(px[1], 1), on(px[2], 0), on(px[3], 1)]))
}

/// Draws every particle, far ones first.
pub fn draw(host: &dyn ClientHost, d: &mut dyn mod_api::WorldDrawContext) {
    let Some(cam) = host.camera() else { return };
    with(|fx| {
        let dt = fx.last.elapsed().as_secs_f64().min(0.25);
        fx.last = Instant::now();
        if fx.dimension != cam.dimension {
            fx.dimension = cam.dimension.clone();
            crate::glow::enter(&fx.dimension);
            fx.sys.clear();
            fx.tracks.clear();
        }
        *EYE.lock().unwrap() = Some(cam.position);
        let layers = std::mem::take(&mut fx.layers);
        static LAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if LAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 1200 == 0 && !layers.is_empty() {
            let glint = layers.iter().filter(|l| matches!(l.paint, Paint::Glint)).count();
            crate::debug(&format!("glow layers: {} faces, {glint} of them glint", layers.len()));
        }
        let Some(pack) = fx.pack.clone() else { return };
        if fx.sys.is_empty() && layers.is_empty() {
            return;
        }
        let blocks = Blocks::new(host);
        fx.sys.update_orphans(dt, &eye(&cam), &pack, &mut Nobody, &blocks);
        for (id, at) in std::mem::take(&mut fx.sys.sounds) {
            crate::queue_sound(id, Some(at));
        }
        let day = blocks.level.and_then(|l| l.get_sky_darken(host)).map_or(1.0, |n| (1.0 - n as f32 / 11.0) * 0.8 + 0.2);
        fx.day = day;
        let ahead = { let v = cam.view; [-v[2] as f64, -v[6] as f64, -v[10] as f64] };
        let mut lights: HashMap<[i32; 3], [f32; 3]> = HashMap::new();
        let mut quads: Vec<(f64, usize, usize, PipelineQuad)> = Vec::new();
        // The layers that go before all else, in their order.
        let mut first: Vec<(Turn, usize, usize, PipelineQuad)> = Vec::new();
        let hand = Space::view(&cam);
        let lines = layers.iter().any(|l| l.turn < Turn::Over && !l.hand);
        let left = LINES.load(std::sync::atomic::Ordering::Relaxed);
        LINES.store(if lines { 30 } else { left.saturating_sub(1) }, std::sync::atomic::Ordering::Relaxed);
        let (textures, logged) = (&fx.textures, &mut fx.logged);
        let bits = BITS.lock().unwrap_or_else(|p| p.into_inner());
        let white = textures.get(WHITE).and_then(|(size, pieces)| on_sheet(*size, pieces, [0.0, 0.0, 1.0, 1.0]));
        fx.sys.quads(|def, q: &Quad| {
            let to = [0, 1, 2].map(|i| q.pos[i] - cam.position[i]);
            let depth: f64 = (0..3).map(|i| to[i] * ahead[i]).sum();
            if def.blend == Blend::Hidden || depth < -2.0 {
                return;
            }
            let far = to.iter().map(|n| n * n).sum();
            if def.texture == TERRAIN {
                let n = ((q.uv[0] + q.uv[2]) / 2.0).floor() - 1.0;
                let picture = bits.as_ref().filter(|_| n >= 0.0).and_then(|b| b.pictures.get(n as usize));
                // The breeze never says its bits' colour, so Bedrock shows none.
                if q.color[3] < 0.5 {
                    return;
                }
                let (Some(px), Some((sheet, uv))) = (picture, white) else { return };
                let l = if q.lit { *lights.entry(q.pos.map(|n| n.floor() as i32)).or_insert_with(|| blocks.light(q.pos, day)) } else { [1.0; 3] };
                let (u, v) = ((uv[0] + uv[2]) as f32 / 2.0, (uv[1] + uv[3]) as f32 / 2.0);
                texels(q.corners, q.uv, px, |corners, c| {
                    let [r, g, b] = [0, 1, 2].map(|i| ((c[i] * q.color[i] * l[i]).clamp(0.0, 1.0) * 255.0).round() as u32);
                    quads.push((far, sheet, 0, PipelineQuad::new(corners, [[u, v]; 4], 0xFF << 24 | r << 16 | g << 8 | b)));
                });
                return;
            }
            let Some((size, pieces)) = textures.get(&def.texture) else {
                if logged.insert(def.texture.clone()) {
                    crate::debug(&format!("particle texture {} is missing", def.texture));
                }
                return;
            };
            let Some((sheet, uv)) = on_sheet(*size, pieces, q.uv) else { return };
            let mut c = q.color;
            if def.blend == Blend::Solid {
                if c[3] < 0.5 {
                    return;
                }
                c[3] = 1.0;
            }
            if q.lit {
                let l = *lights.entry(q.pos.map(|n| n.floor() as i32)).or_insert_with(|| blocks.light(q.pos, day));
                for i in 0..3 {
                    c[i] *= l[i];
                }
            }
            let [r, g, b, a] = c.map(|n| (n.clamp(0.0, 1.0) * 255.0).round() as u32);
            let uv = uv.map(|n| n as f32);
            let quad = PipelineQuad::new(q.corners, [[uv[0], uv[1]], [uv[0], uv[3]], [uv[2], uv[3]], [uv[2], uv[1]]], a << 24 | r << 16 | g << 8 | b);
            quads.push((to.iter().map(|n| n * n).sum(), sheet, (def.blend == Blend::Add) as usize, quad));
        });
        for mut l in layers {
            if l.turn == Turn::Over && !lines {
                continue;
            }
            if l.hand {
                l.corners = l.corners.map(|c| {
                    let v = hand.turn(c);
                    [0, 1, 2].map(|i| hand.origin[i] + v[i])
                });
            }
            let at = |i: usize| (0..4).map(|c| l.corners[c][i]).sum::<f64>() / 4.0 - cam.position[i];
            let to = [at(0), at(1), at(2)];
            // A little nearer, so it does not tie with the face it lies on. An outline lies behind
            // what it runs round: nearer, it would cover thin armour from a few blocks off.
            let near = if l.turn == Turn::Line { 0.0 } else { 0.002 };
            let corners = l.corners.map(|c| [0, 1, 2].map(|i| c[i] + (cam.position[i] - c[i]) * near));
            let [r, g, b, a] = l.color.map(|n| (n.clamp(0.0, 1.0) * 255.0).round() as u32);
            let uv = l.uv;
            let quad = PipelineQuad::new(corners, [[uv[0], uv[1]], [uv[0], uv[3]], [uv[2], uv[3]], [uv[2], uv[1]]], a << 24 | r << 16 | g << 8 | b);
            let (sheet, add) = match l.paint {
                Paint::Glint => (usize::MAX, 0),
                Paint::Sheet(s, add) => (s, add as usize),
            };
            if l.turn < Turn::Glow && !l.hand {
                first.push((l.turn, sheet, add, quad));
                continue;
            }
            quads.push((to.iter().map(|n| n * n).sum(), sheet, add, quad));
        }
        first.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then((a.1, a.2).cmp(&(b.1, b.2))));
        quads.sort_by(|a, b| b.0.total_cmp(&a.0));
        // The view takes a fixed number of quads: the far ones go first.
        let usage = d.usage();
        let room = usage.quad_capacity.saturating_sub(usage.quads) as usize;
        let skip = quads.len().saturating_sub(room.saturating_sub(first.len()));
        let quads: Vec<_> = first.into_iter().map(|q| (0.0, q.1, q.2, q.3)).chain(quads.into_iter().skip(skip)).collect();
        let mut rest = &quads[..];
        while let Some(first) = rest.first() {
            let n = rest.iter().take_while(|q| (q.1, q.2) == (first.1, first.2)).count();
            let (batch, after) = rest.split_at(n);
            rest = after;
            let pipe = if first.1 == usize::MAX { fx.glint } else { fx.pipes.get(first.1).and_then(|p| p[first.2]) };
            let Some(pipe) = pipe else { continue };
            let batch: Vec<PipelineQuad> = batch.iter().map(|q| q.3).collect();
            if let Err(e) = d.pipeline_quads(pipe, &batch) {
                if fx.logged.insert(format!("{e:?}")) {
                    crate::debug(&format!("particles refused: {e:?}"));
                }
            }
        }
        static FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 300 == 0 {
            let missing: Vec<_> = fx.sys.missing.iter().collect();
            crate::debug(&format!("particles: {:?} emitters and particles, {} quads, {skip} skipped, missing {missing:?}", fx.sys.count(), quads.len()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hand_lags_a_tenth_of_the_gap() {
        let space = |sway| Space { axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], origin: [0.0; 3], depth: 0.5, hand: true, sway };
        let near = |a: [f64; 3], b: [f64; 3]| (0..3).all(|i| (a[i] - b[i]).abs() < 1e-9);
        let turn = std::f64::consts::FRAC_PI_2;
        assert!(near(space([0.0; 2]).held([1.0, 2.0, -4.0]), [1.0, 2.0, -2.0]));
        // As glam's `from_rotation_y` and `from_rotation_x`.
        assert!(near(space([0.0, turn]).held([0.0, 0.0, -1.0]), [-1.0, 0.0, 0.0]));
        assert!(near(space([turn, 0.0]).held([0.0, 0.0, -1.0]), [0.0, 1.0, 0.0]));
        assert_eq!(short_way(179.0 - -179.0), -2.0);
    }

    #[test]
    fn a_block_bit_shows_the_blocks_texels() {
        // Left half red, right half green, one clear texel.
        let mut px: Vec<u8> = (0..256).flat_map(|i| if i % 16 < 8 { [255, 0, 0, 255] } else { [0, 255, 0, 255] }).collect();
        px[4 * (16 + 7) + 3] = 0;
        let quad = [[0.0, 4.0, 0.0], [0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 4.0, 0.0]];
        let mut out = Vec::new();
        // Four texels across, of picture 0, from texel 6.
        texels(quad, [1.375, 0.0, 1.625, 0.25], &px, |c, rgb| out.push((c, rgb)));
        assert_eq!(out.len(), 15);
        let mid = |c: &[[f64; 3]; 4]| c.iter().map(|p| p[0]).sum::<f64>() / 4.0;
        assert!(out.iter().all(|(c, rgb)| (mid(c) < 2.0) == (rgb[0] == 1.0)), "{out:?}");
        assert_eq!(out[0].0, [[0.0, 4.0, 0.0], [0.0, 3.0, 0.0], [1.0, 3.0, 0.0], [1.0, 4.0, 0.0]]);
    }
}
