//! Molang: Bedrock's expression language.

mod eval;
mod math;
mod parser;
mod vars;

pub use eval::{equal, Env, FxHasher, FxMap, Host, Value};
pub use parser::{parse, ParseError, Program};
pub use vars::{sym, Name, Sym, Vars};

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Parses each distinct string once and remembers what failed.
#[derive(Default)]
pub struct Compiler {
    cache: Mutex<HashMap<String, Arc<Program>>>,
    errors: Mutex<Vec<(String, String)>>,
}

impl Compiler {
    pub fn compile(&self, src: &str) -> Arc<Program> {
        if let Some(p) = self.cache.lock().unwrap().get(src) {
            return p.clone();
        }
        let prog = match parse(src) {
            Ok(p) => p,
            Err(e) => {
                self.errors.lock().unwrap().push((src.to_string(), e.to_string()));
                Program { statements: Vec::new(), complex: false }
            }
        };
        let prog = Arc::new(prog);
        self.cache.lock().unwrap().insert(src.to_string(), prog.clone());
        prog
    }

    pub fn errors(&self) -> Vec<(String, String)> {
        self.errors.lock().unwrap().clone()
    }

    /// Every parsed string and its program (for offline checks).
    pub fn programs(&self) -> Vec<(String, Arc<Program>)> {
        self.cache.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    pub fn len(&self) -> usize {
        self.cache.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
