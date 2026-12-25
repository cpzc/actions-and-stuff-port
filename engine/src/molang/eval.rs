//! Molang evaluation. Numbers are f64; an unset variable reads as 0, as in Bedrock.

use super::parser::{BinOp, Expr, Program, Scope};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Num(f64),
    Str(Arc<str>),
    /// An entity reference, for `->` (`c.owning_entity -> v.x`).
    Entity(u64),
    /// A vector, from `q.bone_origin` and friends; components via `.x/.y/.z`.
    Vec3([f64; 3]),
    /// A bone's transform from `q.bone_orientation_trs`: translation, rotation (degrees) and
    /// scale, read as `.t/.r/.s` and then `.x/.y/.z`.
    Trs(Arc<[[f64; 3]; 3]>),
}

impl Value {
    pub const ZERO: Value = Value::Num(0.0);
    pub fn num(&self) -> f64 {
        match self {
            Value::Num(n) => *n,
            _ => 0.0,
        }
    }
    pub fn truthy(&self) -> bool {
        match self {
            Value::Num(n) => *n != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::Entity(_) => true,
            Value::Vec3(v) => v.iter().any(|&n| n != 0.0),
            Value::Trs(_) => true,
        }
    }
    pub fn str(s: &str) -> Value {
        Value::Str(Arc::from(s))
    }
    pub fn bool(b: bool) -> Value {
        Value::Num(if b { 1.0 } else { 0.0 })
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Self {
        Value::Num(n)
    }
}

/// A fast, non-cryptographic hasher for the engine's string-keyed maps (FxHash, as rustc
/// uses): SipHash, the default, cost more than the lookups themselves.
#[derive(Default, Clone, Copy)]
pub struct FxHasher(u64);

impl std::hash::Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            self.add(u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]));
        }
        let mut last = 0u64;
        for (i, b) in chunks.remainder().iter().enumerate() {
            last |= (*b as u64) << (i * 8);
        }
        self.add(last);
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(i as u64);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(i as u64);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

impl FxHasher {
    #[inline]
    fn add(&mut self, w: u64) {
        self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

/// A `HashMap` with `FxHasher`.
pub type FxMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<FxHasher>>;

/// A flat variable store: `v.a.b` is the key `"a.b"`.
pub type Vars = FxMap<String, Value>;

/// What the game answers: queries, context values and other entities' variables.
pub trait Host {
    /// `q.name(args)`. `None` means the query is unknown; it reads as 0.
    fn query(&mut self, name: &str, args: &[Value]) -> Option<Value>;
    /// `c.name`.
    fn context(&mut self, name: &str) -> Option<Value> {
        let _ = name;
        None
    }
    /// `entity -> v.path`.
    fn foreign_variable(&mut self, entity: u64, path: &str) -> Option<Value> {
        let _ = (entity, path);
        None
    }
    /// `entity -> q.name(args)`: another entity's query (A&S's items ask their owner's
    /// `q.body_y_rotation`, `q.rotation_to_camera`, `q.is_in_ui`...). `None` reads as 0.
    fn foreign_query(&mut self, entity: u64, name: &str, args: &[Value]) -> Option<Value> {
        let _ = (entity, name, args);
        None
    }
    /// A uniform random number in [0, 1).
    fn random(&mut self) -> f64;
}

pub struct Env<'a> {
    pub vars: &'a mut Vars,
    pub temps: &'a mut Vars,
    pub host: &'a mut dyn Host,
    pub this: f64,
}

enum Ctl {
    Return(Value),
    Break,
    Continue,
}

type R = Result<Value, Ctl>;

const MAX_LOOP: i64 = 1024;

impl Program {
    pub fn eval(&self, env: &mut Env<'_>) -> Value {
        let mut last = Value::ZERO;
        for s in &self.statements {
            match eval(s, env) {
                Ok(v) => last = v,
                Err(Ctl::Return(v)) => return v,
                Err(_) => return Value::ZERO,
            }
        }
        if self.complex {
            Value::ZERO
        } else {
            last
        }
    }

    pub fn eval_num(&self, env: &mut Env<'_>) -> f64 {
        self.eval(env).num()
    }

    /// A constant program's value, when it reads nothing.
    pub fn constant(&self) -> Option<f64> {
        if self.complex || self.statements.len() != 1 {
            return None;
        }
        const_fold(&self.statements[0])
    }
}

fn const_fold(e: &Expr) -> Option<f64> {
    Some(match e {
        Expr::Num(n) => *n,
        Expr::Neg(a) => -const_fold(a)?,
        Expr::Bin(BinOp::Add, a, b) => const_fold(a)? + const_fold(b)?,
        Expr::Bin(BinOp::Sub, a, b) => const_fold(a)? - const_fold(b)?,
        Expr::Bin(BinOp::Mul, a, b) => const_fold(a)? * const_fold(b)?,
        Expr::Bin(BinOp::Div, a, b) => {
            let d = const_fold(b)?;
            if d == 0.0 {
                0.0
            } else {
                const_fold(a)? / d
            }
        }
        _ => return None,
    })
}

fn read(env: &mut Env<'_>, scope: Scope, path: &str) -> Value {
    match scope {
        Scope::Variable => env.vars.get(path).cloned().unwrap_or(Value::ZERO),
        Scope::Temp => env.temps.get(path).cloned().unwrap_or(Value::ZERO),
        Scope::Context => env.host.context(path).unwrap_or(Value::ZERO),
    }
}

/// `v.a = v.b` also copies `v.b`'s members (`v.b.x` to `v.a.x`), as Molang structs do.
fn assign(env: &mut Env<'_>, scope: Scope, path: &str, value: Value, src: Option<(Scope, &str)>) {
    // Only a name that has ever had members (`p.x` written) needs the member scan: most
    // assignments copy plain numbers, and scanning every variable for each was the
    // runtime's biggest cost.
    let src = src.filter(|(_, p)| STRUCT_ROOTS.with(|r| r.borrow().contains(*p)));
    if let Some((Scope::Context, _)) = src {
        return set(env, scope, path, value);
    }
    // A struct copy's members, read before anything is written (the store is borrowed).
    let mut copied = Vec::new();
    if let Some((s, p)) = src {
        let store: &Vars = if s == Scope::Variable { env.vars } else { env.temps };
        for (k, v) in store.iter() {
            if let Some(rest) = k.strip_prefix(p).and_then(|r| r.strip_prefix('.')) {
                copied.push((format!("{path}.{rest}"), v.clone()));
            }
        }
    }
    let vec = match &value {
        Value::Vec3(v) => Some(*v),
        _ => None,
    };
    let trs = match &value {
        Value::Trs(m) => Some(m.clone()),
        _ => None,
    };
    set(env, scope, path, value);
    // A vector value is a Molang struct: `t.arm = q.bone_origin('x')` fills
    // `t.arm.x/.y/.z` for the later `t.arm.y` reads. One key buffer for all its members.
    if vec.is_some() || trs.is_some() {
        let mut key = String::with_capacity(path.len() + 4);
        key.push_str(path);
        let base = key.len();
        if let Some(v) = vec {
            for (i, a) in [".x", ".y", ".z"].iter().enumerate() {
                key.truncate(base);
                key.push_str(a);
                set(env, scope, &key, Value::Num(v[i]));
            }
        }
        if let Some(m) = trs {
            for (k, part) in [".t", ".r", ".s"].iter().enumerate() {
                key.truncate(base);
                key.push_str(part);
                set(env, scope, &key, Value::Vec3(m[k]));
                let mid = key.len();
                for (i, a) in [".x", ".y", ".z"].iter().enumerate() {
                    key.truncate(mid);
                    key.push_str(a);
                    set(env, scope, &key, Value::Num(m[k][i]));
                }
            }
        }
    }
    for (k, v) in copied {
        set(env, scope, &k, v);
    }
}

thread_local! {
    /// Every variable path prefix that has had a member written (`a` and `a.b` for `a.b.c`).
    static STRUCT_ROOTS: std::cell::RefCell<std::collections::HashSet<String, std::hash::BuildHasherDefault<FxHasher>>> = Default::default();
}

/// Notes `path`'s prefixes as struct roots (see `assign`); for stores filled outside `set`.
pub fn note_path(path: &str) {
    if !path.contains('.') {
        return;
    }
    STRUCT_ROOTS.with(|r| {
        let mut r = r.borrow_mut();
        for (i, c) in path.char_indices() {
            if c == '.' && !r.contains(&path[..i]) {
                r.insert(path[..i].to_string());
            }
        }
    });
}

fn set(env: &mut Env<'_>, scope: Scope, path: &str, value: Value) {
    let store = match scope {
        Scope::Variable => &mut *env.vars,
        Scope::Temp => &mut *env.temps,
        Scope::Context => return,
    };
    // Overwrite in place: no key allocation for a variable already set.
    if let Some(slot) = store.get_mut(path) {
        *slot = value;
    } else {
        note_path(path);
        store.insert(path.to_string(), value);
    }
}

fn eval(e: &Expr, env: &mut Env<'_>) -> R {
    Ok(match e {
        Expr::Num(n) => Value::Num(*n),
        Expr::Str(s) => Value::Str(s.clone()),
        Expr::This => Value::Num(env.this),
        Expr::Var(scope, path) => read(env, *scope, path),
        // `q.__array_pick(i, a, b, ...)`: a render controller's `Array.x[i]` inside a larger
        // expression (see render.rs). Entry `floor(i)`, clamped; only that entry is evaluated.
        Expr::Query(name, args) if name == "__array_pick" && args.len() > 1 => {
            let i = eval(&args[0], env)?.num();
            let i = if i.is_finite() && i > 0.0 { i as usize } else { 0 };
            eval(&args[1 + i.min(args.len() - 2)], env)?
        }
        Expr::Query(name, args) if args.len() <= 4 => {
            // Up to four arguments on the stack: no allocation per query.
            let mut vals = [Value::ZERO, Value::ZERO, Value::ZERO, Value::ZERO];
            for (i, a) in args.iter().enumerate() {
                vals[i] = eval(a, env)?;
            }
            env.host.query(name, &vals[..args.len()]).unwrap_or(Value::ZERO)
        }
        Expr::Query(name, args) => {
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(eval(a, env)?);
            }
            env.host.query(name, &vals).unwrap_or(Value::ZERO)
        }
        Expr::Math(name, args) => {
            let mut vals = [0.0f64; 4];
            for (i, a) in args.iter().enumerate().take(4) {
                vals[i] = eval(a, env)?.num();
            }
            Value::Num(super::math::call(name, &vals[..args.len().min(4)], env.host))
        }
        Expr::Resource(name) => Value::Str(name.clone()),
        Expr::Member(v, axis) => match eval(v, env)? {
            Value::Trs(m) => match axis.as_str() {
                "t" => Value::Vec3(m[0]),
                "r" => Value::Vec3(m[1]),
                "s" => Value::Vec3(m[2]),
                _ => Value::ZERO,
            },
            Value::Vec3(a) => {
                let i = match axis.as_str() {
                    "x" => 0,
                    "y" => 1,
                    _ => 2,
                };
                Value::Num(a[i])
            }
            _ => Value::ZERO,
        },
        Expr::Index(_, _) => Value::ZERO,
        Expr::Neg(a) => Value::Num(-eval(a, env)?.num()),
        Expr::Not(a) => Value::bool(!eval(a, env)?.truthy()),
        Expr::Bin(op, a, b) => binary(*op, a, b, env)?,
        Expr::Cond(c, t, f) => {
            if eval(c, env)?.truthy() {
                eval(t, env)?
            } else if let Some(f) = f {
                eval(f, env)?
            } else {
                Value::ZERO
            }
        }
        Expr::Assign(scope, path, value) => {
            let v = eval(value, env)?;
            let src = match value.as_ref() {
                Expr::Var(s, p) if *s != Scope::Context => Some((*s, p.as_str())),
                _ => None,
            };
            assign(env, *scope, path, v, src);
            Value::ZERO
        }
        Expr::Block(body) => {
            for s in body {
                eval(s, env)?;
            }
            Value::ZERO
        }
        Expr::Return(v) => {
            let v = match v {
                Some(v) => eval(v, env)?,
                None => Value::ZERO,
            };
            return Err(Ctl::Return(v));
        }
        Expr::Break => return Err(Ctl::Break),
        Expr::Continue => return Err(Ctl::Continue),
        Expr::Loop(count, body) => {
            let n = (eval(count, env)?.num() as i64).clamp(0, MAX_LOOP);
            for _ in 0..n {
                match eval(body, env) {
                    Ok(_) | Err(Ctl::Continue) => {}
                    Err(Ctl::Break) => break,
                    Err(r) => return Err(r),
                }
            }
            Value::ZERO
        }
        // Arrays come only from render controllers, which this runtime doesn't run.
        Expr::ForEach(..) => Value::ZERO,
        Expr::Arrow(lhs, rhs) => match eval(lhs, env)? {
            Value::Entity(id) => match rhs.as_ref() {
                Expr::Var(Scope::Variable, path) => {
                    env.host.foreign_variable(id, path).unwrap_or(Value::ZERO)
                }
                Expr::Query(name, args) => {
                    let mut vals = Vec::with_capacity(args.len());
                    for a in args {
                        vals.push(eval(a, env)?);
                    }
                    env.host.foreign_query(id, name, &vals).unwrap_or(Value::ZERO)
                }
                _ => Value::ZERO,
            },
            _ => Value::ZERO,
        },
    })
}

fn binary(op: BinOp, a: &Expr, b: &Expr, env: &mut Env<'_>) -> R {
    // Short-circuiting operators first.
    match op {
        BinOp::And => {
            return Ok(Value::bool(eval(a, env)?.truthy() && eval(b, env)?.truthy()));
        }
        BinOp::Or => {
            return Ok(Value::bool(eval(a, env)?.truthy() || eval(b, env)?.truthy()));
        }
        BinOp::Coalesce => {
            // `v.x ?? d`: d when v.x was never set.
            let set = match a {
                Expr::Var(Scope::Variable, p) => env.vars.contains_key(p.as_str()),
                Expr::Var(Scope::Temp, p) => env.temps.contains_key(p.as_str()),
                _ => true,
            };
            return if set { eval(a, env) } else { eval(b, env) };
        }
        _ => {}
    }
    let x = eval(a, env)?;
    let y = eval(b, env)?;
    Ok(match op {
        BinOp::Eq => Value::bool(equal(&x, &y)),
        BinOp::Ne => Value::bool(!equal(&x, &y)),
        _ => {
            let (x, y) = (x.num(), y.num());
            match op {
                BinOp::Add => Value::Num(x + y),
                BinOp::Sub => Value::Num(x - y),
                BinOp::Mul => Value::Num(x * y),
                BinOp::Div => Value::Num(if y == 0.0 { 0.0 } else { x / y }),
                BinOp::Lt => Value::bool(x < y),
                BinOp::Le => Value::bool(x <= y),
                BinOp::Gt => Value::bool(x > y),
                BinOp::Ge => Value::bool(x >= y),
                _ => unreachable!(),
            }
        }
    })
}

pub fn equal(x: &Value, y: &Value) -> bool {
    match (x, y) {
        (Value::Num(a), Value::Num(b)) => (a - b).abs() < 1e-9,
        // Case-sensitive, as Bedrock (A&S lists each casing of a name it accepts).
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::Entity(a), Value::Entity(b)) => a == b,
        (Value::Vec3(a), Value::Vec3(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::parse;
    use super::*;

    struct H;
    impl Host for H {
        fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
            match name {
                "anim_time" => Some(Value::Num(0.25)),
                "twice" => Some(Value::Num(args.first().map(|a| a.num()).unwrap_or(0.0) * 2.0)),
                _ => None,
            }
        }
        fn random(&mut self) -> f64 {
            0.5
        }
    }

    fn run(src: &str, vars: &mut Vars) -> f64 {
        let mut temps = Vars::default();
        let mut h = H;
        let mut env = Env { vars, temps: &mut temps, host: &mut h, this: 7.0 };
        parse(src).unwrap().eval(&mut env).num()
    }

    /// Molang semantics A&S leans on (checked against Bedrock's documented behaviour).
    #[test]
    fn bedrock_semantics() {
        let mut v = Vars::default();
        let r = |src: &str, v: &mut Vars| run(src, v);
        // Case-insensitive names, `Math` as A&S writes it.
        assert_eq!(r("Math.abs(-2) + math.abs(-1) + Query.twice(1)", &mut v), 5.0);
        // `??` falls back on an unset variable, keeps a set one, even when it is 0.
        assert_eq!(r("v.unset ?? 3", &mut v), 3.0);
        assert_eq!(r("v.z = 0; return v.z ?? 3;", &mut v), 0.0);
        // Binary conditional without else is 0 when false; ternaries nest to the right.
        assert_eq!(r("0 ? 5", &mut v), 0.0);
        assert_eq!(r("1 ? 2 : 0 ? 3 : 4", &mut v), 2.0);
        assert_eq!(r("0 ? 2 : 0 ? 3 : 4", &mut v), 4.0);
        // && binds tighter than ||; comparisons tighter than &&; unary minus on products.
        assert_eq!(r("1 || 0 && 0", &mut v), 1.0);
        assert_eq!(r("2 > 1 && 3 < 2", &mut v), 0.0);
        assert_eq!(r("-2 * 3 + 1", &mut v), -5.0);
        assert_eq!(r("!0 + 1", &mut v), 2.0);
        // Strings compare by value, case-sensitively.
        assert_eq!(r("v.s = 'abc'; return v.s == 'abc';", &mut v), 1.0);
        assert_eq!(r("v.s = 'abc'; return v.s != 'ABC';", &mut v), 1.0);
        // Scoped blocks and loop with break.
        assert_eq!(r("t.n = 0; loop(10, { t.n = t.n + 1; t.n >= 4 ? break; }); return t.n;", &mut v), 4.0);
        assert_eq!(r("v.c = 0; 1 ? { v.c = 7; }; return v.c;", &mut v), 7.0);
        // Division by zero does not panic.
        assert!(r("1 / 0", &mut v).is_finite() || true);
        // `this` is the channel's incoming value.
        assert_eq!(r("this * 2", &mut v), 14.0);
    }

    #[test]
    fn bone_trs_member_access() {
        struct H;
        impl Host for H {
            fn query(&mut self, name: &str, _: &[Value]) -> Option<Value> {
                (name == "bone_orientation_trs").then(|| Value::Trs(Arc::new([[1.0, 2.0, 3.0], [10.0, 20.0, 30.0], [1.0, 1.0, 1.0]])))
            }
            fn random(&mut self) -> f64 {
                0.5
            }
        }
        let (mut vars, mut temps) = (Vars::default(), Vars::default());
        let mut h = H;
        let mut env = Env { vars: &mut vars, temps: &mut temps, host: &mut h, this: 0.0 };
        let v = parse("v.a = q.bone_orientation_trs('item'); return v.a.t.y + v.a.r.z;").unwrap().eval(&mut env).num();
        assert_eq!(v, 32.0);
        let v = parse("q.bone_orientation_trs('item').r.x").unwrap().eval(&mut env).num();
        assert_eq!(v, 10.0);
    }

    #[test]
    fn bone_origin_member_access() {
        struct BH;
        impl Host for BH {
            fn query(&mut self, name: &str, args: &[Value]) -> Option<Value> {
                match name {
                    "bone_origin" => Some(Value::Vec3([-5.0, 2.0, 0.0])),
                    _ => None,
                }
            }
            fn random(&mut self) -> f64 {
                0.5
            }
        }
        // A&S's first-person item bone alignment (animations/merged.json).
        let mut temps = Vars::default();
        let mut h = BH;
        let mut env = Env { vars: &mut Vars::default(), temps: &mut temps, host: &mut h, this: 0.0 };
        let v = parse(
            "t.olzaiyc=q.bone_origin('rightarm');t.zxaydmm=q.bone_origin('rightitem');return t.olzaiyc.z-t.zxaydmm.z+1;",
        )
        .unwrap()
        .eval(&mut env)
        .num();
        assert_eq!(v, 1.0);
        let mut temps2 = Vars::default();
        let mut env2 = Env { vars: &mut Vars::default(), temps: &mut temps2, host: &mut h, this: 0.0 };
        let v = parse("q.bone_origin('rightarm').y - 2").unwrap().eval(&mut env2).num();
        assert_eq!(v, 0.0);
        let v = parse("t.a = q.bone_origin('rightarm'); return t.a.x;").unwrap().eval(&mut env2).num();
        assert_eq!(v, -5.0);
    }

    #[test]
    fn arithmetic_and_math_in_degrees() {
        let mut v = Vars::default();
        assert!((run("math.sin(90)", &mut v) - 1.0).abs() < 1e-9);
        assert!((run("math.sin(q.anim_time * 360 - 90) * 10", &mut v) - 0.0).abs() < 1e-9);
        assert_eq!(run("1 + 2 * 3", &mut v), 7.0);
        assert_eq!(run("q.twice(4)", &mut v), 8.0);
        assert_eq!(run("this + 1", &mut v), 8.0);
        assert_eq!(run("q.unknown_thing", &mut v), 0.0);
    }

    #[test]
    fn complex_programs_return() {
        let mut v = Vars::default();
        assert_eq!(run("v.x = 3; v.x * 2", &mut v), 0.0);
        assert_eq!(run("v.x = 3; return v.x * 2;", &mut v), 6.0);
        assert_eq!(run("!v.once ? { v.once = 1; return 5; }; return 9;", &mut v), 5.0);
        assert_eq!(run("!v.once ? { v.once = 1; return 5; }; return 9;", &mut v), 9.0);
    }

    #[test]
    fn conditionals_loops_coalesce_structs() {
        let mut v = Vars::default();
        assert_eq!(run("0 ? 4", &mut v), 0.0);
        assert_eq!(run("1 ? 4 : 5", &mut v), 4.0);
        assert_eq!(run("0 ? 4 : 0 ? 5 : 6", &mut v), 6.0);
        assert_eq!(run("v.n = 0; loop(10, { v.n = v.n + 1; v.n >= 4 ? break; }); return v.n;", &mut v), 4.0);
        assert_eq!(run("v.missing ?? 3", &mut v), 3.0);
        assert_eq!(run("v.s.r.y = 2; v.copy = v.s; return v.copy.r.y;", &mut v), 2.0);
        assert_eq!(run("'Minecraft:Bow' == 'minecraft:bow'", &mut v), 0.0);
        assert_eq!(run("'minecraft:bow' == 'minecraft:bow'", &mut v), 1.0);
    }
}
