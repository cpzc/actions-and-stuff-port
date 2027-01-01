//! What a downloaded skin shows in the corners no body part uses.
//!
//! A&S draws faces (blinking eyes and the like) from those corners, clear in most skins. Java
//! makes a downloaded skin's base half opaque as it loads it (`processLegacySkin`), corners and
//! all, so the clear ones come out black there. The game keeps the file as it was sent
//! (`assets/skins/<2>/<hash>`): its own alpha tells which texels to leave out.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// The skin's texels that show, a row each, bit `x` for column `x`.
pub type Shown = [u64; 64];

/// The corners faces are drawn from (x0, y0, x1, y1): those of the base half, which Java makes
/// opaque, and the outer layer's.
const SPARE: [[u32; 4]; 14] = [
    [0, 0, 8, 8],
    [24, 0, 32, 8],
    [0, 16, 4, 20],
    [12, 16, 20, 20],
    [36, 16, 44, 20],
    [52, 16, 56, 20],
    [56, 16, 64, 32],
    [16, 48, 20, 52],
    [28, 48, 32, 52],
    [32, 48, 36, 52],
    [44, 48, 48, 52],
    [0, 32, 4, 36],
    [12, 32, 20, 36],
    [36, 32, 44, 36],
];

/// A skin whose file can't be read: nothing in the base half's corners; the outer layer's are as
/// their texture has them, since Java keeps its alpha.
fn unread() -> Shown {
    let mut s = [0; 64];
    s[32..36].fill(!0);
    s
}

/// The skin of the draw in progress: `None` when its texture is as it was made.
static NOW: Mutex<Option<Arc<Shown>>> = Mutex::new(None);

/// Skins read so far, and when one that wasn't there was last looked for.
static READ: Mutex<Option<HashMap<String, Result<Arc<Shown>, Instant>>>> = Mutex::new(None);

/// Sets the skin the next faces draw with, by its texture's name (`skins/<hash>`).
pub fn wear(name: Option<&str>) {
    let shown = name.map(|n| n.strip_prefix("minecraft:").unwrap_or(n)).and_then(|n| match n.strip_prefix("skins/") {
        Some(hash) => Some(shown(hash)),
        None => is_default(n).then(|| Arc::new([0; 64])),
    });
    *NOW.lock().unwrap_or_else(|p| p.into_inner()) = shown;
}

/// The name of player `e`'s skin texture, from the player list (read once a second).
pub fn listed(host: &dyn mod_api::ClientHost, e: mod_api::EntityRef) -> Option<String> {
    static LIST: Mutex<Option<(Instant, HashMap<u128, String>)>> = Mutex::new(None);
    let uuid = e.known_uuid(host)?;
    let mut g = LIST.lock().unwrap_or_else(|p| p.into_inner());
    if g.as_ref().is_none_or(|(t, _)| t.elapsed().as_secs_f64() > 1.0) {
        let all = host.client_session().client_player_skins().map_or_else(Vec::new, |l| l.entries);
        *g = Some((Instant::now(), all.into_iter().map(|p| (p.uuid, p.skin)).collect()));
    }
    g.as_ref().and_then(|(_, m)| m.get(&uuid).cloned())
}

/// One of the game's own skins. None is drawn for A&S's faces, and Kai's has stray dark texels in
/// some corners, which came out as patches over the eyes: their corners all count as clear.
fn is_default(name: &str) -> bool {
    name.trim_start_matches("textures/").starts_with("entity/player/")
}

fn shown(hash: &str) -> Arc<Shown> {
    let mut g = READ.lock().unwrap_or_else(|p| p.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    match map.get(hash) {
        Some(Ok(s)) => return s.clone(),
        // Until the file can be read its corners stay clear, as nearly every skin's are.
        Some(Err(t)) if t.elapsed().as_secs_f64() < 5.0 => return Arc::new(unread()),
        _ => {}
    }
    if map.len() > 512 {
        map.clear();
    }
    let file = hash.bytes().all(|b| b.is_ascii_hexdigit()).then(|| read(hash)).flatten();
    let found = file.as_deref().and_then(alpha);
    crate::debug(&format!("skin {hash}: {}", if found.is_some() { "read" } else { "not read, its spare corners stay clear" }));
    let found = found.map(Arc::new);
    map.insert(hash.to_string(), found.clone().ok_or_else(Instant::now));
    found.unwrap_or_else(|| Arc::new(unread()))
}

fn read(hash: &str) -> Option<Vec<u8>> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let homes = [
        env("HORIZON_HOME"),
        std::env::current_dir().ok(),
        env("APPDATA").map(|p| p.join("horizon")),
        env("XDG_DATA_HOME").map(|p| p.join("horizon")),
        env("HOME").map(|p| p.join(".local/share/horizon")),
        env("HOME").map(|p| p.join("Library/Application Support/horizon")),
    ];
    let name = PathBuf::from("assets/skins").join(hash.get(..2)?).join(hash);
    homes.into_iter().flatten().find_map(|h| std::fs::read(h.join(&name)).ok())
}

/// The part of a face that shows: `uv` in texels of the 64x64 skin.
pub enum Part {
    /// All of it (or it isn't in a spare corner).
    Whole,
    /// Only these rectangles, as fractions of the face (left, top, right, bottom); maybe none.
    Rects(Vec<[f32; 4]>),
}

pub fn part(uv: [f32; 4]) -> Part {
    match NOW.lock().unwrap_or_else(|p| p.into_inner()).as_deref() {
        Some(shown) => part_of(shown, uv),
        None => Part::Whole,
    }
}

fn part_of(shown: &Shown, uv: [f32; 4]) -> Part {
    let span = |a: f32, b: f32| ((a.min(b) + 0.1).floor().max(0.0) as u32, (a.max(b) - 0.1).ceil().clamp(0.0, 64.0) as u32);
    let ((x0, x1), (y0, y1)) = (span(uv[0], uv[2]), span(uv[1], uv[3]));
    if x0 >= x1 || y0 >= y1 || !SPARE.iter().any(|s| x0 >= s[0] && y0 >= s[1] && x1 <= s[2] && y1 <= s[3]) {
        return Part::Whole;
    }
    let on = |x: u32, y: u32| shown[y as usize] >> x & 1 == 1;
    if (y0..y1).all(|y| (x0..x1).all(|x| on(x, y))) {
        return Part::Whole;
    }
    let (w, h) = ((x1 - x0) as f32, (y1 - y0) as f32);
    let mut rects = Vec::new();
    for y in y0..y1 {
        let mut x = x0;
        while x < x1 {
            let from = x;
            while x < x1 && on(x, y) {
                x += 1;
            }
            if x > from {
                let (mut l, mut r) = ((from - x0) as f32 / w, (x - x0) as f32 / w);
                let (mut t, mut b) = ((y - y0) as f32 / h, (y + 1 - y0) as f32 / h);
                // A face can run through its texture backwards.
                if uv[0] > uv[2] {
                    (l, r) = (1.0 - r, 1.0 - l);
                }
                if uv[1] > uv[3] {
                    (t, b) = (1.0 - b, 1.0 - t);
                }
                rects.push([l, t, r, b]);
            }
            x += 1;
        }
    }
    Part::Rects(rects)
}

/// Which texels of a 64x64 (or old 64x32) PNG show; `None` for any other file.
fn alpha(png: &[u8]) -> Option<Shown> {
    let mut at = png.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let (mut head, mut trns, mut data) = (None, Vec::new(), Vec::new());
    while at.len() >= 12 {
        let len = u32::from_be_bytes(at[..4].try_into().ok()?) as usize;
        let body = at.get(8..8usize.checked_add(len)?)?;
        match &at[4..8] {
            b"IHDR" => head = Some(body),
            b"tRNS" => trns = body.to_vec(),
            b"IDAT" => data.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        at = at.get(len + 12..)?;
    }
    let head = head.filter(|h| h.len() == 13)?;
    let (w, h) = (u32::from_be_bytes(head[..4].try_into().ok()?) as usize, u32::from_be_bytes(head[4..8].try_into().ok()?) as usize);
    let (depth, kind) = (head[8] as usize, head[9]);
    // Interlaced ones aren't read.
    if w != 64 || (h != 64 && h != 32) || head[12] != 0 {
        return None;
    }
    let channels = match kind {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    if !(depth == 8 || kind == 3 && matches!(depth, 1 | 2 | 4)) {
        return None;
    }
    let (row, bpp) = ((w * channels * depth).div_ceil(8), channels);
    let raw = inflate(data.get(2..)?, (row + 1) * h)?;
    let mut out = [0u64; 64];
    let mut last = vec![0u8; row];
    for (y, line) in raw.chunks_exact(row + 1).take(h).enumerate() {
        let mut cur = line[1..].to_vec();
        for i in 0..row {
            let a = if i >= bpp { cur[i - bpp] as i32 } else { 0 };
            let c = if i >= bpp { last[i - bpp] as i32 } else { 0 };
            let b = last[i] as i32;
            let add = match line[0] {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a + b) / 2,
                4 => {
                    let p = a + b - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                    if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
                }
                _ => return None,
            };
            cur[i] = cur[i].wrapping_add(add as u8);
        }
        for x in 0..w {
            let a = match kind {
                6 => cur[x * 4 + 3],
                4 => cur[x * 2 + 1],
                3 => {
                    let i = cur[x * depth / 8] >> (8 - depth - x * depth % 8) & (0xFFu16 >> (8 - depth)) as u8;
                    trns.get(i as usize).copied().unwrap_or(255)
                }
                _ => 255,
            };
            // The game's own cutout.
            if a >= 26 {
                out[y] |= 1 << x;
            }
        }
        last = cur;
    }
    Some(out)
}

/// Raw DEFLATE, `want` bytes of it.
fn inflate(src: &[u8], want: usize) -> Option<Vec<u8>> {
    struct Bits<'a>(&'a [u8], usize);
    impl Bits<'_> {
        fn take(&mut self, n: u32) -> Option<u32> {
            let mut v = 0;
            for i in 0..n {
                v |= ((*self.0.get(self.1 / 8)? >> (self.1 % 8) & 1) as u32) << i;
                self.1 += 1;
            }
            Some(v)
        }
        fn code(&mut self, (count, symbols): &(Vec<u16>, Vec<u16>)) -> Option<u16> {
            let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
            for n in 1..16 {
                code |= self.take(1)? as i32;
                let c = count[n] as i32;
                if code - c < first {
                    return symbols.get((index + code - first) as usize).copied();
                }
                index += c;
                first = (first + c) << 1;
                code <<= 1;
            }
            None
        }
    }
    fn table(lens: &[u8]) -> (Vec<u16>, Vec<u16>) {
        let mut count = vec![0u16; 16];
        lens.iter().for_each(|l| count[*l as usize] += 1);
        let symbols = (1..16).flat_map(|n| (0..lens.len()).filter(move |i| lens[*i] == n).map(|i| i as u16)).collect();
        (count, symbols)
    }
    const LEN: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
    const LEN_BITS: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
    let mut b = Bits(src, 0);
    let mut out = Vec::with_capacity(want);
    loop {
        let end = b.take(1)? == 1;
        let (lits, dists) = match b.take(2)? {
            0 => {
                b.1 = b.1.div_ceil(8) * 8;
                let n = b.take(16)? as usize;
                b.take(16)?;
                let at = b.1 / 8;
                out.extend_from_slice(src.get(at..at + n)?);
                b.1 += n * 8;
                if end || out.len() >= want {
                    break;
                }
                continue;
            }
            1 => {
                let lens: Vec<u8> = (0..288).map(|i| match i { 0..=143 => 8, 144..=255 => 9, 256..=279 => 7, _ => 8 }).collect();
                (table(&lens), table(&[5; 30]))
            }
            2 => {
                let (nl, nd, nc) = (b.take(5)? as usize + 257, b.take(5)? as usize + 1, b.take(4)? as usize + 4);
                let mut lens = [0u8; 19];
                for i in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15].into_iter().take(nc) {
                    lens[i] = b.take(3)? as u8;
                }
                let codes = table(&lens);
                let mut lens = Vec::with_capacity(nl + nd);
                while lens.len() < nl + nd {
                    match b.code(&codes)? {
                        16 => {
                            let v = *lens.last()?;
                            let n = 3 + b.take(2)?;
                            lens.extend((0..n).map(|_| v));
                        }
                        17 => lens.extend((0..3 + b.take(3)?).map(|_| 0)),
                        18 => lens.extend((0..11 + b.take(7)?).map(|_| 0)),
                        v => lens.push(v as u8),
                    }
                }
                (table(&lens[..nl]), table(&lens[nl..nl + nd]))
            }
            _ => return None,
        };
        loop {
            match b.code(&lits)? {
                v @ 0..=255 => out.push(v as u8),
                256 => break,
                v => {
                    let i = v as usize - 257;
                    let n = *LEN.get(i)? as usize + b.take(LEN_BITS[i] as u32)? as usize;
                    let d = b.code(&dists)? as u32;
                    let far = if d < 4 { d + 1 } else { let e = d / 2 - 1; ((2 + d % 2) << e) + 1 + b.take(e)? } as usize;
                    let from = out.len().checked_sub(far)?;
                    for k in 0..n {
                        out.push(out[from + k]);
                    }
                }
            }
            if out.len() > want + 258 {
                return None;
            }
        }
        if end {
            break;
        }
    }
    (out.len() >= want).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rects(shown: &Shown, uv: [f32; 4]) -> Option<Vec<[f32; 4]>> {
        match part_of(shown, uv) {
            Part::Whole => None,
            Part::Rects(r) => Some(r),
        }
    }

    #[test]
    fn a_clear_corner_draws_nothing() {
        assert_eq!(rects(&[0; 64], [24.02, 0.02, 31.98, 7.98]), Some(vec![]));
        // A body part does, as in Java, however clear its skin.
        assert_eq!(rects(&[0; 64], [8.0, 8.0, 16.0, 16.0]), None);
    }

    #[test]
    fn the_games_own_skins_have_no_faces() {
        assert!(is_default("entity/player/slim/kai") && is_default("textures/entity/player/wide/steve.png"));
        assert!(!is_default("skins/0123abcd") && !is_default(""));
        // Kai's stray texels lie here, in the outer layer.
        assert_eq!(rects(&[0; 64], [16.0, 34.0, 18.0, 35.0]), Some(vec![]));
        // An unread skin's outer layer is left to its texture.
        assert_eq!(rects(&unread(), [16.0, 34.0, 18.0, 35.0]), None);
        assert_eq!(rects(&unread(), [12.0, 16.0, 15.0, 17.0]), Some(vec![]));
    }

    #[test]
    fn a_painted_corner_draws_what_is_painted() {
        let mut s = [0u64; 64];
        assert_eq!(rects(&[!0; 64], [24.0, 0.0, 32.0, 8.0]), None);
        s[16] = 0b11 << 12;
        assert_eq!(rects(&s, [12.0, 16.0, 16.0, 18.0]), Some(vec![[0.0, 0.0, 0.5, 0.5]]));
        assert_eq!(rects(&s, [16.0, 16.0, 12.0, 18.0]), Some(vec![[0.5, 0.0, 1.0, 0.5]]));
    }

    #[test]
    fn broken_files_are_refused() {
        assert!(alpha(b"").is_none());
        assert!(alpha(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR").is_none());
        assert!(inflate(&[7, 7, 7], 10).is_none());
        assert!(inflate(&[], 1).is_none());
    }
}
