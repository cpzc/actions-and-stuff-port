//! Animation controllers (`animation_controllers/*.json`): state machines whose
//! states play animations and switch on Molang conditions.

use crate::molang::{Compiler, Program};
use crate::json::Value as Json;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct State {
    pub name: String,
    /// Short names (resolved through the entity's `animations`), with an optional blend.
    pub animations: Vec<(String, Option<Arc<Program>>)>,
    pub transitions: Vec<(String, Arc<Program>)>,
    pub on_entry: Vec<Arc<Program>>,
    pub on_exit: Vec<Arc<Program>>,
    /// Seconds this state takes to fade out once it is left.
    pub blend_transition: f64,
    /// A `blend_transition` given as a curve: the weight of the state being left, by time.
    /// Empty for a plain number of seconds.
    pub blend_curve: Vec<(f64, f64)>,
    /// `blend_via_shortest_path`: the cross-fade out of this state turns each rotation the short
    /// way round (350 to 10 passes through 0, not 180).
    pub shortest: bool,
    /// Sounds and particles started on entering the state.
    pub effects: Vec<crate::anim::Effect>,
}

#[derive(Clone, Debug)]
pub struct Controller {
    pub id: String,
    pub initial: usize,
    pub states: Vec<State>,
}

impl State {
    /// How much of the next state shows `elapsed` seconds after leaving this one, 0 to 1.
    pub fn fade_in(&self, elapsed: f64, length: f64) -> f64 {
        let c = &self.blend_curve;
        let i = c.partition_point(|(t, _)| *t <= elapsed);
        let left = match (i.checked_sub(1).map(|i| c[i]), c.get(i)) {
            (Some((t0, a)), Some((t1, b))) => a + (b - a) * (elapsed - t0) / (t1 - t0),
            (Some((_, v)), None) | (None, Some(&(_, v))) => v,
            (None, None) => 1.0 - elapsed / length,
        };
        (1.0 - left).clamp(0.0, 1.0)
    }
}

impl Controller {
    pub fn state_index(&self, name: &str) -> Option<usize> {
        self.states.iter().position(|s| s.name == name)
    }

    pub fn parse(id: &str, j: &Json, c: &Compiler) -> Controller {
        let mut states = Vec::new();
        if let Some(Json::Object(ss)) = j.get("states") {
            for (name, s) in ss {
                states.push(State {
                    name: name.clone(),
                    animations: entries(s.get("animations"), c),
                    transitions: s
                        .get("transitions")
                        .and_then(|t| t.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|t| t.as_object())
                                .flat_map(|o| o.iter())
                                .map(|(k, v)| (k.clone(), program(v, c)))
                                .collect()
                        })
                        .unwrap_or_default(),
                    on_entry: scripts(s.get("on_entry"), c),
                    on_exit: scripts(s.get("on_exit"), c),
                    effects: {
                        let mut e = crate::anim::effects(s.get("sound_effects"), true, c);
                        e.extend(crate::anim::effects(s.get("particle_effects"), false, c));
                        e
                    },
                    blend_curve: match s.get("blend_transition") {
                        Some(Json::Object(o)) => {
                            let mut c: Vec<(f64, f64)> = o.iter().filter_map(|(k, v)| Some((k.trim().parse().ok()?, v.as_f64()?))).collect();
                            c.sort_by(|a, b| a.0.total_cmp(&b.0));
                            c
                        }
                        _ => Vec::new(),
                    },
                    shortest: s.get("blend_via_shortest_path").and_then(Json::as_bool).unwrap_or(false),
                    blend_transition: match s.get("blend_transition") {
                        Some(Json::Number(n)) => *n,
                        // A curve ({"0.0": 1, "0.2": 0}): its last time is the length.
                        Some(Json::Object(o)) => {
                            o.keys().filter_map(|k| k.parse::<f64>().ok()).fold(0.0, f64::max)
                        }
                        _ => 0.0,
                    },
                });
            }
        }
        let initial = j
            .get("initial_state")
            .and_then(|v| v.as_str())
            .and_then(|n| states.iter().position(|s| s.name == n))
            .or_else(|| states.iter().position(|s| s.name == "default"))
            .unwrap_or(0);
        Controller { id: id.to_string(), initial, states }
    }
}

pub(crate) fn program(v: &Json, c: &Compiler) -> Arc<Program> {
    match v {
        Json::String(s) => c.compile(s),
        Json::Number(n) => c.compile(&n.to_string()),
        Json::Bool(b) => c.compile(if *b { "1" } else { "0" }),
        _ => c.compile("0"),
    }
}

/// `["a", {"b": "expr"}]`.
pub(crate) fn entries(v: Option<&Json>, c: &Compiler) -> Vec<(String, Option<Arc<Program>>)> {
    let mut out = Vec::new();
    if let Some(Json::Array(a)) = v {
        for e in a {
            match e {
                Json::String(s) => out.push((s.clone(), None)),
                Json::Object(o) => {
                    for (k, v) in o {
                        out.push((k.clone(), Some(program(v, c))));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Molang scripts, leaving out events (`@s ...`) and commands (`/...`).
pub(crate) fn scripts(v: Option<&Json>, c: &Compiler) -> Vec<Arc<Program>> {
    let list: Vec<&str> = match v {
        Some(Json::Array(a)) => a.iter().filter_map(|x| x.as_str()).collect(),
        Some(Json::String(s)) => vec![s.as_str()],
        _ => Vec::new(),
    };
    list.into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('@') && !s.starts_with('/'))
        .map(|s| c.compile(s))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fade_follows_its_curve() {
        let j = crate::json::from_str(r#"{"states":{"a":{"blend_transition":{"0.0":1,"0.1":0.5,"0.5":0}},"b":{"blend_transition":0.4}}}"#).unwrap();
        let c = Controller::parse("c", &j, &Compiler::default());
        let at = |s: &str, t: f64| {
            let s = &c.states[c.state_index(s).unwrap()];
            s.fade_in(t, s.blend_transition)
        };
        for (s, t, want) in [("a", 0.0, 0.0), ("a", 0.05, 0.25), ("a", 0.1, 0.5), ("a", 0.3, 0.75), ("a", 0.5, 1.0), ("b", 0.1, 0.25), ("b", 0.4, 1.0)] {
            assert!((at(s, t) - want).abs() < 1e-9, "{s} {t}");
        }
    }
}
