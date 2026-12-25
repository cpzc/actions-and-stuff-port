//! Render controllers: which geometry, textures and materials an entity draws with, and
//! which of its bones show, each chosen by Molang every frame.

use crate::json::Value as Json;
use crate::molang::{Compiler, Program, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// A choice of resource: a fixed short name, an array entry, or a Molang expression that
/// yields a short name (`v.x ? Geometry.a : Geometry.b`).
#[derive(Clone, Debug)]
pub enum Pick {
    Name(String),
    /// `Array.name[index]`: the array's entries and the index expression.
    Array(Vec<Pick>, Arc<Program>),
    Expr(Arc<Program>),
}

#[derive(Clone, Debug)]
pub struct RenderController {
    pub id: String,
    pub geometry: Option<Pick>,
    pub textures: Vec<Pick>,
    /// Bone pattern (`*`, `arm*`) to material, in order: the last match wins.
    pub materials: Vec<(String, Pick)>,
    /// Bone pattern to visibility, in order: the last match wins.
    pub part_visibility: Vec<(String, Arc<Program>)>,
    /// `is_hurt_color`'s r, g, b, a. Bedrock runs them only while the entity flashes red, and
    /// A&S uses that to set variables (`v.tsrqrd=1`) that start its hurt animations; the
    /// colour is the flash (mixed in by `a`, as `overlay_color`). None: Bedrock's own red.
    pub hurt_color: Option<[Arc<Program>; 4]>,
    /// `color`: a multiply colour, `this` reading 1 (A&S: leather dye through
    /// `q.armor_color_slot`, the warden's fading spots and tendrils through `a`).
    pub color: Option<[Arc<Program>; 4]>,
    /// `uv_anim`: offset u, v and scale u, v, in whole-texture units (uv * scale + offset).
    pub uv_anim: Option<[Arc<Program>; 4]>,
    /// `ignore_lighting`: drawn fully lit.
    pub ignore_lighting: Option<Arc<Program>>,
    /// `light_color_multiplier`: the light scaled (A&S: above 1 for flashes).
    pub light_mult: Option<Arc<Program>>,
    /// `overlay_color`'s r, g, b, a: Bedrock mixes the texture toward this colour by `a`.
    pub overlay: Option<[Arc<Program>; 4]>,
    /// `on_fire_color`: the overlay in its place while the entity burns (A&S: an orange flicker).
    pub on_fire: Option<[Arc<Program>; 4]>,
}

/// Bedrock's own render controllers, which a pack names without defining:
/// `controller.render.default` (and `item_default`, and `armor` for worn pieces) draw `Geometry.default` with
/// `Texture.default` under `Material.default`. A&S 1.13 uses it for 31 held items (carrot,
/// cookie, cake...).
pub fn builtin(id: &str) -> Option<Arc<RenderController>> {
    // Built once per id: the runner asks every frame for each held item that uses one.
    static BUILT: std::sync::OnceLock<[Arc<RenderController>; 3]> = std::sync::OnceLock::new();
    let i = match id {
        "controller.render.default" => 0,
        "controller.render.item_default" => 1,
        "controller.render.armor" => 2,
        _ => return None,
    };
    let built = BUILT.get_or_init(|| {
        ["controller.render.default", "controller.render.item_default", "controller.render.armor"].map(|id| build_builtin(id))
    });
    Some(built[i].clone())
}

fn build_builtin(id: &str) -> Arc<RenderController> {
    let d = || Pick::Name("default".into());
    Arc::new(RenderController {
        id: id.to_string(),
        geometry: Some(d()),
        textures: vec![d()],
        materials: vec![("*".into(), d())],
        part_visibility: Vec::new(),
        hurt_color: None,
        color: None,
        uv_anim: None,
        ignore_lighting: None,
        light_mult: None,
        overlay: None,
        on_fire: None,
    })
}

/// `Geometry.x`, `Texture.x` and `Material.x` become the string `'x'`, so an expression
/// evaluates to a short name. `Array.x[i]` inside a larger expression (A&S 1.13:
/// `c ? (Array.a[v.i]) : Array.b[v.j]`) becomes `q.__array_pick(i, entries...)`, which the
/// evaluator answers with entry `floor(i)` clamped to the array, as a whole-expression array
/// pick does. (Arrays run to dozens of entries: a `?:` chain overflowed the parser's stack.)
fn to_molang(src: &str, arrays: &HashMap<String, Vec<String>>) -> String {
    let mut out = String::with_capacity(src.len());
    let b = src.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let rest = &src[i..];
        let lower = rest.get(..9).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
        let prefix = ["geometry.", "texture.", "material."].into_iter().find(|p| lower.starts_with(p));
        let boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'.');
        if boundary && rest.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("array.")) {
            let mut end = i + 6;
            while end < b.len() && (b[end].is_ascii_alphanumeric() || b[end] == b'_') {
                end += 1;
            }
            let name = src[i..end].to_ascii_lowercase();
            if let (Some(entries), Some(b'[')) = (arrays.get(&name), b.get(end)) {
                // The matching `]`.
                let mut depth = 0;
                let mut close = None;
                for (k, &ch) in b.iter().enumerate().skip(end) {
                    match ch {
                        b'[' => depth += 1,
                        b']' => {
                            depth -= 1;
                            if depth == 0 {
                                close = Some(k);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(close) = close {
                    let idx = to_molang(&src[end + 1..close], arrays);
                    let mut chain = format!("q.__array_pick({idx}");
                    for e in entries {
                        chain.push(',');
                        chain.push_str(&to_molang(e, arrays));
                    }
                    chain.push(')');
                    if entries.is_empty() {
                        chain = "''".into();
                    }
                    out.push('(');
                    out.push_str(&chain);
                    out.push(')');
                    i = close + 1;
                    continue;
                }
            }
        }
        if let (Some(p), true) = (prefix, boundary) {
            let start = i + p.len();
            let mut end = start;
            while end < b.len() && (b[end].is_ascii_alphanumeric() || b[end] == b'_') {
                end += 1;
            }
            out.push('\'');
            out.push_str(&src[start..end]);
            out.push('\'');
            i = end;
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    out
}

fn pick(src: &str, arrays: &HashMap<String, Vec<String>>, c: &Compiler) -> Pick {
    let s = src.trim();
    let lower = s.to_ascii_lowercase();
    // A plain `Geometry.x`.
    for p in ["geometry.", "texture.", "material."] {
        if let Some(name) = lower.strip_prefix(p) {
            if name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
                return Pick::Name(s[p.len()..].to_string());
            }
        }
    }
    // `Array.x[expr]` as the whole expression.
    if lower.starts_with("array.") && s.ends_with(']') {
        if let Some(open) = s.find('[') {
            let name = lower[..open].to_string();
            if let Some(entries) = arrays.get(&name) {
                let items = entries.iter().map(|e| pick(e, arrays, c)).collect();
                return Pick::Array(items, c.compile(&s[open + 1..s.len() - 1]));
            }
        }
    }
    Pick::Expr(c.compile(&to_molang(s, arrays)))
}

fn bool_program(v: &Json, c: &Compiler) -> Arc<Program> {
    match v {
        Json::Bool(b) => c.compile(if *b { "1" } else { "0" }),
        Json::Number(n) => c.compile(&n.to_string()),
        Json::String(s) => c.compile(s),
        _ => c.compile("0"),
    }
}

impl RenderController {
    pub fn parse(id: &str, j: &Json, c: &Compiler) -> RenderController {
        let mut arrays = HashMap::new();
        if let Some(Json::Object(kinds)) = j.get("arrays") {
            for (_, group) in kinds {
                if let Json::Object(m) = group {
                    for (name, list) in m {
                        let items = list.as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
                        arrays.insert(name.to_ascii_lowercase(), items);
                    }
                }
            }
        }
        let geometry = j.get("geometry").and_then(Json::as_str).map(|s| pick(s, &arrays, c));
        let textures = j
            .get("textures")
            .and_then(Json::as_array)
            .map(|a| a.iter().filter_map(Json::as_str).map(|s| pick(s, &arrays, c)).collect())
            .unwrap_or_default();
        let pairs = |key: &str| -> Vec<(String, Json)> {
            j.get(key)
                .and_then(Json::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Json::as_object)
                        .flat_map(|m| m.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.clone())).collect::<Vec<_>>())
                        .collect()
                })
                .unwrap_or_default()
        };
        let materials = pairs("materials")
            .into_iter()
            .filter_map(|(k, v)| Some((k, pick(v.as_str()?, &arrays, c))))
            .collect();
        let part_visibility = pairs("part_visibility").into_iter().map(|(k, v)| (k, bool_program(&v, c))).collect();
        let color = |key: &str| match j.get(key) {
            Some(Json::Object(m)) => {
                let ch = |k: &str| -> Arc<Program> {
                    match m.get(k) {
                        Some(Json::String(s)) => c.compile(s),
                        Some(Json::Number(n)) => c.compile(&n.to_string()),
                        // A missing channel is 0, as Bedrock reads it.
                        _ => c.compile("0"),
                    }
                };
                Some([ch("r"), ch("g"), ch("b"), ch("a")])
            }
            _ => None,
        };
        let (overlay, on_fire) = (color("overlay_color"), color("on_fire_color"));
        let hurt_color = color("is_hurt_color");
        let tint = color("color");
        let num = |v: &Json| -> Arc<Program> {
            match v {
                Json::String(s) => c.compile(s),
                Json::Number(n) => c.compile(&n.to_string()),
                Json::Bool(b) => c.compile(if *b { "1" } else { "0" }),
                _ => c.compile("0"),
            }
        };
        let uv_anim = j.get("uv_anim").and_then(|u| {
            let pair = |k: &str, d: &str| -> [Arc<Program>; 2] {
                match u.get(k).and_then(Json::as_array) {
                    Some(a) if a.len() >= 2 => [num(&a[0]), num(&a[1])],
                    _ => [c.compile(d), c.compile(d)],
                }
            };
            let [ou, ov] = pair("offset", "0");
            let [su, sv] = pair("scale", "1");
            Some([ou, ov, su, sv])
        });
        let ignore_lighting = j.get("ignore_lighting").map(num);
        let light_mult = j.get("light_color_multiplier").map(num);
        RenderController {
            id: id.to_string(),
            geometry,
            textures,
            materials,
            part_visibility,
            hurt_color,
            color: tint,
            uv_anim,
            ignore_lighting,
            light_mult,
            overlay,
            on_fire,
        }
    }
}

/// Whether bone `name` (lowercase) matches a pattern with `*` wildcards.
pub fn matches(pattern: &str, name: &str) -> bool {
    fn go(p: &[u8], n: &[u8]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some((b'*', rest)) => (0..=n.len()).any(|i| go(rest, &n[i..])),
            Some((c, rest)) => n.first() == Some(c) && go(rest, &n[1..]),
        }
    }
    go(pattern.as_bytes(), name.as_bytes())
}

/// A short name out of an evaluated pick.
pub fn name_of(v: &Value) -> Option<String> {
    match v {
        Value::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_resource_names() {
        let none = HashMap::new();
        assert_eq!(to_molang("v.a ? Geometry.x_1 : Geometry.y", &none), "v.a ? 'x_1' : 'y'");
        let mut arrays = HashMap::new();
        arrays.insert("array.t".to_string(), vec!["Texture.a".to_string(), "Texture.b".to_string(), "Texture.c".to_string()]);
        assert_eq!(to_molang("Array.t[v.i]", &arrays), "(q.__array_pick(v.i,'a','b','c'))");
        assert!(matches("*", "rightarm"));
        assert!(matches("right*", "rightarm"));
        assert!(!matches("left*", "rightarm"));
    }
}
