//! Variable names as numbers. A name is given its number once, when a script that uses it is
//! parsed, so that reading a variable compares no text: A&S's player keeps 900 of them and its
//! scripts read or write one about 1000 times a frame.

use super::eval::{FxMap, Value};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{OnceLock, RwLock};

/// A variable's name (`a.b` for `v.a.b`), one of each in the whole program.
pub struct Name {
    pub id: u32,
    pub text: &'static str,
    /// How many names go on from this one (`a.b` from `a`): copying it copies those too.
    members: AtomicU32,
    /// `.x .y .z` and `.r .g .b .a .u .v`, looked up once.
    xyz: OnceLock<[Sym; 3]>,
    rgba: OnceLock<[Sym; 6]>,
    trs: OnceLock<[Sym; 3]>,
}

pub type Sym = &'static Name;

impl std::fmt::Debug for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text)
    }
}

impl Name {
    fn member(&self, m: &str) -> Sym {
        sym(&format!("{}.{m}", self.text))
    }
    pub(super) fn xyz(&self) -> &[Sym; 3] {
        self.xyz.get_or_init(|| ["x", "y", "z"].map(|m| self.member(m)))
    }
    pub(super) fn rgba(&self) -> &[Sym; 6] {
        self.rgba.get_or_init(|| ["r", "g", "b", "a", "u", "v"].map(|m| self.member(m)))
    }
    pub(super) fn trs(&self) -> &[Sym; 3] {
        self.trs.get_or_init(|| ["t", "r", "s"].map(|m| self.member(m)))
    }
    /// Every known name below this one, for a copy to `to` (`Copied::to`). None: there are none.
    /// Kept per pair of names: A&S's scripts copy whole structs, by the dozen, every frame.
    pub(super) fn members(&self, to: Sym) -> Option<Rc<[Copied]>> {
        thread_local! {
            static KEPT: RefCell<FxMap<(u32, u32), Rc<[Copied]>>> = RefCell::default();
        }
        let n = self.members.load(Ordering::Relaxed) as usize;
        if n == 0 {
            return None;
        }
        KEPT.with_borrow_mut(|kept| {
            if let Some(c) = kept.get(&(self.id, to.id)).filter(|c| c.len() >= n) {
                return Some(c.clone());
            }
            let names = NAMES.read().unwrap_or_else(|p| p.into_inner());
            let c: Rc<[Copied]> = names.as_ref()?.members.get(&self.id)?.iter().map(|&(rest, from)| Copied { rest, from, to: OnceCell::new() }).collect();
            kept.insert((self.id, to.id), c.clone());
            Some(c)
        })
    }
}

/// A member of a struct that is copied: `v.b.rest`.
pub(super) struct Copied {
    rest: &'static str,
    pub from: Sym,
    to: OnceCell<Sym>,
}

impl Copied {
    /// Its name in the copy `path`, made only once something is there to copy.
    pub fn to(&self, path: Sym) -> Sym {
        self.to.get_or_init(|| path.member(self.rest))
    }
}

#[derive(Default)]
struct Names {
    all: FxMap<&'static str, Sym>,
    members: FxMap<u32, Vec<(&'static str, Sym)>>,
}

impl Names {
    fn add(&mut self, text: &str) -> Sym {
        if let Some(n) = self.all.get(text) {
            return n;
        }
        // Kept for good: there are only as many as the pack and the mod name.
        let text: &'static str = Box::leak(text.to_string().into_boxed_str());
        let name: Sym = Box::leak(Box::new(Name {
            id: self.all.len() as u32,
            text,
            members: AtomicU32::new(0),
            xyz: OnceLock::new(),
            rgba: OnceLock::new(),
            trs: OnceLock::new(),
        }));
        self.all.insert(text, name);
        for (i, _) in text.match_indices('.') {
            let root = self.add(&text[..i]);
            self.members.entry(root.id).or_default().push((&text[i + 1..], name));
            root.members.fetch_add(1, Ordering::Relaxed);
        }
        name
    }
}

static NAMES: RwLock<Option<Names>> = RwLock::new(None);

/// `text`'s name, if any script or the mod has used it.
fn known(text: &str) -> Option<Sym> {
    NAMES.read().unwrap_or_else(|p| p.into_inner()).as_ref()?.all.get(text).copied()
}

/// `text` as a name.
pub fn sym(text: &str) -> Sym {
    known(text).unwrap_or_else(|| NAMES.write().unwrap_or_else(|p| p.into_inner()).get_or_insert_default().add(text))
}

/// A number for a query with fixed arguments (`q.is_item_name_any('slot.weapon.mainhand', ..)`):
/// the same for every script that asks the same. From 1; 0 stands for none.
pub(super) fn ask_id(key: &str) -> u32 {
    static IDS: RwLock<Option<FxMap<String, u32>>> = RwLock::new(None);
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let mut ids = IDS.write().unwrap_or_else(|p| p.into_inner());
    *ids.get_or_insert_default().entry(key.to_string()).or_insert_with(|| NEXT.fetch_add(1, Ordering::Relaxed))
}

/// A flat variable store: `v.a.b` is the name `a.b`. The values lie in the order they were first
/// set; `index` finds one by its name's number (open addressing, never more than half full).
#[derive(Clone, Default, Debug)]
pub struct Vars {
    /// (name's number + 1, place in `vals`); 0 is free.
    index: Vec<(u32, u32)>,
    vals: Vec<(Sym, Value)>,
}

impl Vars {
    /// The place in `index` of `id`, or the free one where it would go.
    #[inline]
    fn slot(&self, id: u32) -> usize {
        let mask = self.index.len() - 1;
        let mut i = (id.wrapping_mul(0x9E37_79B9) >> 7) as usize & mask;
        loop {
            let k = self.index[i].0;
            if k == id + 1 || k == 0 {
                return i;
            }
            i = (i + 1) & mask;
        }
    }
    #[inline]
    fn find(&self, id: u32) -> Option<usize> {
        if self.index.is_empty() {
            return None;
        }
        let (k, at) = self.index[self.slot(id)];
        (k != 0).then_some(at as usize)
    }
    #[inline]
    pub fn at(&self, n: Sym) -> Option<&Value> {
        self.find(n.id).map(|i| &self.vals[i].1)
    }
    #[inline]
    pub fn put(&mut self, n: Sym, v: Value) {
        if let Some(i) = self.find(n.id) {
            self.vals[i].1 = v;
            return;
        }
        if (self.vals.len() + 1) * 2 > self.index.len() {
            let size = (self.index.len() * 2).max(8);
            self.index = vec![(0, 0); size];
            for (at, (n, _)) in self.vals.iter().enumerate() {
                let i = self.slot(n.id);
                self.index[i] = (n.id + 1, at as u32);
            }
        }
        let i = self.slot(n.id);
        self.index[i] = (n.id + 1, self.vals.len() as u32);
        self.vals.push((n, v));
    }
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.at(known(name)?)
    }
    pub fn get_mut(&mut self, name: &str) -> Option<&mut Value> {
        let i = self.find(known(name)?.id)?;
        Some(&mut self.vals[i].1)
    }
    pub fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
    pub fn insert(&mut self, name: String, v: Value) {
        self.put(sym(&name), v);
    }
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &Value)> {
        self.vals.iter().map(|(n, v)| (n.text, v))
    }
    /// Sets everything `other` has.
    pub fn extend(&mut self, other: Vars) {
        for (n, v) in other.vals {
            self.put(n, v);
        }
    }
    pub fn clear(&mut self) {
        if !self.vals.is_empty() {
            self.index.fill((0, 0));
            self.vals.clear();
        }
    }
    pub fn len(&self) -> usize {
        self.vals.len()
    }
    pub fn is_empty(&self) -> bool {
        self.vals.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_keeps_its_values() {
        let mut v = Vars::default();
        for i in 0..500 {
            v.insert(format!("store_{i}"), Value::Num(i as f64));
        }
        v.insert("store_7".into(), Value::Num(-1.0));
        assert_eq!(v.len(), 500);
        assert!((0..500).all(|i| v.get(&format!("store_{i}")).unwrap().num() == if i == 7 { -1.0 } else { i as f64 }));
        assert!(v.get("store_500").is_none());
        v.clear();
        assert!(v.get("store_3").is_none() && v.is_empty());
        v.insert("store_3".into(), Value::Num(3.0));
        assert_eq!(v.iter().map(|(k, v)| (k, v.num())).collect::<Vec<_>>(), [("store_3", 3.0)]);
    }
}
