//! The game's own mob sounds, muted or swapped as A&S's `sounds.json` asks (`ans/voices.json`,
//! written by tools/bundle_sounds.py), and what those sounds tell of the mobs that made them: a
//! sniffer digging, a camel's dash, a warden's heartbeat reach a client only as sounds.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use mod_api::{ClientHost, Identifier, PackType, SoundPlay, SoundSource};

use crate::molang::Program;

/// A sound in the place of another: Java event, volume, lowest and highest pitch.
#[derive(Clone, PartialEq)]
pub struct Swap {
    pub id: String,
    pub volume: f32,
    pub pitch: [f32; 2],
}

/// Event name (`step`) -> its replacement, None for silence.
type Events = HashMap<String, Option<Swap>>;

struct Voice {
    events: Arc<Events>,
    key: Option<Arc<Program>>,
    map: HashMap<String, Arc<Events>>,
}

#[derive(Default)]
struct Voices {
    entities: HashMap<String, Voice>,
    named: Events,
}

static VOICES: OnceLock<Voices> = OnceLock::new();

/// A living thing drawn lately.
struct Speaker {
    /// Its Java id without `minecraft:`.
    kind: String,
    pos: [f64; 3],
    seen: Instant,
    /// When `variant` was last worked out.
    asked: Option<Instant>,
    variant: String,
    /// Event -> when it last sounded, for the animations.
    heard: Vec<(String, Instant)>,
}

static SPEAKERS: Mutex<Option<HashMap<u32, Speaker>>> = Mutex::new(None);
/// The local player's id, for the sounds that are its own.
static ME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);
/// The local player's held item, for the spears (Java has one sound for every metal).
static HELD: Mutex<String> = Mutex::new(String::new());

static SPEAR: Mutex<Option<Instant>> = Mutex::new(None);

/// Seconds since a spear's hit was last heard.
pub fn spear_hit() -> Option<f64> {
    SPEAR.lock().unwrap_or_else(|p| p.into_inner()).map(|t| t.elapsed().as_secs_f64())
}

fn events(j: &crate::json::Value) -> Events {
    let Some(m) = j.as_object() else { return Events::new() };
    m.iter()
        .filter_map(|(k, v)| {
            let Some(a) = v.as_array() else { return Some((k.clone(), None)) };
            let n = |i: usize| a.get(i).and_then(|x| x.as_f64()).unwrap_or(1.0) as f32;
            let (lo, hi) = (n(2).min(n(3)), n(2).max(n(3)));
            Some((k.clone(), Some(Swap { id: a.first()?.as_str()?.to_string(), volume: n(1), pitch: [lo, hi] })))
        })
        .collect()
}

/// Drops the swaps to sounds of A&S's that `has` doesn't know: the game's own sound is then heard,
/// not silence. Returns how many.
fn keep_known(e: &mut Events, has: &dyn Fn(&str) -> bool) -> usize {
    let n = e.len();
    e.retain(|_, s| match s.as_ref().and_then(|s| s.id.strip_prefix("actions_and_stuff:")) {
        Some(name) => has(name),
        None => true,
    });
    n - e.len()
}

pub fn load(host: &dyn ClientHost) {
    let Some(b) = Identifier::from_parts(crate::NS, "ans/voices.json").ok().and_then(|id| host.resource(PackType::ClientResources, &id)) else {
        crate::debug("voices: no ans/voices.json");
        return;
    };
    let Ok(j) = crate::json::from_str(&String::from_utf8_lossy(&b)) else { return };
    let compiler = crate::molang::Compiler::default();
    let mut out = Voices::default();
    // The sounds there are. Unread, every swap stands.
    let sounds = Identifier::from_parts(crate::NS, "sounds.json")
        .ok()
        .and_then(|id| host.resource(PackType::ClientResources, &id))
        .and_then(|b| crate::json::from_str(&String::from_utf8_lossy(&b)).ok());
    let has = |name: &str| sounds.as_ref().is_none_or(|s| s.get(name).is_some());
    let mut lost = 0;
    let mut events = |j: &crate::json::Value| {
        let mut e = events(j);
        lost += keep_known(&mut e, &has);
        e
    };
    if let Some(m) = j.get("entities").and_then(|e| e.as_object()) {
        for (k, v) in m.iter() {
            out.entities.insert(
                k.clone(),
                Voice {
                    events: Arc::new(v.get("events").map(&mut events).unwrap_or_default()),
                    key: v.get("key").and_then(|k| k.as_str()).map(|k| compiler.compile(k)),
                    map: v
                        .get("map")
                        .and_then(|m| m.as_object())
                        .map(|m| m.iter().map(|(n, e)| (n.clone(), Arc::new(events(e)))).collect())
                        .unwrap_or_default(),
                },
            );
        }
    }
    out.named = j.get("named").map(&mut events).unwrap_or_default();
    crate::debug(&format!("voices: {} mobs, {} other sounds, {lost} left as the game has them, {} molang errors", out.entities.len(), out.named.len(), compiler.errors().len()));
    let _ = VOICES.set(out);
}

/// A living thing is drawn at `pos`. The program that picks its sounds, when it is time to ask
/// it again (twice a second); hand the answer to [`speaks`].
pub fn drawn(id: u32, kind: &str, bedrock: &str, pos: [f64; 3], me: bool) -> Option<Arc<Program>> {
    let mut g = SPEAKERS.lock().unwrap_or_else(|p| p.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    let now = Instant::now();
    if me {
        ME.store(id, std::sync::atomic::Ordering::Relaxed);
    }
    if m.len() > 256 {
        m.retain(|_, s| s.seen.elapsed().as_secs_f64() < 5.0);
    }
    let kind = kind.trim_start_matches("minecraft:");
    let s = m.entry(id).or_insert_with(|| Speaker { kind: kind.into(), pos, seen: now, asked: None, variant: String::new(), heard: Vec::new() });
    if s.kind != kind {
        *s = Speaker { kind: kind.into(), pos, seen: now, asked: None, variant: String::new(), heard: Vec::new() };
    }
    s.pos = pos;
    s.seen = now;
    if s.asked.is_some_and(|t| t.elapsed().as_secs_f64() < 0.5) {
        return None;
    }
    s.asked = Some(now);
    VOICES.get()?.entities.get(bedrock.trim_start_matches("minecraft:"))?.key.clone()
}

/// The sounds `id` now makes: its variant's name in `voices.json`.
pub fn speaks(id: u32, variant: &str) {
    let mut g = SPEAKERS.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(s) = g.as_mut().and_then(|m| m.get_mut(&id)) {
        if s.variant != variant {
            s.variant = variant.to_string();
        }
    }
}

pub fn holds(item: &str) {
    let mut h = HELD.lock().unwrap_or_else(|p| p.into_inner());
    if *h != item {
        *h = item.to_string();
    }
}

fn lookup(s: &Speaker, event: &str) -> Option<Option<Swap>> {
    let full = format!("minecraft:{}", s.kind);
    let v = VOICES.get()?.entities.get(crate::mobs::bedrock_id(&full).trim_start_matches("minecraft:"))?;
    v.map.get(&s.variant).and_then(|m| m.get(event)).or_else(|| v.events.get(event)).cloned()
}

/// The sound A&S gives an event Java has none for (a zombie's sword, a player's jump).
pub fn own(id: u32, event: &str) -> Option<Swap> {
    let g = SPEAKERS.lock().unwrap_or_else(|p| p.into_inner());
    lookup(g.as_ref()?.get(&id)?, event).flatten()
}

/// Seconds since `id` last made one of these sounds, if it did.
pub fn heard(id: u32, events: &[&str]) -> Option<f64> {
    let g = SPEAKERS.lock().unwrap_or_else(|p| p.into_inner());
    let s = g.as_ref()?.get(&id)?;
    s.heard.iter().filter(|(e, _)| events.contains(&e.as_str())).map(|(_, t)| t.elapsed().as_secs_f64()).min_by(f64::total_cmp)
}

/// Which speaker made a sound at `pos`, and the event's own name (`entity.wolf_big.step`: step).
fn made_by<'a>(m: &'a HashMap<u32, Speaker>, id: &str, source: SoundSource, pos: [f64; 3]) -> Option<(u32, &'a Speaker, String)> {
    let (name, event) = if let Some(rest) = id.strip_prefix("entity.") {
        let (n, e) = rest.split_once('.')?;
        (Some(n), e.to_string())
    } else if id.starts_with("block.") && id.ends_with(".step") {
        // Most mobs step with the block's own sound.
        if !matches!(source, SoundSource::Neutral | SoundSource::Hostile | SoundSource::Players) {
            return None;
        }
        (None, "step".to_string())
    } else {
        return None;
    };
    m.iter()
        .filter(|(_, s)| s.seen.elapsed().as_secs_f64() < 0.5)
        .filter(|(_, s)| match name {
            Some(n) => n.contains(s.kind.as_str()) || (s.kind == "mooshroom" && n.contains("cow")) || (s.kind == "trader_llama" && n == "llama"),
            None => (s.kind == "player") == (source == SoundSource::Players),
        })
        .map(|(k, s)| (*k, s, (0..3).map(|i| (s.pos[i] - pos[i]).powi(2)).sum::<f64>()))
        .filter(|(_, _, d)| *d < 4.0)
        // The longest name first: a wither skeleton's sound is not a skeleton's.
        .min_by(|a, b| b.1.kind.len().cmp(&a.1.kind.len()).then(a.2.total_cmp(&b.2)))
        .map(|(k, s, _)| (k, s, event))
}

fn swap(sound: &mut Option<SoundPlay>, to: Option<Swap>) {
    let Some(w) = to else {
        *sound = None;
        return;
    };
    if let Some(s) = sound {
        s.identifier = w.id;
        s.volume = w.volume;
        s.pitch = pitch(w.pitch);
    }
}

/// A pitch between the two, as Bedrock picks one each time.
pub fn pitch(p: [f32; 2]) -> f32 {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let r = (n.wrapping_mul(2654435761) >> 8) as f32 / (1u32 << 24) as f32;
    (p[0] + (p[1] - p[0]) * r).max(0.01)
}

/// Notes that `s` made the sound `event`.
fn note(s: &mut Speaker, event: &str, now: Instant) {
    match s.heard.iter_mut().find(|(e, _)| e == event) {
        Some(h) => h.1 = now,
        None => s.heard.push((event.to_string(), now)),
    }
}

/// A sound that goes on: `event` counts from when it began, not from its last update.
fn goes_on(s: &mut Speaker, event: &str, now: Instant) {
    let last = format!("{event}+");
    let running = s.heard.iter().any(|(e, t)| *e == last && now.saturating_duration_since(*t).as_secs_f64() < 1.0);
    if !running {
        note(s, event, now);
    }
    note(s, &last, now);
}

/// Who stands where a spear sounded: it sounds at the feet of the one that holds it.
fn wielder(m: &HashMap<u32, Speaker>, pos: [f64; 3]) -> Option<u32> {
    m.iter()
        .filter(|(_, s)| s.seen.elapsed().as_secs_f64() < 0.5)
        .map(|(k, s)| (*k, (0..3).map(|i| (s.pos[i] - pos[i]).powi(2)).sum::<f64>()))
        .filter(|(_, d)| *d < 2.25)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(k, _)| k)
}

/// `play_sound`: a sound of the game's is about to start, or goes on.
pub fn play_sound(starting: bool, original: &SoundPlay, sound: &mut Option<SoundPlay>) {
    if !starting {
        // A sniffer's digging starts at no place: only its updates tell which sniffer it is.
        if original.identifier.ends_with("entity.sniffer.digging") {
            let mut g = SPEAKERS.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(m) = g.as_mut() {
                let who = made_by(m, "entity.sniffer.digging", original.source, original.position).map(|f| f.0);
                if let Some(s) = who.and_then(|w| m.get_mut(&w)) {
                    goes_on(s, "digging", Instant::now());
                }
            }
        }
        return;
    }
    let Some(v) = VOICES.get() else { return };
    let Some(id) = original.identifier.strip_prefix("minecraft:").or_else(|| (!original.identifier.contains(':')).then_some(original.identifier.as_str())) else { return };
    if id.starts_with("item.spear") {
        // Another's spear is not the local player's, whose own may sound with nobody drawn there.
        let hit = id.ends_with(".hit");
        let mut g = SPEAKERS.lock().unwrap_or_else(|p| p.into_inner());
        let me = ME.load(std::sync::atomic::Ordering::Relaxed);
        let other = g.as_mut().filter(|_| !original.relative).and_then(|m| {
            let who = wielder(m, original.position).filter(|w| *w != me)?;
            m.get_mut(&who)
        });
        if let Some(s) = other {
            if hit {
                note(s, "spear_hit", Instant::now());
            }
            return;
        }
        if hit {
            *SPEAR.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
        }
    }
    if let Some(what) = id.strip_prefix("item.spear.") {
        // A spear's sounds are its metal's; only the local player's is known.
        let held = HELD.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let what = match what { "attack" => "attack_miss", "hit" => "attack_hit", w => w };
        if let Some(w) = held.strip_prefix("minecraft:").and_then(|h| v.named.get(&format!("item.{h}.{what}"))) {
            swap(sound, w.clone());
        }
        return;
    }
    if let Some(w) = v.named.get(id) {
        swap(sound, w.clone());
        return;
    }
    if let Some(what) = id.strip_prefix("entity.lightning_bolt.") {
        let what = if what == "impact" { "explode" } else { what };
        if let Some(w) = v.entities.get("lightning_bolt").and_then(|l| l.events.get(what)) {
            // Its loudness is its reach: Java's own (10000) stays.
            let loud = original.volume;
            swap(sound, w.clone());
            if let Some(s) = sound {
                s.volume = loud;
            }
        }
        return;
    }
    let mut g = SPEAKERS.lock().unwrap_or_else(|p| p.into_inner());
    let Some(m) = g.as_mut() else { return };
    // The player's own sounds may play at the listener, not at a place.
    let by_me = original.relative && id.starts_with("entity.player.");
    let found = if by_me {
        let me = ME.load(std::sync::atomic::Ordering::Relaxed);
        m.get(&me).map(|s| (me, s, id["entity.player.".len()..].to_string()))
    } else {
        made_by(m, id, original.source, original.position)
    };
    let Some((who, s, event)) = found else { return };
    let to = lookup(s, &event);
    if let Some(s) = m.get_mut(&who) {
        note(s, &event, Instant::now());
    }
    if let Some(w) = to {
        swap(sound, w);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn speaker(kind: &str, pos: [f64; 3]) -> Speaker {
        Speaker { kind: kind.into(), pos, seen: Instant::now(), asked: None, variant: String::new(), heard: Vec::new() }
    }

    #[test]
    fn a_sound_there_is_not_leaves_the_games() {
        let to = |id: &str| Some(Swap { id: id.into(), volume: 1.0, pitch: [1.0; 2] });
        let mut e = Events::from([
            ("step".into(), to("actions_and_stuff:gone")),
            ("land".into(), to("actions_and_stuff:there")),
            ("hurt".into(), to("minecraft:entity.cow.hurt")),
            ("attack.weak".into(), None),
        ]);
        assert_eq!(keep_known(&mut e, &|n| n == "there"), 1);
        assert!(!e.contains_key("step"));
        // Silence A&S asks for stays silence.
        assert!(e.contains_key("land") && e.contains_key("hurt") && e["attack.weak"].is_none());
    }

    #[test]
    fn a_spear_sounds_at_its_wielder() {
        let m = HashMap::from([(1, speaker("player", [0.0; 3])), (2, speaker("zombie", [1.2, 0.0, 0.0]))]);
        assert_eq!(wielder(&m, [1.1, 0.0, 0.0]), Some(2));
        assert_eq!(wielder(&m, [0.1, 0.0, 0.0]), Some(1));
        assert_eq!(wielder(&m, [9.0, 0.0, 0.0]), None);
    }

    #[test]
    fn a_sound_that_goes_on_counts_from_its_start() {
        let mut s = speaker("sniffer", [0.0; 3]);
        let t = Instant::now();
        let at = |s: &Speaker| s.heard.iter().find(|(e, _)| e == "digging").unwrap().1;
        for i in 0..100 {
            goes_on(&mut s, "digging", t + Duration::from_millis(50 * i));
        }
        assert_eq!(at(&s), t);
        // Another dig, after a rest.
        let again = t + Duration::from_secs(20);
        goes_on(&mut s, "digging", again);
        assert_eq!(at(&s), again);
    }
}
