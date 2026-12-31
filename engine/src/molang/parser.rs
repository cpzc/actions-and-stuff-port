//! Molang lexer and parser. Identifiers are case-insensitive and lowercased here;
//! string literals keep their case.

use super::eval::Value;
use super::vars::{ask_id, sym, Sym};
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    Op(&'static str),
}

#[derive(Debug, Clone)]
pub struct ParseError {
    pub at: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "at {}: {}", self.at, self.message)
    }
}

const OPS: [&str; 26] = [
    "??", "->", "==", "!=", "<=", ">=", "&&", "||", "+", "-", "*", "/", "(", ")", "{", "}", "[",
    "]", ",", ";", "?", ":", "<", ">", "!", "=",
];

pub fn lex(src: &str) -> Result<Vec<(usize, Tok)>, ParseError> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if c.is_ascii_digit() || (c == b'.' && i + 1 < b.len() && b[i + 1].is_ascii_digit()) {
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            // exponent
            if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
                let mut j = i + 1;
                if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
                    j += 1;
                }
                if j < b.len() && b[j].is_ascii_digit() {
                    i = j;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let text = &src[start..i];
            if i < b.len() && (b[i] == b'f' || b[i] == b'F') {
                i += 1;
            }
            let n: f64 = text.parse().map_err(|_| ParseError {
                at: start,
                message: format!("bad number {text:?}"),
            })?;
            out.push((start, Tok::Num(n)));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push((start, Tok::Ident(src[start..i].to_ascii_lowercase())));
            continue;
        }
        if c == b'\'' || c == b'"' {
            i += 1;
            while i < b.len() && b[i] != c {
                i += 1;
            }
            if i >= b.len() {
                return Err(ParseError { at: start, message: "unterminated string".into() });
            }
            out.push((start, Tok::Str(src[start + 1..i].to_string())));
            i += 1;
            continue;
        }
        if c == b'.' {
            out.push((start, Tok::Op(".")));
            i += 1;
            continue;
        }
        let mut matched = false;
        for op in OPS {
            if src[i..].starts_with(op) {
                out.push((start, Tok::Op(op)));
                i += op.len();
                matched = true;
                break;
            }
        }
        if !matched {
            return Err(ParseError { at: start, message: format!("unexpected {:?}", c as char) });
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Variable,
    Temp,
    Context,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Coalesce,
}

/// A query with fixed arguments, made ready once.
#[derive(Clone, Debug)]
pub struct Ask {
    pub name: String,
    pub args: Vec<Value>,
    /// The same number wherever the same is asked (`Host::ask`).
    pub id: u32,
}

/// `q.name(args)`, as an `Ask` when every argument is a plain number or string.
fn query(name: String, args: Vec<Expr>) -> Expr {
    fn fixed(e: &Expr) -> Option<Value> {
        Some(match e {
            Expr::Num(n) => Value::Num(*n),
            Expr::Str(s) | Expr::Resource(s) => Value::Str(s.clone()),
            Expr::Neg(a) => match **a {
                Expr::Num(n) => Value::Num(-n),
                _ => return None,
            },
            _ => return None,
        })
    }
    if name == "__array_pick" {
        return Expr::Query(name, args);
    }
    match args.iter().map(fixed).collect::<Option<Vec<_>>>() {
        Some(fixed) => {
            let id = ask_id(&format!("{name}{fixed:?}"));
            Expr::Ask(Box::new(Ask { name, args: fixed, id }))
        }
        None => Expr::Query(name, args),
    }
}

#[derive(Clone, Debug)]
pub enum Expr {
    Num(f64),
    Str(std::sync::Arc<str>),
    This,
    Var(Scope, Sym),
    Query(String, Vec<Expr>),
    /// A query whose arguments are all fixed (`q.is_item_name_any('slot.weapon.mainhand', 0,
    /// 'minecraft:bow')`).
    Ask(Box<Ask>),
    Math(String, Vec<Expr>),
    /// `geometry.x`, `texture.x`, `material.x`, `array.x`: render-controller names.
    Resource(std::sync::Arc<str>),
    /// `expr.x/.y/.z` — the components of a vector value (`q.bone_origin('a').y`).
    Member(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    /// `a ? b : c`, or `a ? b` (c absent: 0).
    Cond(Box<Expr>, Box<Expr>, Option<Box<Expr>>),
    Assign(Scope, Sym, Box<Expr>),
    Block(Vec<Expr>),
    Return(Option<Box<Expr>>),
    Loop(Box<Expr>, Box<Expr>),
    ForEach(Scope, Sym, Box<Expr>, Box<Expr>),
    Break,
    Continue,
    Arrow(Box<Expr>, Box<Expr>),
}

/// A whole Molang string: statements separated by `;`. A complex program (one
/// with a `;`) only gives a value through `return`.
#[derive(Clone, Debug)]
pub struct Program {
    pub statements: Vec<Expr>,
    pub complex: bool,
}

struct Parser {
    toks: Vec<(usize, Tok)>,
    pos: usize,
    len: usize,
}

pub fn parse(src: &str) -> Result<Program, ParseError> {
    let toks = lex(src)?;
    let len = src.len();
    let mut p = Parser { toks, pos: 0, len };
    let complex = p.toks.iter().any(|(_, t)| *t == Tok::Op(";"));
    let statements = p.statements(None)?;
    if p.pos < p.toks.len() {
        return Err(p.err("unexpected token after expression"));
    }
    Ok(Program { statements, complex })
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|(_, t)| t)
    }
    fn peek_at(&self, n: usize) -> Option<&Tok> {
        self.toks.get(self.pos + n).map(|(_, t)| t)
    }
    fn at(&self) -> usize {
        self.toks.get(self.pos).map(|(a, _)| *a).unwrap_or(self.len)
    }
    fn err(&self, m: &str) -> ParseError {
        let near = self.peek().map(|t| format!(" near {t:?}")).unwrap_or_default();
        ParseError { at: self.at(), message: format!("{m}{near}") }
    }
    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(o)) if *o == op)
    }
    fn eat(&mut self, op: &str) -> bool {
        if self.is_op(op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, op: &str) -> Result<(), ParseError> {
        if self.eat(op) {
            Ok(())
        } else {
            Err(self.err(&format!("expected {op:?}")))
        }
    }

    /// Statements until `end` (or the input's end), separated by `;`.
    fn statements(&mut self, end: Option<&str>) -> Result<Vec<Expr>, ParseError> {
        let mut out = Vec::new();
        loop {
            while self.eat(";") {}
            match (self.peek(), end) {
                (None, _) => break,
                (Some(Tok::Op(o)), Some(e)) if *o == e => break,
                _ => {}
            }
            out.push(self.expr()?);
            if !self.eat(";") {
                match (self.peek(), end) {
                    (None, _) => break,
                    (Some(Tok::Op(o)), Some(e)) if *o == e => break,
                    _ => return Err(self.err("expected ';'")),
                }
            }
        }
        Ok(out)
    }

    fn expr(&mut self) -> Result<Expr, ParseError> {
        let lhs = self.cond()?;
        if self.is_op("=") {
            if let Expr::Var(scope, path) = lhs {
                self.pos += 1;
                let value = self.expr()?;
                return Ok(Expr::Assign(scope, path, Box::new(value)));
            }
            return Err(self.err("can only assign to a variable"));
        }
        Ok(lhs)
    }

    fn cond(&mut self) -> Result<Expr, ParseError> {
        let c = self.coalesce()?;
        if self.eat("?") {
            let then = self.expr()?;
            let other = if self.eat(":") { Some(Box::new(self.expr()?)) } else { None };
            return Ok(Expr::Cond(Box::new(c), Box::new(then), other));
        }
        Ok(c)
    }

    fn coalesce(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.or()?;
        while self.eat("??") {
            let rhs = self.or()?;
            lhs = Expr::Bin(BinOp::Coalesce, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn or(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.and()?;
        while self.eat("||") {
            let rhs = self.and()?;
            lhs = Expr::Bin(BinOp::Or, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn and(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.equality()?;
        while self.eat("&&") {
            let rhs = self.equality()?;
            lhs = Expr::Bin(BinOp::And, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn equality(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.relational()?;
        loop {
            let op = if self.eat("==") {
                BinOp::Eq
            } else if self.eat("!=") {
                BinOp::Ne
            } else {
                break;
            };
            let rhs = self.relational()?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn relational(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.additive()?;
        loop {
            let op = if self.eat("<=") {
                BinOp::Le
            } else if self.eat(">=") {
                BinOp::Ge
            } else if self.eat("<") {
                BinOp::Lt
            } else if self.eat(">") {
                BinOp::Gt
            } else {
                break;
            };
            let rhs = self.additive()?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn additive(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.multiplicative()?;
        loop {
            let op = if self.eat("+") {
                BinOp::Add
            } else if self.eat("-") {
                BinOp::Sub
            } else {
                break;
            };
            let rhs = self.multiplicative()?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn multiplicative(&mut self) -> Result<Expr, ParseError> {
        let mut lhs = self.unary()?;
        loop {
            let op = if self.eat("*") {
                BinOp::Mul
            } else if self.eat("/") {
                BinOp::Div
            } else {
                break;
            };
            let rhs = self.unary()?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Expr, ParseError> {
        if self.eat("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("!") {
            return Ok(Expr::Not(Box::new(self.unary()?)));
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.primary()?;
        loop {
            if self.eat("->") {
                let rhs = self.primary()?;
                e = Expr::Arrow(Box::new(e), Box::new(rhs));
            } else if self.eat("[") {
                let idx = self.expr()?;
                self.expect("]")?;
                e = Expr::Index(Box::new(e), Box::new(idx));
            } else {
                break;
            }
        }
        Ok(e)
    }

    fn args(&mut self) -> Result<Vec<Expr>, ParseError> {
        let mut args = Vec::new();
        if self.eat("(") {
            if !self.eat(")") {
                loop {
                    args.push(self.expr()?);
                    if self.eat(")") {
                        break;
                    }
                    self.expect(",")?;
                }
            }
        }
        Ok(args)
    }

    /// `a.b.c` after the first identifier.
    fn path(&mut self) -> Result<String, ParseError> {
        let mut parts = Vec::new();
        while self.is_op(".") {
            match self.peek_at(1) {
                Some(Tok::Ident(s)) => {
                    parts.push(s.clone());
                    self.pos += 2;
                }
                _ => break,
            }
        }
        if parts.is_empty() {
            return Err(self.err("expected '.name'"));
        }
        Ok(parts.join("."))
    }

    /// `expr.x/.y/.z` after a call that returns a vector, if present.
    fn member_suffix(&mut self, mut e: Expr) -> Expr {
        // `.x/.y/.z` of a vector; `.t/.r/.s` of a bone transform, then its `.x/.y/.z`.
        while self.is_op(".") {
            match self.peek_at(1) {
                Some(Tok::Ident(s)) if matches!(s.as_str(), "x" | "y" | "z" | "t" | "r" | "s") => {
                    let axis = s.clone();
                    self.pos += 2;
                    e = Expr::Member(Box::new(e), axis);
                }
                _ => break,
            }
        }
        e
    }

    fn primary(&mut self) -> Result<Expr, ParseError> {
        let tok = self.peek().cloned().ok_or_else(|| self.err("unexpected end"))?;
        match tok {
            Tok::Num(n) => {
                self.pos += 1;
                Ok(Expr::Num(n))
            }
            Tok::Str(s) => {
                self.pos += 1;
                Ok(Expr::Str(s.into()))
            }
            Tok::Op("(") => {
                self.pos += 1;
                let e = self.expr()?;
                self.expect(")")?;
                Ok(e)
            }
            Tok::Op("{") => {
                self.pos += 1;
                let body = self.statements(Some("}"))?;
                self.expect("}")?;
                Ok(Expr::Block(body))
            }
            Tok::Ident(name) => {
                self.pos += 1;
                let dotted = self.is_op(".");
                if !dotted {
                    return self.keyword(&name);
                }
                match name.as_str() {
                    "v" | "variable" => Ok(Expr::Var(Scope::Variable, sym(&self.path()?))),
                    "t" | "temp" => Ok(Expr::Var(Scope::Temp, sym(&self.path()?))),
                    "c" | "context" => Ok(Expr::Var(Scope::Context, sym(&self.path()?))),
                    "q" | "query" => {
                        let n = self.path()?;
                        let a = self.args()?;
                        let q = query(n, a);
                        // `q.bone_origin('arm').z`: vector components come after the call.
                        Ok(self.member_suffix(q))
                    }
                    "math" => {
                        let n = self.path()?;
                        let a = self.args()?;
                        Ok(Expr::Math(n, a))
                    }
                    other => {
                        let rest = self.path()?;
                        Ok(Expr::Resource(format!("{other}.{rest}").into()))
                    }
                }
            }
            _ => Err(self.err("unexpected token")),
        }
    }

    fn keyword(&mut self, name: &str) -> Result<Expr, ParseError> {
        match name {
            "this" => Ok(Expr::This),
            "true" => Ok(Expr::Num(1.0)),
            "false" => Ok(Expr::Num(0.0)),
            "break" => Ok(Expr::Break),
            "continue" => Ok(Expr::Continue),
            "return" => {
                if self.is_op(";") || self.is_op("}") || self.peek().is_none() {
                    Ok(Expr::Return(None))
                } else {
                    Ok(Expr::Return(Some(Box::new(self.expr()?))))
                }
            }
            "loop" => {
                self.expect("(")?;
                let count = self.expr()?;
                self.expect(",")?;
                let body = self.expr()?;
                self.expect(")")?;
                Ok(Expr::Loop(Box::new(count), Box::new(body)))
            }
            "for_each" => {
                self.expect("(")?;
                let var = self.expr()?;
                self.expect(",")?;
                let arr = self.expr()?;
                self.expect(",")?;
                let body = self.expr()?;
                self.expect(")")?;
                match var {
                    Expr::Var(s, p) => Ok(Expr::ForEach(s, p, Box::new(arr), Box::new(body))),
                    _ => Err(self.err("for_each needs a variable")),
                }
            }
            _ => Err(self.err(&format!("unknown name {name:?}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pack_style_expressions() {
        for src in [
            "math.sin(q.anim_time * 360 - 90) * 10",
            "!v.evaecwn ? { v.evaecwn = 1; return 0; };",
            "v.a > 1 ? {v.b = 1;} : v.a < 0 ? {v.b = 2;};return 0;",
            "t.p = c.owning_entity -> v.player_x_rotation;",
            "loop(v.n / 2, {v.n = v.n - 1; v.n < 3 ? break;});",
            "Array.materials[q.is_invisible]",
            "q.is_item_name_any('slot.weapon.mainhand', 0, 'minecraft:bow')",
            "v.fwpdtfj.r.y + (!v.nhqlvxn ? q.body_y_rotation)",
            "(v.is_paperdoll ?? 0)",
            "1.5e-3 + .5 + 2.0f",
        ] {
            parse(src).unwrap_or_else(|e| panic!("{src}: {e}"));
        }
    }

    #[test]
    fn complex_flag() {
        assert!(!parse("1 + 2").unwrap().complex);
        assert!(parse("v.x = 1;").unwrap().complex);
    }
}
