//! The pack's own settings on the mod's page in Options > Mods. `register.rs` lists them
//! (tools/bundle_pack.py writes it from the pack's manifest), so none is named here. The page
//! has no multiple choice: such a setting becomes one switch per option.

use crate::json::{self, Value};
use mod_api::{ClientHost, Registrar};
use mod_api::SettingSpec;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

/// What the mod must know before the game's resources are readable.
pub fn registered() -> &'static Value {
    static R: OnceLock<Value> = OnceLock::new();
    R.get_or_init(|| json::from_str(crate::register::DATA).unwrap_or(Value::Null))
}

fn list() -> impl Iterator<Item = &'static Value> {
    registered().get("settings").and_then(|s| s.as_array()).map(|a| a.as_slice()).unwrap_or(&[]).iter()
}

fn text(v: &'static Value, key: &str) -> &'static str {
    v.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

/// Each option's key (its translation key's end) and the pack's own name for it.
fn options(s: &'static Value) -> Vec<(&'static str, &'static str)> {
    let all = s.get("options").and_then(|o| o.as_array()).map(|a| a.as_slice()).unwrap_or(&[]);
    all.iter().filter_map(|o| Some((o.as_array()?.first()?.as_str()?, o.as_array()?.get(1)?.as_str()?))).collect()
}

fn is_on(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Bool(true)))
}

fn default_of(s: &'static Value, option: &str) -> bool {
    match s.get("default") {
        Some(Value::Array(a)) => a.iter().any(|d| d.as_str() == Some(option)),
        Some(d) => d.as_str() == Some(option),
        None => false,
    }
}

pub fn register(r: &mut dyn Registrar) {
    let lang = |key: &str| format!("{}.setting.{key}", crate::NS);
    for s in list() {
        let key = text(s, "key");
        let mut specs = Vec::new();
        match text(s, "type") {
            "toggle" => specs.push((SettingSpec::toggle(key, lang(key), is_on(s.get("default"))), key)),
            "dropdown" => {
                let o = options(s);
                let default = o.iter().position(|(_, name)| default_of(s, name)).unwrap_or(0);
                specs.push((SettingSpec::choice(key, lang(key), o.iter().map(|(k, _)| lang(k)), default), key));
            }
            _ => specs.extend(options(s).into_iter().map(|(k, name)| (SettingSpec::toggle(k, lang(k), default_of(s, name)), k))),
        }
        for (mut spec, k) in specs {
            if is_on(s.get("tip")) {
                spec = spec.tooltip(lang(&format!("{k}.tip")));
            }
            if let Err(e) = r.register_setting(spec) {
                crate::debug(&format!("setting {k}: {e}"));
            }
        }
    }
}

/// The pack's name for each setting -> its selected options (a switch that is on: `on`).
static NOW: RwLock<Option<HashMap<&'static str, Vec<&'static str>>>> = RwLock::new(None);

/// Reads what the player chose.
pub fn read(host: &dyn ClientHost) {
    let mut now = HashMap::new();
    for s in list() {
        let key = text(s, "key");
        let on = |k: &str, default: bool| host.setting_bool(k).unwrap_or(default);
        let picked = match text(s, "type") {
            "toggle" => on(key, is_on(s.get("default"))).then_some("on").into_iter().collect(),
            "dropdown" => {
                let o = options(s);
                let i = host.setting_choice(key).map(|i| i as usize).or_else(|| o.iter().position(|(_, name)| default_of(s, name)));
                i.and_then(|i| o.get(i)).map(|(_, name)| *name).into_iter().collect()
            }
            _ => options(s).into_iter().filter(|(k, name)| on(k, default_of(s, name))).map(|(_, name)| name).collect(),
        };
        now.insert(text(s, "name"), picked);
    }
    crate::debug(&format!("{} pack settings: {now:?}", now.len()));
    *NOW.write().unwrap_or_else(|p| p.into_inner()) = Some(now);
}

/// `q.is_pack_setting_selected` (with an option) and `q.is_pack_setting_enabled` (without).
pub fn selected(name: &str, option: Option<&str>) -> bool {
    let now = NOW.read().unwrap_or_else(|p| p.into_inner());
    now.as_ref().and_then(|m| m.get(name)).is_some_and(|v| option.map_or(!v.is_empty(), |o| v.contains(&o)))
}
