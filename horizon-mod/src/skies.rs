//! The pack's look of the world itself: every biome's grass, leaf, water, fog and sky colours,
//! and how far one sees in it (`ans/biomes.json`, from its `biomes/` and `fogs/`).
//!
//! The game keeps its own day, rain and sunset: fog is coloured by how the pack's differs from
//! the game's, and the sky, which no hook colours, by a dome drawn over it before the world.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use mod_api::{ClientHost, Identifier, PipelineBlend, PipelineQuad, RenderPipeline, RenderPipelineRef, WorldDepth};

use crate::json;

type Rgb = [f32; 3];

/// One of a fog's states: where it starts and ends, in blocks or shares of the view distance.
#[derive(Clone, Copy)]
struct Fog {
    start: f32,
    end: f32,
    share: bool,
    color: Rgb,
}

struct Look {
    grass: Option<u32>,
    foliage: Option<u32>,
    dry: Option<u32>,
    water: Option<u32>,
    sky: Option<Rgb>,
    air: Option<Fog>,
    sea: Option<Fog>,
    rain: Option<Fog>,
}

/// What the camera is in, eased from biome to biome.
#[derive(Clone, Copy, Default)]
struct Now {
    /// The pack's fog over the game's, and its start and end in blocks.
    fog: Rgb,
    reach: [f32; 2],
    rain: Rgb,
    rain_reach: [f32; 2],
    sea: Rgb,
    sea_reach: [f32; 2],
    /// The game's sky and the pack's.
    from: Rgb,
    to: Rgb,
}

impl Now {
    fn toward(&mut self, o: &Now, k: f32) {
        fn go<const N: usize>(a: &mut [f32; N], b: &[f32; N], k: f32) {
            for i in 0..N {
                a[i] += (b[i] - a[i]) * k;
            }
        }
        go(&mut self.fog, &o.fog, k);
        go(&mut self.reach, &o.reach, k);
        go(&mut self.rain, &o.rain, k);
        go(&mut self.rain_reach, &o.rain_reach, k);
        go(&mut self.sea, &o.sea, k);
        go(&mut self.sea_reach, &o.sea_reach, k);
        go(&mut self.from, &o.from, k);
        go(&mut self.to, &o.to, k);
    }
}

#[derive(Default)]
struct State {
    pipes: [Option<RenderPipelineRef>; 2],
    dimension: String,
    now: Option<Now>,
    goal: Option<Now>,
    last: Option<Instant>,
    day: f32,
    wet: f32,
    /// How far the game's sky fades into its fog, and whether anything hides the sky.
    sky_end: f32,
    clear: bool,
    refused: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static LOOKS: OnceLock<HashMap<String, Look>> = OnceLock::new();

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(STATE.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(State::default))
}

fn split(c: u32) -> Rgb {
    [c >> 16 & 255, c >> 8 & 255, c & 255].map(|n| n as f32 / 255.0)
}

fn pack(c: Rgb, alpha: f32) -> u32 {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    b(alpha) << 24 | b(c[0]) << 16 | b(c[1]) << 8 | b(c[2])
}

fn load(host: &dyn ClientHost) -> HashMap<String, Look> {
    let read = Identifier::from_parts(crate::NS, "ans/biomes.json").ok().and_then(|id| host.resource(mod_api::PackType::ClientResources, &id));
    let all = read.and_then(|b| json::from_str(&String::from_utf8_lossy(&b)).ok());
    let mut out = HashMap::new();
    for (id, v) in all.as_ref().and_then(|j| j.as_object()).into_iter().flat_map(|m| m.iter()) {
        let int = |k: &str| v.get(k).and_then(|n| n.as_f64()).map(|n| n as u32);
        let fog = |k: &str| {
            let f: Vec<f32> = v.get(k)?.as_array()?.iter().filter_map(|n| n.as_f64()).map(|n| n as f32).collect();
            (f.len() == 4).then(|| Fog { start: f[0], end: f[1], share: f[2] > 0.0, color: split(f[3] as u32) })
        };
        out.insert(id.to_string(), Look {
            grass: int("grass"),
            foliage: int("foliage"),
            dry: int("dry"),
            water: int("water"),
            sky: int("sky").map(split),
            air: fog("air"),
            sea: fog("sea"),
            rain: fog("rain"),
        });
    }
    crate::debug(&format!("biome looks: {}", out.len()));
    out
}

fn look(id: &str) -> Option<&'static Look> {
    let all = LOOKS.get()?;
    all.get(id.strip_prefix("minecraft:").unwrap_or(id))
}

pub fn register(event: &mut mod_api::RegisterRenderPipelinesEvent<'_>) {
    for (name, blend) in [("sky", PipelineBlend::Translucent), ("sky_add", PipelineBlend::Additive)] {
        let (Ok(id), Ok(shader)) = (Identifier::from_parts(crate::NS, name), Identifier::from_parts(crate::NS, "sky")) else { continue };
        event.pipelines.push(RenderPipeline::new(id, shader, blend, WorldDepth::Tested).optional());
    }
}

pub fn resolve(host: &dyn ClientHost) {
    LOOKS.get_or_init(|| load(host));
    let pipes = ["sky", "sky_add"].map(|n| {
        let r = host.render_assets().render_pipeline(&Identifier::from_parts(crate::NS, n).ok()?);
        if let Err(e) = &r {
            crate::debug(&format!("sky pipeline {n}: {e:?}"));
        }
        r.ok()
    });
    with(|s| s.pipes = pipes);
}

pub fn colors(biome: &str, c: &mut mod_api::BiomeColors) {
    let Some(l) = look(biome) else { return };
    c.grass = l.grass.unwrap_or(c.grass);
    c.foliage = l.foliage.unwrap_or(c.foliage);
    c.dry_foliage = l.dry.unwrap_or(c.dry_foliage);
    c.water = l.water.unwrap_or(c.water);
}

/// Java recolours the grass of swamps and dark forests on its own; Bedrock shows the biome's.
struct PlainGrass;
impl mod_api::BiomeColorResolver for PlainGrass {
    fn color(&self, _biome: &str, info: &mod_api::ResolverBiome, _x: f64, _z: f64) -> u32 {
        info.colors.grass
    }
}
static GRASS: OnceLock<mod_api::ColorResolver> = OnceLock::new();

pub fn resolvers(event: &mut mod_api::RegisterColorResolversEvent<'_>) {
    let _ = GRASS.set(event.resolvers.register(std::sync::Arc::new(PlainGrass)));
}

/// What the pack colours a block's tinted faces with, in the game's place.
#[derive(Clone, Copy, PartialEq)]
enum Tint {
    Grass,
    /// The grass block: none on its particles.
    Turf,
    /// Tall grass: the upper half's is taken at the lower.
    Tall,
    /// None without a world.
    Cane,
    /// Leaves of one colour in every biome, by their name in `biomes.json`, and the game's own.
    Leaves(&'static str, u32),
}
const WHITE: u32 = 0xFFFF_FFFF;

impl mod_api::BlockTintSource for Tint {
    fn color(&self, _state: &mod_api::BlockState, _metadata: &dyn mod_api::BlockMetadata) -> u32 {
        match self {
            Tint::Leaves(name, java) => 0xFF00_0000 | look(name).and_then(|l| l.foliage).unwrap_or(*java),
            Tint::Cane => WHITE,
            _ => 0xFF7C_BD6B,
        }
    }
    fn color_in_world(&self, state: &mod_api::BlockState, metadata: &dyn mod_api::BlockMetadata, level: &dyn mod_api::BlockAndTintGetter, pos: [i32; 3]) -> u32 {
        if matches!(self, Tint::Leaves(..)) {
            return self.color(state, metadata);
        }
        let upper = *self == Tint::Tall && state.property(metadata, "half").ok().flatten() == Some("upper");
        let at = [pos[0], pos[1] - upper as i32, pos[2]];
        level.block_tint(at, GRASS.get().copied().unwrap_or(mod_api::ColorResolver::Grass))
    }
    fn color_as_terrain_particle(&self, state: &mod_api::BlockState, metadata: &dyn mod_api::BlockMetadata, level: &dyn mod_api::BlockAndTintGetter, pos: [i32; 3]) -> u32 {
        if *self == Tint::Turf { WHITE } else { self.color_in_world(state, metadata, level, pos) }
    }
}

pub fn tints(event: &mut mod_api::RegisterBlockTintSourcesEvent<'_>) {
    let mut set = |tint: Tint, plain_first: bool, blocks: &[&str]| {
        let mut layers: Vec<mod_api::TintLayer> = Vec::new();
        if plain_first {
            layers.push(mod_api::VanillaTint::Constant(WHITE).into());
        }
        layers.push(std::sync::Arc::new(tint).into());
        event.sources.register(layers, blocks.iter().map(|b| format!("minecraft:{b}")).collect());
    };
    set(Tint::Turf, false, &["grass_block"]);
    set(Tint::Grass, false, &["short_grass", "fern", "potted_fern", "bush"]);
    set(Tint::Tall, false, &["tall_grass", "large_fern"]);
    set(Tint::Cane, false, &["sugar_cane"]);
    set(Tint::Grass, true, &["pink_petals", "wildflowers"]);
    set(Tint::Leaves("#birch", 0x80A755), false, &["birch_leaves"]);
    set(Tint::Leaves("#evergreen", 0x619961), false, &["spruce_leaves"]);
}

/// How bright the overworld's sky is at a time of day (its `timeline/day.json`).
fn daylight(time: i64) -> f32 {
    let t = time.rem_euclid(24000) as f32;
    match t {
        t if t < 133.0 => 0.92 + 0.08 * t / 133.0,
        t if t <= 11867.0 => 1.0,
        t if t < 13670.0 => 1.0 - (t - 11867.0) / 1803.0,
        t if t <= 22330.0 => 0.0,
        t => (t - 22330.0) / 1803.0,
    }
}

/// Once a tick: the biome the camera is in. Tells whether a world was entered, when the game has
/// to ask for the biomes' colours.
pub fn tick(host: &dyn ClientHost) -> bool {
    let Some(cam) = host.camera() else {
        with(|s| s.dimension.clear());
        return false;
    };
    let level = host.level(&cam.dimension);
    let id = level.and_then(|l| l.client_biome(host, cam.position.map(|n| n.floor() as i32)));
    let java = level.zip(id.as_deref()).and_then(|(l, id)| l.biome_effects(host, id));
    let dim = cam.dimension.to_string();
    let base: Rgb = split(if dim.ends_with("the_end") { 0x181318 } else if dim.ends_with("the_nether") { 0x330808 } else { 0xc0d8ff });
    let goal = id.as_deref().and_then(look).zip(java).and_then(|(l, j)| {
        let (air, sea) = (l.air?, l.sea?);
        let rain = l.rain.unwrap_or(air);
        let theirs = j.fog.map_or(base, split);
        // A share of the view distance is kept negative, for `reach` to tell them apart.
        let span = |f: Fog| if f.share { [-f.start, -f.end] } else { [f.start, f.end] };
        let from = j.sky.map_or([0.0; 3], split);
        Some(Now {
            fog: [0, 1, 2].map(|i| air.color[i] / theirs[i].max(0.02)),
            reach: span(air),
            rain: rain.color,
            rain_reach: span(rain),
            sea: sea.color,
            sea_reach: span(sea),
            from,
            to: l.sky.unwrap_or(from),
        })
    });
    with(|s| {
        let entered = s.dimension != dim;
        if entered {
            s.dimension = dim;
            s.now = None;
        }
        s.goal = goal;
        entered
    })
}

/// The time and weather the sky is drawn with.
pub fn environment(e: &mod_api::SkyEnvironmentEvent) {
    with(|s| {
        s.day = daylight(e.day_time);
        s.wet = e.rain;
    });
}

/// The biome's look at this frame.
fn now(s: &mut State) -> Option<Now> {
    let dt = s.last.replace(Instant::now()).map_or(1.0, |t| t.elapsed().as_secs_f32());
    let goal = s.goal?;
    match &mut s.now {
        Some(n) => n.toward(&goal, 1.0 - (-dt * 1.5).exp()),
        None => s.now = Some(goal),
    }
    s.now
}

/// Whether the camera's dimension has a day.
fn overworld(s: &State) -> bool {
    !s.dimension.ends_with("the_end") && !s.dimension.ends_with("the_nether")
}

pub fn fog_color(e: &mut mod_api::ComputeFogColorEvent<'_>) {
    with(|s| {
        let Some(n) = now(s) else { return };
        let (day, wet) = if overworld(s) { (s.day * 0.94 + 0.06, s.wet) } else { (1.0, 0.0) };
        match e.fog_type {
            mod_api::client::fog::FogType::Atmospheric => {
                for i in 0..3 {
                    let dry = e.rgb[i] * n.fog[i];
                    e.rgb[i] = (dry + (n.rain[i] * day - dry) * wet).clamp(0.0, 1.0);
                }
            }
            mod_api::client::fog::FogType::Water => {
                for i in 0..3 {
                    e.rgb[i] = (n.sea[i] * (0.25 + 0.75 * day)).clamp(0.0, 1.0);
                }
            }
            _ => {}
        }
    });
}

pub fn fog(e: &mut mod_api::RenderFogEvent<'_>) {
    let far = e.fog.render_distance_end;
    let blocks = |r: [f32; 2]| if r[1] < 0.0 { [-r[0] * far, -r[1] * far] } else { r };
    with(|s| {
        s.sky_end = e.fog.sky_end;
        // Blindness and darkness close in much further than any biome.
        s.clear = e.fog_type == mod_api::client::fog::FogType::Atmospheric && e.fog.environmental_end > 16.0;
        let Some(n) = s.now else { return };
        let to = match e.fog_type {
            mod_api::client::fog::FogType::Atmospheric if s.clear => {
                let (a, b, wet) = (blocks(n.reach), blocks(n.rain_reach), if overworld(s) { s.wet } else { 0.0 });
                [0, 1].map(|i| a[i] + (b[i] - a[i]) * wet)
            }
            mod_api::client::fog::FogType::Water if e.fog.environmental_end > 16.0 => blocks(n.sea_reach),
            _ => return,
        };
        e.fog.environmental_start = to[0];
        e.fog.environmental_end = to[1].max(to[0] + 0.1);
    });
}

/// Over the game's sky: first darker by what the pack's has less of, then the rest added.
pub fn draw(host: &dyn ClientHost, d: &mut dyn mod_api::WorldDrawContext) {
    let Some(cam) = host.camera() else { return };
    let Some((pipes, less, more, sky_end)) = with(|s| {
        let n = s.now?;
        if !overworld(s) || !s.clear || s.day <= 0.0 {
            return None;
        }
        // The game blends colours as the screen has them, not as light.
        let (a, b) = (n.from.map(|c| c * s.day), n.to.map(|c| c * s.day));
        let keep = (0..3).map(|i| b[i] / a[i].max(1e-4)).fold(1.0f32, f32::min);
        // Rain greys the game's sky, and the pack's the same.
        let share = 1.0 - s.wet;
        let more = [0, 1, 2].map(|i| ((b[i] - a[i] * keep) * share).clamp(0.0, 1.0));
        Some((s.pipes, (1.0 - keep) * share, more, s.sky_end))
    }) else {
        return;
    };
    let r = 60.0;
    let at = |x: f64, y: f64, z: f64| [cam.position[0] + x * r, cam.position[1] + y * r, cam.position[2] + z * r];
    let sides = [[-1.0, -1.0, 1.0, -1.0], [1.0, -1.0, 1.0, 1.0], [1.0, 1.0, -1.0, 1.0], [-1.0, 1.0, -1.0, -1.0]];
    let mut faces = vec![[at(-1.0, 1.0, -1.0), at(-1.0, 1.0, 1.0), at(1.0, 1.0, 1.0), at(1.0, 1.0, -1.0)]];
    faces.extend(sides.map(|[a, b, c, e]| [at(a, 1.0, b), at(a, 0.0, b), at(c, 0.0, e), at(c, 1.0, e)]));
    for (pipe, color) in [(pipes[0], pack([0.0; 3], less)), (pipes[1], pack(more, 1.0))] {
        let Some(pipe) = pipe else { continue };
        let quads: Vec<_> = faces.iter().map(|&c| PipelineQuad::new(c, [[sky_end.max(1.0), 0.0]; 4], color)).collect();
        if let Err(e) = d.pipeline_quads(pipe, &quads) {
            if !with(|s| std::mem::replace(&mut s.refused, true)) {
                crate::debug(&format!("sky refused: {e:?}"));
            }
        }
    }
}
