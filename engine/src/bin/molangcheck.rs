//! Loads A&S (pack + subpack), then reports every Molang string that failed to parse, and
//! evaluates each compiled program once against a host that answers every query 0 to catch
//! panics. Usage: molangcheck <pack dir> <subpack>
use actions_engine::molang::{Env, Host, Value, Vars};
use actions_engine::Pack;
use std::path::Path;

struct Zero;
impl Host for Zero {
    fn query(&mut self, _: &str, _: &[Value]) -> Option<Value> {
        Some(Value::Num(0.0))
    }
    fn random(&mut self) -> f64 {
        0.5
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let pack = Pack::load(Path::new(&a[1]), Some(a[2].as_str()));
    let errors = pack.compiler.errors();
    println!("{} distinct Molang strings, {} failed to parse", pack.compiler.len(), errors.len());
    for (src, e) in errors.iter().take(40) {
        let s: String = src.chars().take(160).collect();
        println!("  {e}: {s}");
    }
    std::panic::set_hook(Box::new(|_| {}));
    let mut panics = 0;
    for (src, prog) in pack.compiler.programs() {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (mut vars, mut temps) = (Vars::default(), Vars::default());
            let mut h = Zero;
            let mut env = Env { vars: &mut vars, temps: &mut temps, host: &mut h, this: 0.0 };
            prog.eval(&mut env);
        }));
        if r.is_err() {
            panics += 1;
            if panics <= 10 {
                println!("  panic: {}", src.chars().take(160).collect::<String>());
            }
        }
    }
    println!("{panics} panicked when evaluated");
}
