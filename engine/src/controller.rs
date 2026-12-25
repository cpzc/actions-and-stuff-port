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
    pub blend_transition: f64,
    /// `blend_via_shortest_path`: a cross-fade into this state turns each rotation the short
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
                        let mut e = crate::anim::effects(s.get("sound_effects"), true);
                        e.extend(crate::anim::effects(s.get("particle_effects"), false));
                        e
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
