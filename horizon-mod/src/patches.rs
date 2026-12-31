//! What the patches to the game's own code (src/mixins/, listed in horizon-mod.toml) call. Each
//! runs inside the game's function, so none may call back into the game.

/// The game makes a particle: true when the pack's effect takes its place.
pub fn particle(java: &str, pos: [f64; 3], vel: [f64; 3], color: [f32; 4], eye: [f64; 3], level: u8, far: bool) -> bool {
    crate::fx::swap(java, pos, vel, color, eye, level, far)
}

/// A bit of a block: the game darkens it to six tenths of its texture, Bedrock doesn't.
pub fn block_bit(rgba: &mut [f32; 4]) {
    if !crate::mod_off() && rgba[..3].iter().all(|c| *c <= 0.601) {
        rgba[..3].iter_mut().for_each(|c| *c /= 0.6);
    }
}

/// A block breaks into bits: true when the pack's burst takes their place.
pub fn broke(block: &str, pos: [i32; 3], tint: u32, eye: [f64; 3], level: u8) -> bool {
    crate::fx::broke(block, pos, tint, eye, level)
}

/// Whether a mob that lands throws up no bits of the ground: Bedrock's don't. Nor does a warden
/// that digs, beyond those of the pack's own animation.
pub fn lands_clean() -> bool {
    !crate::mod_off()
}

/// Whether the player's own body stays in view while it dies.
pub fn shows_dead() -> bool {
    !crate::mod_off()
}

/// Every armour stand the client knows, once a tick: id, turns (head, body, left and right arm,
/// left and right leg) and whether it is invisible, small, without a base plate.
pub fn stands(all: impl Iterator<Item = (u32, [[f32; 3]; 6], [bool; 3])>) {
    crate::things::stands(all);
}

/// What flies that a mod can't look up (a mod is told only where the last packet had it), once a
/// tick: id, and its place a tick ago and now.
pub fn flights(all: impl Iterator<Item = (u32, [f64; 3], [f64; 3])>) {
    crate::things::flights(all);
}

/// Whether a thrown thing's flat sprite stays away: the game shows it until it is told the item.
pub fn no_sprite(kind: &str) -> bool {
    crate::things::hides(kind)
}

/// Whether a picked-up orb goes without the game's own flight into the player: it would show
/// Java's orb for its last ticks, and Bedrock's is gone once it is taken.
pub fn takes_clean() -> bool {
    crate::things::hides("experience_orb")
}

static DISSOLVE: std::sync::Mutex<Option<(String, Vec<String>)>> = std::sync::Mutex::new(None);

/// What the dying dragon drawn now breaks up by, and the sprites its skin may come from.
pub(crate) fn dissolves(mask: Option<String>, skins: Vec<String>) {
    *DISSOLVE.lock().unwrap_or_else(|p| p.into_inner()) = mask.map(|m| (m, skins));
}

/// The same, for src/mixins/dragon.rs.
pub fn dissolve() -> Option<(String, Vec<String>)> {
    DISSOLVE.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// Whether a dead mob goes without the game's white puff: the pack's own for it is blank.
pub fn dies_clean() -> bool {
    !crate::mod_off() && crate::fx::blank_deaths()
}

/// Where the stand drawn now has its feet, from the camera.
static STAND_AT: std::sync::Mutex<Option<[f32; 3]>> = std::sync::Mutex::new(None);
static STAND_DREW: std::sync::Mutex<[bool; 2]> = std::sync::Mutex::new([false; 2]);

pub fn stand_at(at: [f32; 3]) {
    *STAND_AT.lock().unwrap_or_else(|p| p.into_inner()) = Some(at);
}

/// The feet and turn of stand `id`, once each time it is drawn, when the mod draws what it holds.
pub fn stand_holds(id: u32) -> Option<([f32; 3], f32)> {
    let at = STAND_AT.lock().unwrap_or_else(|p| p.into_inner()).take()?;
    if crate::mod_off() {
        return None;
    }
    Some((at, crate::things::stand_turn(id)?))
}

pub(crate) fn stand_drew(hands: [bool; 2]) {
    *STAND_DREW.lock().unwrap_or_else(|p| p.into_inner()) = hands;
}

/// The hands (main, off) the mod has just drawn.
pub fn stand_hands() -> [bool; 2] {
    std::mem::take(&mut *STAND_DREW.lock().unwrap_or_else(|p| p.into_inner()))
}
