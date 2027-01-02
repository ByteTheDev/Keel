//! Type checking: local inference by unification, method and variant resolution, coercions
//! (T -> ?T, T -> T !E, Vec<T> -> []T), operator rules, `?` lifting, exhaustiveness and bounds.
//!
//! The result is a set of side tables keyed by node id ([`TypeInfo`]); generic bodies are
//! checked once against their bounds and keep `Ty::Param` in the tables (monomorphization
//! substitutes them later).
use crate::ast::*;
use crate::diag::{closest, Diag, Diags};
use crate::resolve::*;
use crate::span::Span;
use crate::types::*;
use crate::map::{HashMap, HashSet, NodeMap};

// ============================================================================ results

#[derive(Clone, Debug, PartialEq)]
pub enum Callee {
    /// Direct call of a function or method; `targs` instantiates `FnDef::tparams`.
    /// `slice_recv`: a `[]T` method called on a `Vec<T>` receiver.
    Fn { fid: FnId, targs: Vec<Ty>, slice_recv: bool },
    /// Method of a type parameter (through a trait bound), resolved at monomorphization.
    Trait { name: String },
    /// Enum constructor: `ty` is the enum (Adt, Opt or Res); Opt: None=0 Some=1; Res: Ok=0 Err=1.
    Variant { ty: Ty, idx: usize },
    /// Numeric conversion `i64(x)`.
    Conv(Ty),
    /// Call through a function value.
    Indirect,
    /// `x.copy()`.
    Copy,
    /// `x.to_state()`.
    ToState,
    /// `x.restored(text)`.
    Restored,
    /// Numeric intrinsic method: abs, min, max, pow.
    Num(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ValRef {
    Local(NodeId),
    Fn { fid: FnId, targs: Vec<Ty> },
    Const(ConstId),
    Variant { ty: Ty, idx: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub enum TryKind {
    Opt,
    /// `lift`: wrap the error in this enum variant (E2 has one variant wrapping E1).
    Res { lift: Option<(AdtId, usize)> },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ForKind {
    Range,
    Vec,
    Slice,
    Map,
    Set,
    Chan,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ViewKind {
    /// `view x in v[a..b]` / `view x in v` (Vec or slice) -> `[]T`.
    Slice { range: bool },
    /// `view x in place`.
    Place,
    /// `view x in lock`.
    Lock,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum IndexKind {
    Vec,
    Slice,
    Str,
    Map,
    VecRange,
    SliceRange,
    StrRange,
}

#[derive(Default, Debug)]
pub struct TypeInfo {
    /// Type of every expression (before coercion into its context).
    pub ty: NodeMap<Ty>,
    /// Type of every local: parameters, `:=`/for/view binders, pattern bindings, `result`.
    pub locals: HashMap<NodeId, Ty>,
    pub calls: HashMap<NodeId, Callee>,
    pub values: NodeMap<ValRef>,
    pub fields: HashMap<NodeId, usize>,
    pub tries: HashMap<NodeId, TryKind>,
    /// Pattern id -> scrutinee type at that pattern.
    pub pat_ty: HashMap<NodeId, Ty>,
    /// Variant pattern id -> variant index (Opt: None 0 / Some 1; Res: Ok 0 / Err 1).
    pub pat_variant: HashMap<NodeId, usize>,
    /// Keyed by the first binder of the loop.
    pub fors: HashMap<NodeId, ForKind>,
    /// Keyed by the view binder.
    pub views: HashMap<NodeId, ViewKind>,
    pub index: HashMap<NodeId, IndexKind>,
    pub const_ty: HashMap<ConstId, Ty>,
    /// For each ADT, for each variant (structs have one), which slots are stored in a
    /// copy-on-write heap cell because they recurse back to the type.
    pub boxed: Vec<Vec<Vec<bool>>>,
    /// Expressions that are calls written without `()`; `desugar::finish` adds them.
    pub autocalls: HashSet<NodeId>,
    /// Integer `for` iterables: `for i in n` is `for i in 0..n`.
    pub counts: HashSet<NodeId>,
    /// Places whose value is copied where it would otherwise be moved (set by `ownck`).
    pub autocopies: HashSet<NodeId>,
}

// ============================================================================ trait predicates

#[derive(Clone, Copy, PartialEq)]
enum Pred {
    Copy,
    Eq,
    Hash,
    Show,
}

fn param_has(p: &Program, id: ParamId, b: Builtin) -> bool {
    p.params[id as usize].bounds.iter().any(|x| match x {
        Bound::Builtin(y) => *y == b || (b == Builtin::Eq && matches!(y, Builtin::Ord | Builtin::Hash)),
        _ => false,
    })
}

fn pred(p: &Program, boxed: &[Vec<Vec<bool>>], t: &Ty, pr: Pred, seen: &mut Vec<Ty>) -> bool {
    match t {
        Ty::Err | Ty::Never => true,
        Ty::Int(_) | Ty::Bool => true,
        Ty::Float(_) => pr != Pred::Hash,
        Ty::Unit => true,
        Ty::Ptr => pr == Pred::Copy,
        Ty::Fn(_) => pr == Pred::Copy,
        Ty::Str => pr != Pred::Copy,
        Ty::Vec(a) | Ty::Set(a) | Ty::Slice(a) => pr != Pred::Copy && pred(p, boxed, a, pr, seen),
        Ty::Map(a, b) => pr != Pred::Copy && pred(p, boxed, a, pr, seen) && pred(p, boxed, b, pr, seen),
        Ty::Opt(a) => pred(p, boxed, a, pr, seen),
        Ty::Res(a, b) => pred(p, boxed, a, pr, seen) && pred(p, boxed, b, pr, seen),
        Ty::Lock(_) | Ty::Chan(_) | Ty::Tx(_) | Ty::Task(_) | Ty::Opaque(_) => false,
        Ty::Param(id) => param_has(
            p,
            *id,
            match pr {
                Pred::Copy => Builtin::Copy,
                Pred::Eq => Builtin::Eq,
                Pred::Hash => Builtin::Hash,
                Pred::Show => Builtin::Show,
            },
        ),
        Ty::Var(_) => false,
        Ty::Adt(id, args) => {
            if seen.contains(t) {
                return true;
            }
            let a = p.adt(*id);
            if pr == Pred::Copy && boxed.get(*id as usize).is_some_and(|v| v.iter().any(|s| s.iter().any(|b| *b))) {
                return false;
            }
            seen.push(t.clone());
            let ok = match &a.kind {
                AdtKind::Struct(fs) => fs.iter().all(|(_, ft)| pred(p, boxed, &subst_list(ft, &a.params, args), pr, seen)),
                AdtKind::Enum(vs) => vs.iter().all(|(_, ps)| ps.iter().all(|ft| pred(p, boxed, &subst_list(ft, &a.params, args), pr, seen))),
            };
            seen.pop();
            ok
        }
    }
}

pub fn is_copy(p: &Program, info: &TypeInfo, t: &Ty) -> bool {
    pred(p, &info.boxed, t, Pred::Copy, &mut vec![])
}
pub fn is_eq(p: &Program, info: &TypeInfo, t: &Ty) -> bool {
    pred(p, &info.boxed, t, Pred::Eq, &mut vec![])
}
pub fn is_hash(p: &Program, info: &TypeInfo, t: &Ty) -> bool {
    pred(p, &info.boxed, t, Pred::Hash, &mut vec![])
}
pub fn is_show(p: &Program, info: &TypeInfo, t: &Ty) -> bool {
    pred(p, &info.boxed, t, Pred::Show, &mut vec![])
}
/// Plain data, which `to_state` can write and `restored` can read back.
pub fn is_state(p: &Program, t: &Ty) -> bool {
    fn walk(p: &Program, t: &Ty, seen: &mut Vec<Ty>) -> bool {
        match t {
            Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Str | Ty::Unit | Ty::Never => true,
            Ty::Vec(a) | Ty::Set(a) | Ty::Opt(a) => walk(p, a, seen),
            Ty::Map(a, b) | Ty::Res(a, b) => walk(p, a, seen) && walk(p, b, seen),
            Ty::Adt(id, args) => {
                if seen.contains(t) {
                    return true;
                }
                // a generic type that grows with each level would never repeat
                if seen.len() > 32 {
                    return false;
                }
                let a = p.adt(*id);
                seen.push(t.clone());
                let ok = match &a.kind {
                    AdtKind::Struct(fs) => fs.iter().all(|(_, ft)| walk(p, &subst_list(ft, &a.params, args), seen)),
                    AdtKind::Enum(vs) => vs.iter().all(|(_, ps)| ps.iter().all(|ft| walk(p, &subst_list(ft, &a.params, args), seen))),
                };
                seen.pop();
                ok
            }
            _ => false,
        }
    }
    walk(p, t, &mut vec![])
}
pub fn is_ord(p: &Program, t: &Ty) -> bool {
    is_ord_d(p, t, 0)
}
fn is_ord_d(p: &Program, t: &Ty, depth: u32) -> bool {
    match t {
        Ty::Int(_) | Ty::Float(_) | Ty::Str | Ty::Err | Ty::Never => true,
        Ty::Param(id) => param_has(p, *id, Builtin::Ord),
        // structs compare field by field, in declaration order
        Ty::Adt(id, args) => {
            let a = p.adt(*id);
            match &a.kind {
                AdtKind::Struct(fs) => {
                    depth < 8 && !fs.is_empty() && fs.iter().all(|(_, ft)| is_ord_d(p, &subst_list(ft, &a.params, args), depth + 1))
                }
                AdtKind::Enum(_) => false,
            }
        }
        _ => false,
    }
}
/// Resources cannot be copied.
pub fn is_resource(t: &Ty) -> bool {
    matches!(t, Ty::Task(_) | Ty::Opaque(_))
}

/// Which slots of each ADT are boxed (recursive).
pub fn compute_boxed(p: &Program) -> Vec<Vec<Vec<bool>>> {
    fn reaches(p: &Program, t: &Ty, target: AdtId, depth: u32, seen: &mut Vec<Ty>) -> bool {
        if depth > 32 {
            return false;
        }
        match t {
            Ty::Adt(id, args) => {
                if *id == target {
                    return true;
                }
                if seen.contains(t) {
                    return false;
                }
                seen.push(t.clone());
                let a = p.adt(*id);
                let r = match &a.kind {
                    AdtKind::Struct(fs) => fs.iter().any(|(_, ft)| reaches(p, &subst_list(ft, &a.params, args), target, depth + 1, seen)),
                    AdtKind::Enum(vs) => vs.iter().any(|(_, ps)| ps.iter().any(|ft| reaches(p, &subst_list(ft, &a.params, args), target, depth + 1, seen))),
                };
                seen.pop();
                r
            }
            Ty::Opt(a) => reaches(p, a, target, depth + 1, seen),
            Ty::Res(a, b) => reaches(p, a, target, depth + 1, seen) || reaches(p, b, target, depth + 1, seen),
            _ => false,
        }
    }
    p.adts
        .iter()
        .enumerate()
        .map(|(i, a)| match &a.kind {
            AdtKind::Struct(fs) => vec![fs.iter().map(|(_, t)| reaches(p, t, i as AdtId, 0, &mut vec![])).collect()],
            AdtKind::Enum(vs) => vs.iter().map(|(_, ps)| ps.iter().map(|t| reaches(p, t, i as AdtId, 0, &mut vec![])).collect()).collect(),
        })
        .collect()
}

// ============================================================================ inference

#[derive(Clone, Copy, PartialEq, Debug)]
enum VK {
    Any,
    Int,
    Float,
}

#[derive(Clone, Default)]
struct Infer {
    vals: Vec<Option<Ty>>,
    kinds: Vec<VK>,
}

impl Infer {
    fn fresh(&mut self, k: VK) -> Ty {
        self.vals.push(None);
        self.kinds.push(k);
        Ty::Var((self.vals.len() - 1) as u32)
    }
    fn shallow(&self, t: &Ty) -> Ty {
        let mut t = t.clone();
        while let Ty::Var(v) = t {
            match &self.vals[v as usize] {
                Some(x) => t = x.clone(),
                None => break,
            }
        }
        t
    }
    fn zonk(&self, t: &Ty) -> Ty {
        let t = self.shallow(t);
        t.map(&mut |c| self.zonk(c))
    }
    fn kind(&self, t: &Ty) -> Option<VK> {
        match self.shallow(t) {
            Ty::Var(v) => Some(self.kinds[v as usize]),
            _ => None,
        }
    }
    fn occurs(&self, v: u32, t: &Ty) -> bool {
        let t = self.shallow(t);
        match t {
            Ty::Var(w) => w == v,
            _ => t.children().into_iter().any(|c| self.occurs(v, c)),
        }
    }
    fn unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let a = self.shallow(a);
        let b = self.shallow(b);
        match (&a, &b) {
            (Ty::Err, _) | (_, Ty::Err) | (Ty::Never, _) | (_, Ty::Never) => true,
            (Ty::Var(x), Ty::Var(y)) => {
                if x == y {
                    return true;
                }
                let (kx, ky) = (self.kinds[*x as usize], self.kinds[*y as usize]);
                match (kx, ky) {
                    (VK::Any, _) => self.vals[*x as usize] = Some(b.clone()),
                    (_, VK::Any) => self.vals[*y as usize] = Some(a.clone()),
                    (VK::Int, VK::Int) | (VK::Float, VK::Float) => self.vals[*x as usize] = Some(b.clone()),
                    _ => return false,
                }
                true
            }
            (Ty::Var(x), t) | (t, Ty::Var(x)) => {
                let ok = match self.kinds[*x as usize] {
                    VK::Any => !self.occurs(*x, t),
                    VK::Int => matches!(t, Ty::Int(_)),
                    VK::Float => matches!(t, Ty::Float(_)),
                };
                if ok {
                    self.vals[*x as usize] = Some(t.clone());
                }
                ok
            }
            (Ty::Int(x), Ty::Int(y)) => x == y,
            (Ty::Float(x), Ty::Float(y)) => x == y,
            (Ty::Bool, Ty::Bool) | (Ty::Str, Ty::Str) | (Ty::Unit, Ty::Unit) | (Ty::Ptr, Ty::Ptr) => true,
            (Ty::Opaque(x), Ty::Opaque(y)) => x == y,
            (Ty::Param(x), Ty::Param(y)) => x == y,
            (Ty::Vec(x), Ty::Vec(y))
            | (Ty::Set(x), Ty::Set(y))
            | (Ty::Opt(x), Ty::Opt(y))
            | (Ty::Slice(x), Ty::Slice(y))
            | (Ty::Lock(x), Ty::Lock(y))
            | (Ty::Chan(x), Ty::Chan(y))
            | (Ty::Tx(x), Ty::Tx(y))
            | (Ty::Task(x), Ty::Task(y)) => self.unify(x, y),
            (Ty::Map(a1, b1), Ty::Map(a2, b2)) | (Ty::Res(a1, b1), Ty::Res(a2, b2)) => self.unify(a1, a2) && self.unify(b1, b2),
            (Ty::Adt(x, xs), Ty::Adt(y, ys)) => x == y && xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(p, q)| self.unify(p, q)),
            (Ty::Fn(f), Ty::Fn(g)) => {
                f.params.len() == g.params.len()
                    && f.params.iter().zip(g.params.iter()).all(|((m1, t1), (m2, t2))| m1 == m2 && self.unify(t1, t2))
                    && self.unify(&f.ret, &g.ret)
            }
            _ => false,
        }
    }
    /// Unifies or leaves the state unchanged.
    fn try_unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let snap = self.clone();
        if self.unify(a, b) {
            true
        } else {
            *self = snap;
            false
        }
    }
}

// ============================================================================ checker

#[derive(Clone, Debug)]
enum Exp {
    /// No expectation; infer.
    Infer,
    /// The value flows into a slot of this type (coercions allowed).
    Want(Ty),
    /// Must be exactly this type (operands); no coercions.
    Exact(Ty),
    /// The value is discarded (statement position).
    Discard,
}

impl Exp {
    fn hint(&self) -> Option<&Ty> {
        match self {
            Exp::Want(t) | Exp::Exact(t) => Some(t),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum OpClass {
    /// + - * / % on numbers (and + on Str when `str_ok`)
    Arith { str_ok: bool },
    Bits,
    Neg,
    Eq,
    Ord,
}

#[derive(Default)]
struct FnCx {
    module: String,
    is_std: bool,
    ret: Ty,
    fn_name: String,
    fn_id: Option<FnId>,
    inf: Infer,
    ty: HashMap<NodeId, Ty>,
    locals: HashMap<NodeId, Ty>,
    calls: HashMap<NodeId, Callee>,
    values: HashMap<NodeId, ValRef>,
    pat_ty: HashMap<NodeId, Ty>,
    obligations: Vec<(Ty, Bound, Span)>,
    ops: Vec<(Ty, OpClass, Span, &'static str)>,
    lits: Vec<(Ty, i128, Span)>,
    copies: Vec<(Ty, Span)>,
    /// Receivers of `to_state` and `restored`, checked once their types are known.
    states: Vec<(Ty, Span)>,
    /// break flags of the enclosing loops
    loops: Vec<bool>,
    /// interpolations inside a panic(...) argument do not need +alloc
    reported_infer: bool,
}

pub struct Checker<'a> {
    p: &'a Program,
    diags: &'a mut Diags,
    info: TypeInfo,
    cx: FnCx,
    const_state: HashMap<ConstId, u8>,
}

pub fn check(p: &Program, diags: &mut Diags) -> TypeInfo {
    let ids = p.ids.0.get();
    let info = TypeInfo { boxed: compute_boxed(p), ty: NodeMap::with_capacity(ids, ids as usize), ..Default::default() };
    let mut c = Checker { p, diags, info, cx: FnCx::default(), const_state: HashMap::default() };
    c.run();
    c.info
}

fn is_unitish(t: &Ty) -> bool {
    matches!(t, Ty::Unit) || matches!(t, Ty::Res(a, _) if **a == Ty::Unit)
}

impl<'a> Checker<'a> {
    fn err(&mut self, d: Diag) {
        self.diags.push(d);
    }
    fn tstr(&self, t: &Ty) -> String {
        let t = self.display_ty(t);
        self.p.ty_str(&t)
    }
    fn res(&self, t: &Ty) -> Ty {
        self.cx.inf.shallow(t)
    }
    /// A numeric literal variable whose type is needed now (to find fields, methods or
    /// indexing) takes its default type: i64 or f64.
    fn settle(&mut self, t: Ty) -> Ty {
        let d = match self.cx.inf.kind(&t) {
            Some(VK::Int) => I64,
            Some(VK::Float) => F64,
            _ => return t,
        };
        if self.cx.inf.unify(&t, &d) {
            d
        } else {
            t
        }
    }
    fn src(&self, sp: Span) -> String {
        self.p.sm.text(sp).to_string()
    }

    /// Only C-compatible types cross the C boundary (E506): numbers, bool, ptr, Str (a
    /// NUL-terminated copy), `[]T`/`mut []T` of numbers (a pointer to the elements), and as a
    /// result also `?Str` (NULL is None).
    fn check_extern(&mut self, fid: FnId) {
        let fd = self.p.func(fid).clone();
        let scalar = |t: &Ty| matches!(t, Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Ptr);
        for pd in &fd.params {
            let ok = match (&pd.ty, pd.mode) {
                (t, Mode::Read) if scalar(t) || *t == Ty::Str => true,
                (Ty::Slice(e), Mode::Read | Mode::Mut) => matches!(**e, Ty::Int(_) | Ty::Float(_)),
                _ => false,
            };
            if !ok {
                let what = format!("{}{}", pd.mode.marker(), self.p.ty_str(&pd.ty));
                self.err(
                    Diag::new("E506", pd.span, format!("{} cannot be passed to C", what))
                        .why("C sees numbers, bool, ptr, Str (as a NUL-terminated copy) and []T or mut []T of numbers (as a pointer to the elements). Pass other values through those, or write a C shim."),
                );
            }
        }
        let ok = match &fd.ret {
            Ty::Unit => true,
            t if scalar(t) || *t == Ty::Str => true,
            Ty::Opt(a) => **a == Ty::Str,
            _ => false,
        };
        if fd.err.is_some() || !ok {
            let what = self.p.ty_str(&fd.full_ret());
            self.err(Diag::new("E506", fd.span, format!("C cannot return {}", what)).why("A C function returns a number, bool, ptr, Str (copied) or ?Str (NULL is None)."));
        }
    }

    fn run(&mut self) {
        // constants first (their types are needed by bodies)
        for i in 0..self.p.consts.len() {
            self.const_ty(i as ConstId);
        }
        for fi in 0..self.p.files.len() {
            let module = self.p.files[fi].module.clone();
            let is_std = self.p.sm.file(self.p.files[fi].file).is_std;
            for ii in 0..self.p.files[fi].items.len() {
                let item = &self.p.files[fi].items[ii];
                match &item.kind {
                    ItemKind::Fn(f) => {
                        let fid = self.p.fn_locs.get(&(fi, ii)).copied();
                        if let Some(fid) = fid {
                            self.check_fn(fid as FnId, f);
                        }
                    }
                    ItemKind::Test(t) => {
                        self.begin(&module, is_std, Ty::Unit, "test");
                        self.block(&t.body, &Exp::Want(Ty::Unit), false);
                        self.finish();
                    }
                    ItemKind::Contract(c) => {
                        let cr = self.p.contracts.iter().find(|x| x.loc == (fi, ii)).cloned();
                        if let Some(cr) = cr {
                            if let Some(fid) = cr.func {
                                let fd = self.p.func(fid).clone();
                                self.begin(&module, is_std, Ty::Unit, &fd.name);
                                if let (Some(sid), Some((_, oty))) = (fd.self_id, &fd.owner) {
                                    self.cx.locals.insert(sid, oty.clone());
                                }
                                for pd in &fd.params {
                                    self.cx.locals.insert(pd.id, pd.ty.clone());
                                }
                                if c.ensures {
                                    self.cx.locals.insert(cr.result_id, fd.ret.clone());
                                }
                                self.cond(&c.cond);
                                self.finish();
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        for fid in 0..self.p.fns.len() {
            let d = self.p.func(fid as FnId);
            if !d.is_std && d.abi.as_deref().is_some_and(|a| a == "c" || a.starts_with("c:")) {
                self.check_extern(fid as FnId);
            }
        }
        // main
        let has_user = self.p.files.iter().any(|f| !self.p.sm.file(f.file).is_std && !self.p.sm.file(f.file).is_test);
        if has_user {
            if let Some(ValDef::Fn(fid)) = self.p.modules.get("main").and_then(|s| s.values.get("main")).copied() {
                let fd = self.p.func(fid);
                if !fd.params.is_empty() || !(fd.ret == Ty::Unit) {
                    self.err(Diag::new("E401", fd.span, "main takes no parameters and returns nothing or !E"));
                }
            }
        }
    }

    fn const_ty(&mut self, c: ConstId) -> Ty {
        if let Some(t) = self.info.const_ty.get(&c) {
            return t.clone();
        }
        if self.const_state.get(&c) == Some(&1) {
            let d = &self.p.consts[c as usize];
            self.err(Diag::new("E405", d.span, format!("constant '{}' depends on itself", d.name)));
            return Ty::Err;
        }
        self.const_state.insert(c, 1);
        let d = self.p.consts[c as usize].clone();
        let ItemKind::Const(cd) = &self.p.item(d.loc).kind else { return Ty::Err };
        let saved = std::mem::take(&mut self.cx);
        let is_std = self.p.modules.get(&d.module).is_some_and(|s| s.is_std);
        self.begin(&d.module, is_std, Ty::Unit, &d.name);
        let t = self.expr(&cd.value, &Exp::Infer);
        if !is_const_expr(&cd.value) {
            self.err(Diag::new("E401", cd.value.span, "a constant must be a literal or arithmetic on literals and constants"));
        }
        let t = self.finish_ty(&t);
        self.cx = saved;
        self.info.const_ty.insert(c, t.clone());
        t
    }

    fn begin(&mut self, module: &str, is_std: bool, ret: Ty, name: &str) {
        self.cx = FnCx { module: module.to_string(), is_std, ret, fn_name: name.to_string(), ..FnCx::default() };
    }

    fn check_fn(&mut self, fid: FnId, f: &FnDecl) {
        let fd = self.p.func(fid).clone();
        let ret = fd.full_ret();
        self.begin(&fd.module, fd.is_std, ret.clone(), &fd.qual_name());
        self.cx.fn_id = Some(fid);
        if let (Some(sid), Some((_, oty))) = (fd.self_id, &fd.owner) {
            self.cx.locals.insert(sid, oty.clone());
        }
        for pd in &fd.params {
            self.cx.locals.insert(pd.id, pd.ty.clone());
        }
        self.block(&f.body, &Exp::Want(ret), true);
        self.finish();
    }

    /// Resolves inference variables, checks deferred obligations and stores the tables.
    fn finish(&mut self) {
        // default literal variables
        for i in 0..self.cx.inf.vals.len() {
            if self.cx.inf.vals[i].is_none() {
                match self.cx.inf.kinds[i] {
                    VK::Int => self.cx.inf.vals[i] = Some(I64),
                    VK::Float => self.cx.inf.vals[i] = Some(F64),
                    VK::Any => {}
                }
            }
        }
        let cx = std::mem::take(&mut self.cx);
        let z = |t: &Ty| -> Ty { cx.inf.zonk(t) };
        let mut unresolved: Option<Span> = None;
        // locals first so E405 points at a declaration when possible
        let mut locals: Vec<(NodeId, Ty)> = cx.locals.iter().map(|(k, v)| (*k, z(v))).collect();
        locals.sort_by_key(|(k, _)| *k);
        for (id, t) in locals {
            let t = if t.has_vars() {
                if unresolved.is_none() {
                    unresolved = Some(Span::default());
                    let _ = id;
                }
                erase_vars(&t)
            } else {
                t
            };
            self.info.locals.insert(id, t);
        }
        let mut first_bad: Option<(NodeId, Span)> = None;
        for (id, t) in &cx.ty {
            let t2 = z(t);
            if t2.has_vars() && first_bad.is_none_or(|(i, _)| *id < i) {
                first_bad = Some((*id, Span::default()));
            }
            self.info.ty.insert(*id, erase_vars(&t2));
        }
        for (id, c) in &cx.calls {
            let c2 = match c {
                Callee::Fn { fid, targs, slice_recv } => Callee::Fn { fid: *fid, targs: targs.iter().map(|t| erase_vars(&z(t))).collect(), slice_recv: *slice_recv },
                Callee::Variant { ty, idx } => Callee::Variant { ty: erase_vars(&z(ty)), idx: *idx },
                Callee::Conv(t) => Callee::Conv(erase_vars(&z(t))),
                o => o.clone(),
            };
            self.info.calls.insert(*id, c2);
        }
        for (id, v) in &cx.values {
            let v2 = match v {
                ValRef::Fn { fid, targs } => {
                    let ts: Vec<Ty> = targs.iter().map(&z).collect();
                    if ts.iter().any(|t| t.has_vars()) && first_bad.is_none() {
                        first_bad = Some((*id, Span::default()));
                    }
                    ValRef::Fn { fid: *fid, targs: ts.iter().map(erase_vars).collect() }
                }
                ValRef::Variant { ty, idx } => ValRef::Variant { ty: erase_vars(&z(ty)), idx: *idx },
                o => o.clone(),
            };
            self.info.values.insert(*id, v2);
        }
        for (id, t) in &cx.pat_ty {
            self.info.pat_ty.insert(*id, erase_vars(&z(t)));
        }
        if !cx.reported_infer {
            if let Some((id, _)) = first_bad {
                if let Some(sp) = self.expr_span(id) {
                    let src = self.src(sp);
                    self.err(Diag::new("E405", sp, format!("cannot infer the type of '{}'", trunc(&src))).fix("Vec<T>.new()", sp).why(
                        "Locals are inferred from their initializer; give empty collections their element type, e.g. Vec<i64>.new().",
                    ));
                }
            } else if unresolved.is_some() {
                // a local with an unresolved type but no expression to blame: find its declaration
            }
        }
        // literal ranges
        for (t, v, sp) in &cx.lits {
            if let Ty::Int(k) = z(t) {
                if *v < k.min() || *v > k.max() {
                    self.err(Diag::new("E401", *sp, format!("literal {} does not fit in {}", v, k.name())));
                }
            }
        }
        // operators
        for (t, class, sp, op) in &cx.ops {
            let t = z(t);
            if t.is_err() || t == Ty::Never {
                continue;
            }
            let ok = match class {
                OpClass::Arith { str_ok } => t.is_numeric() || (*str_ok && t == Ty::Str),
                OpClass::Bits => matches!(t, Ty::Int(_)),
                OpClass::Neg => matches!(t, Ty::Float(_)) || matches!(t, Ty::Int(k) if k.signed()),
                OpClass::Eq => is_eq(self.p, &self.info, &t),
                OpClass::Ord => is_ord(self.p, &t),
            };
            if !ok && !t.has_vars() {
                let mut d = Diag::new("E414", *sp, format!("operator '{}' is not defined for {}", op, self.p.ty_str(&t)));
                if matches!(class, OpClass::Arith { .. }) && *op == "+" && matches!(t, Ty::Vec(_)) {
                    d = d.why("Vec has no + operator; use v.extend(own other) or push.");
                }
                self.err(d);
            }
        }
        for (t, sp) in &cx.states {
            let t = z(t);
            if !t.is_err() && !is_state(self.p, &t) {
                let msg = format!("{} cannot be kept as state: only plain data of a known type can", self.p.ty_str(&t));
                self.err(Diag::new("E422", *sp, msg));
            }
        }
        // copies of resources
        for (t, sp) in &cx.copies {
            let t = z(t);
            if is_resource(&t) {
                self.err(Diag::new("E413", *sp, format!("{} cannot be copied (resource)", self.p.ty_str(&t))));
            }
        }
        // bounds
        for (t, b, sp) in &cx.obligations {
            let t = z(t);
            if t.has_vars() || t.is_err() {
                continue;
            }
            self.check_bound(&t, b, *sp);
        }
    }

    fn finish_ty(&mut self, t: &Ty) -> Ty {
        let t = t.clone();
        let inf = self.cx.inf.clone();
        self.finish();
        let mut inf = inf;
        for i in 0..inf.vals.len() {
            if inf.vals[i].is_none() {
                inf.vals[i] = match inf.kinds[i] {
                    VK::Int => Some(I64),
                    VK::Float => Some(F64),
                    VK::Any => None,
                };
            }
        }
        erase_vars(&inf.zonk(&t))
    }

    fn expr_span(&self, id: NodeId) -> Option<Span> {
        // search the AST for the expression (only on the error path)
        fn find_e(e: &Expr, id: NodeId) -> Option<Span> {
            if e.id == id {
                return Some(e.span);
            }
            let mut r = None;
            walk_children(e, &mut |c| {
                if r.is_none() {
                    r = find_e(c, id);
                }
            });
            r
        }
        for f in &self.p.files {
            for it in &f.items {
                let found = match &it.kind {
                    ItemKind::Fn(fd) => find_block(&fd.body, id, &find_e),
                    ItemKind::Test(t) => find_block(&t.body, id, &find_e),
                    ItemKind::Const(c) => find_e(&c.value, id),
                    ItemKind::Contract(c) => find_e(&c.cond, id),
                    _ => None,
                };
                if found.is_some() {
                    return found;
                }
            }
        }
        None
    }

    fn check_bound(&mut self, t: &Ty, b: &Bound, sp: Span) {
        let ok = match b {
            Bound::Builtin(Builtin::Copy) => is_copy(self.p, &self.info, t),
            Bound::Builtin(Builtin::Eq) => is_eq(self.p, &self.info, t),
            Bound::Builtin(Builtin::Hash) => is_hash(self.p, &self.info, t),
            Bound::Builtin(Builtin::Show) => is_show(self.p, &self.info, t),
            Bound::Builtin(Builtin::Ord) => is_ord(self.p, t),
            Bound::Trait(tid) => {
                if let Some(m) = self.trait_missing(t, *tid) {
                    let tn = self.p.traits[*tid as usize].name.clone();
                    self.err(Diag::new("E407", sp, format!("{} does not satisfy bound {} (missing '{}')", self.p.ty_str(t), tn, m)));
                }
                true
            }
        };
        if !ok {
            let bn = match b {
                Bound::Builtin(x) => format!("{:?}", x),
                Bound::Trait(t) => self.p.traits[*t as usize].name.clone(),
            };
            self.err(Diag::new("E407", sp, format!("{} does not satisfy bound {}", self.p.ty_str(t), bn)));
        }
    }

    /// Returns the name of the first trait method the type lacks.
    fn trait_missing(&self, t: &Ty, tid: TraitId) -> Option<String> {
        let tr = &self.p.traits[tid as usize];
        if let Ty::Param(pid) = t {
            let has = self.p.params[*pid as usize].bounds.contains(&Bound::Trait(tid));
            return if has { None } else { tr.methods.first().map(|m| m.name.clone()).or(Some(tr.name.clone())) };
        }
        let Some(key) = t.key() else { return tr.methods.first().map(|m| m.name.clone()) };
        for m in &tr.methods {
            let found = self.p.methods_for(key, &m.name).iter().any(|fid| {
                let fd = self.p.func(*fid);
                let Some((_, oty)) = &fd.owner else { return false };
                let mut inf = Infer::default();
                let targs: Vec<Ty> = fd.tparams.iter().map(|_| inf.fresh(VK::Any)).collect();
                let oty = subst_list(oty, &fd.tparams, &targs);
                if !inf.unify(&oty, t) {
                    return false;
                }
                fd.self_mode == Some(m.self_mode)
                    && fd.params.len() == m.params.len()
                    && fd.params.iter().zip(&m.params).all(|(a, (mm, mt))| a.mode == *mm && inf.unify(&subst_list(&a.ty, &fd.tparams, &targs), mt))
                    && inf.unify(&subst_list(&fd.ret, &fd.tparams, &targs), &m.ret)
                    && fd.err.is_some() == m.err.is_some()
                    && fd.effects & !m.effects == 0
            });
            if !found {
                return Some(m.name.clone());
            }
        }
        None
    }

    // ------------------------------------------------------------------ coercion

    /// Records `t` for expression `e` and fits it into the expectation.
    fn fit(&mut self, e: &Expr, t: Ty, exp: &Exp) -> Ty {
        self.cx.ty.insert(e.id, t.clone());
        match exp {
            Exp::Infer => t,
            Exp::Discard => {
                if let Ty::Res(..) = self.res(&t) {
                    let what = call_name(e).unwrap_or_else(|| "this expression".into());
                    self.err(Diag::new("E412", e.span, format!("result of {} is ignored", what)).fix("?", e.span.end()));
                }
                t
            }
            Exp::Exact(w) => {
                if !self.cx.inf.unify(&t, w) {
                    self.mismatch(e, &t, w);
                    return w.clone();
                }
                t
            }
            Exp::Want(w) => {
                if self.coerce(&t, w) {
                    w.clone()
                } else {
                    self.mismatch(e, &t, w);
                    w.clone()
                }
            }
        }
    }

    /// Can a value of type `t` flow into a slot of type `w`?
    fn coerce(&mut self, t: &Ty, w: &Ty) -> bool {
        let t = self.res(t);
        let w = self.res(w);
        if t == Ty::Never || t.is_err() || w.is_err() {
            return true;
        }
        if let (Ty::Fn(f), Ty::Fn(g)) = (&t, &w) {
            if self.cx.inf.try_unify(&t, &w) {
                if f.effects & !g.effects != 0 {
                    // reported by the caller as a mismatch with a clearer message
                    return false;
                }
                return true;
            }
            return false;
        }
        if self.cx.inf.try_unify(&t, &w) {
            return true;
        }
        match &w {
            Ty::Opt(inner) | Ty::Res(inner, _) => {
                let wrappable = !matches!(t, Ty::Var(_)) || self.cx.inf.kind(&t) != Some(VK::Any);
                if wrappable && self.cx.inf.try_unify(&t, inner) {
                    return true;
                }
                // `return Invalid("..")` in a `T !E` function is `Err(..)` when it cannot be an Ok
                if let Ty::Res(_, err) = &w {
                    if !matches!(t, Ty::Var(_)) && self.cx.inf.try_unify(&t, err) {
                        return true;
                    }
                }
            }
            Ty::Slice(inner) => {
                if let Ty::Vec(x) = &t {
                    if self.cx.inf.try_unify(x, inner) {
                        return true;
                    }
                }
            }
            _ => {}
        }
        false
    }

    fn mismatch(&mut self, e: &Expr, t: &Ty, w: &Ty) {
        let t = self.display_ty(t);
        let w = self.display_ty(w);
        if t.is_err() || w.is_err() {
            return;
        }
        let src = self.src(e.span);
        let ts = self.p.ty_str(&t);
        let ws = self.p.ty_str(&w);
        if let (Ty::Fn(f), Ty::Fn(g)) = (&t, &w) {
            let extra = f.effects & !g.effects;
            if extra != 0 {
                let names: Vec<String> = effect_names(extra).iter().map(|n| format!("+{}", n)).collect();
                self.err(Diag::new("E301", e.span, format!("'{}' has effects {} not allowed by {}", trunc(&src), names.join(" "), ws)));
                return;
            }
        }
        if let Ty::Opt(inner) = &t {
            if self.cx.inf.clone().unify(inner, &w) {
                let fix = if matches!(self.cx.ret, Ty::Opt(_)) { format!("{}?", src) } else { format!("{}.unwrap()", src) };
                self.err(Diag::new("E421", e.span, format!("{} used where {} is expected", ts, ws)).fix(fix, e.span));
                return;
            }
        }
        let mut d = Diag::new("E401", e.span, format!("expected {}, found {}", ws, ts));
        if t.is_numeric() && w.is_numeric() {
            d = d.fix(format!("{}({})", ws, src), e.span);
        } else if let Ty::Res(inner, _) = &t {
            if self.cx.inf.clone().unify(inner, &w) {
                d = d.fix(format!("{}?", src), e.span);
            }
        } else if matches!(w, Ty::Opt(_)) && t == Ty::Unit {
            // nothing
        } else if t == Ty::Unit {
            d.msg = format!("expected {}, found nothing", ws);
        }
        self.err(d);
    }

    // ------------------------------------------------------------------ blocks and statements

    fn block(&mut self, b: &Block, exp: &Exp, fn_body: bool) -> Ty {
        let mut diverges = false;
        for s in &b.stmts {
            if self.stmt(s) {
                diverges = true;
            }
        }
        match &b.tail {
            Some(e) => {
                if let Exp::Want(w) = exp {
                    let w = self.res(w);
                    if w == Ty::Unit {
                        let t = self.expr(e, &Exp::Discard);
                        return if self.res(&t) == Ty::Never { Ty::Never } else { Ty::Unit };
                    }
                    // A function body ending in `if` without `else` (or a loop) has no value.
                    // (an `if` whose branch has a value gets E409: add the `else`)
                    let no_value = match &e.kind {
                        ExprKind::If { els: None, then, .. } => match &then.tail {
                            None => true,
                            Some(t) => matches!(t.kind, ExprKind::Return(_) | ExprKind::Break | ExprKind::Continue),
                        },
                        _ => false,
                    };
                    if fn_body && no_value && !is_unitish(&w) && !w.is_err() && !matches!(w, Ty::Var(_)) {
                        let t = self.expr(e, &Exp::Discard);
                        if self.res(&t) == Ty::Never {
                            return Ty::Never;
                        }
                        self.err(Diag::new("E416", b.span.end(), format!("function {} must return {}, but its body has no value", self.cx.fn_name, self.tstr(&w))));
                        return Ty::Err;
                    }
                }
                self.expr(e, exp)
            }
            None => {
                if diverges {
                    return Ty::Never;
                }
                if let Exp::Want(w) = exp {
                    let w = self.res(w);
                    let ok = is_unitish(&w) || matches!(&w, Ty::Opt(a) if **a == Ty::Unit) || w.is_err() || (matches!(w, Ty::Var(_)) && self.cx.inf.clone().unify(&w, &Ty::Unit));
                    if !ok {
                        if fn_body {
                            self.err(Diag::new("E416", b.span.end(), format!("function {} must return {}, but its body has no value", self.cx.fn_name, self.tstr(&w))));
                        } else {
                            self.err(Diag::new("E401", b.span, format!("expected {}, found nothing (the block has no final value)", self.tstr(&w))));
                        }
                    } else if matches!(w, Ty::Var(_)) {
                        self.cx.inf.unify(&w, &Ty::Unit);
                    }
                    return Ty::Unit;
                }
                Ty::Unit
            }
        }
    }

    fn cond(&mut self, e: &Expr) {
        let t = self.expr(e, &Exp::Infer);
        let t = self.res(&t);
        match t {
            Ty::Bool | Ty::Err | Ty::Never => {}
            Ty::Var(_) if self.cx.inf.unify(&t, &Ty::Bool) => {}
            _ => {
                let src = self.src(e.span);
                let shown = match self.cx.inf.kind(&t) {
                    Some(VK::Int) => I64,
                    Some(VK::Float) => F64,
                    _ => t.clone(),
                };
                let fix = match shown {
                    Ty::Opt(_) => format!("{} != None", src),
                    Ty::Int(_) | Ty::Float(_) => format!("{} != 0", src),
                    Ty::Str => format!("{}.len() > 0", src),
                    _ => format!("{} != ...", src),
                };
                let ts = self.tstr(&shown);
                self.err(Diag::new("E417", e.span, format!("condition must be bool, found {}", ts)).fix(fix, e.span));
            }
        }
    }

    /// Returns true if the statement never completes.
    fn stmt(&mut self, s: &Stmt) -> bool {
        match &s.kind {
            StmtKind::Let { bind, init } => {
                if let ExprKind::If { els: None, .. } = &init.kind {
                    self.err(Diag::new("E409", init.span, "if without else used as a value").fix(" else { ... }", init.span.end()));
                }
                let t = self.expr(init, &Exp::Infer);
                let rt = self.res(&t);
                if let Ty::Slice(_) = rt {
                    let src = self.src(init.span);
                    self.err(Diag::new("E209", init.span, "a slice cannot be stored in a local; use view or .copy()").fix(format!("{}.copy()", src), init.span));
                }
                if rt == Ty::Never {
                    self.cx.locals.insert(bind.id, Ty::Err);
                    return true;
                }
                self.cx.locals.insert(bind.id, t);
                false
            }
            StmtKind::Assign { op, target, value } => {
                self.assign(*op, target, value);
                false
            }
            StmtKind::While { cond, body } => {
                self.cond(cond);
                self.cx.loops.push(false);
                self.block(body, &Exp::Discard, false);
                let broke = self.cx.loops.pop().unwrap_or(false);
                matches!(cond.kind, ExprKind::Bool(true)) && !broke
            }
            StmtKind::For { a, b, own, iter, body } => {
                self.for_head(a, b.as_ref(), *own, iter);
                self.cx.loops.push(false);
                self.block(body, &Exp::Discard, false);
                self.cx.loops.pop();
                false
            }
            StmtKind::Assert { cond, .. } => {
                self.cond(cond);
                false
            }
            StmtKind::Expr(e) => {
                let t = self.expr(e, &Exp::Discard);
                self.res(&t) == Ty::Never
            }
        }
    }

    fn for_head(&mut self, a: &Binder, b: Option<&Binder>, own: bool, iter: &Expr) {
        if let ExprKind::Range(lo, hi) = &iter.kind {
            let (Some(lo), Some(hi)) = (lo, hi) else {
                self.err(Diag::new("E013", iter.span, "a for range needs both bounds: a..b"));
                self.cx.locals.insert(a.id, Ty::Err);
                return;
            };
            let lt = self.expr(lo, &Exp::Infer);
            let lt2 = self.res(&lt);
            if !matches!(lt2, Ty::Int(_) | Ty::Err) && self.cx.inf.kind(&lt2) != Some(VK::Int) {
                let ts = self.tstr(&lt2);
                self.err(Diag::new("E401", lo.span, format!("range bounds must be integers, found {}", ts)));
            }
            self.expr(hi, &Exp::Exact(lt.clone()));
            self.cx.ty.insert(iter.id, lt.clone());
            self.cx.locals.insert(a.id, lt);
            self.info.fors.insert(a.id, ForKind::Range);
            if let Some(b) = b {
                self.err(Diag::new("E401", b.name.span, "a range loop binds one variable"));
                self.cx.locals.insert(b.id, Ty::Err);
            }
            if own {
                self.err(Diag::new("E212", iter.span, "'own' is only used to consume a Vec").fix(self.src(iter.span), iter.span));
            }
            return;
        }
        let t = self.receiver(iter);
        if let (Ty::Int(_), false) = (&t, own) {
            // `for i in n` counts from 0
            self.info.counts.insert(iter.id);
            self.info.fors.insert(a.id, ForKind::Range);
            self.cx.locals.insert(a.id, t.clone());
            if let Some(b) = b {
                self.err(Diag::new("E401", b.name.span, "a range loop binds one variable"));
                self.cx.locals.insert(b.id, Ty::Err);
            }
            return;
        }
        let (kind, ta, tb): (Option<ForKind>, Ty, Option<Ty>) = match &t {
            Ty::Vec(e) => (Some(ForKind::Vec), (**e).clone(), Some((**e).clone())),
            Ty::Slice(e) => (Some(ForKind::Slice), (**e).clone(), Some((**e).clone())),
            Ty::Map(k, v) => (Some(ForKind::Map), (**k).clone(), Some((**v).clone())),
            Ty::Set(e) => (Some(ForKind::Set), (**e).clone(), None),
            Ty::Chan(e) => (Some(ForKind::Chan), (**e).clone(), None),
            Ty::Err => (None, Ty::Err, Some(Ty::Err)),
            Ty::Str => {
                let src = self.src(iter.span);
                self.err(Diag::new("E419", iter.span, "Str is not iterable; iterate over .lines(), .split(..) or .bytes()").fix(format!("{}.bytes()", src), iter.span));
                (None, Ty::Err, Some(Ty::Err))
            }
            Ty::Var(_) => {
                self.cx.reported_infer = true;
                let src = self.src(iter.span);
                self.err(Diag::new("E405", iter.span, format!("cannot infer the type of '{}'", trunc(&src))));
                (None, Ty::Err, Some(Ty::Err))
            }
            other => {
                let ts = self.tstr(other);
                self.err(Diag::new("E419", iter.span, format!("{} is not iterable", ts)));
                (None, Ty::Err, Some(Ty::Err))
            }
        };
        if let Some(k) = kind {
            self.info.fors.insert(a.id, k);
            if own && k != ForKind::Vec {
                self.err(Diag::new("E212", iter.span, "'own' is only used to consume a Vec"));
            }
        }
        match b {
            None => {
                self.cx.locals.insert(a.id, ta);
            }
            Some(b) => match kind {
                Some(ForKind::Vec) | Some(ForKind::Slice) => {
                    self.cx.locals.insert(a.id, I64);
                    self.cx.locals.insert(b.id, tb.unwrap());
                }
                Some(ForKind::Map) => {
                    self.cx.locals.insert(a.id, ta);
                    self.cx.locals.insert(b.id, tb.unwrap());
                }
                None => {
                    self.cx.locals.insert(a.id, Ty::Err);
                    self.cx.locals.insert(b.id, Ty::Err);
                }
                _ => {
                    self.err(Diag::new("E401", b.name.span, "this loop binds one variable"));
                    self.cx.locals.insert(a.id, ta);
                    self.cx.locals.insert(b.id, Ty::Err);
                }
            },
        }
    }

    fn assign(&mut self, op: AssignOp, target: &Expr, value: &Expr) {
        let ok_target = match &target.kind {
            ExprKind::Ident(_) => matches!(self.p.res.get(&target.id), Some(Res::Local(_)) | Some(Res::Err)),
            ExprKind::SelfVal => true,
            ExprKind::Field(b, _) => {
                // module constants are not assignable
                !matches!(&b.kind, ExprKind::Ident(_) if matches!(self.p.res.get(&b.id), Some(Res::Module(_))))
            }
            ExprKind::Index(_, i) => !matches!(i.kind, ExprKind::Range(..)),
            ExprKind::Err => true,
            _ => false,
        };
        if !ok_target {
            self.expr(target, &Exp::Infer);
            self.expr(value, &Exp::Infer);
            self.err(Diag::new("E418", target.span, "cannot assign to this expression"));
            return;
        }
        let tt = self.expr(target, &Exp::Infer);
        let mut base = target;
        loop {
            if self.info.autocalls.contains(&base.id) {
                let src = self.src(base.span);
                self.err(Diag::new("E418", target.span, format!("cannot assign to '{}': it is the result of a call", src)));
                break;
            }
            match &base.kind {
                ExprKind::Field(b, _) | ExprKind::Index(b, _) => base = b,
                _ => break,
            }
        }
        if self.info.index.get(&target.id) == Some(&IndexKind::Str) {
            self.err(Diag::new("E418", target.span, "Str bytes cannot be assigned; build a new Str or use .bytes()"));
        }
        match op.bin() {
            None => {
                self.expr(value, &Exp::Want(tt));
            }
            Some(b) => {
                let class = match b {
                    BinOp::Add => OpClass::Arith { str_ok: true },
                    BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => OpClass::Arith { str_ok: false },
                    _ => OpClass::Bits,
                };
                self.cx.ops.push((tt.clone(), class, target.span, op.text()));
                self.operand(value, &tt);
            }
        }
    }

    /// Checks a right operand against the left operand's type (E408 on numeric mismatch).
    fn operand(&mut self, e: &Expr, lt: &Ty) -> Ty {
        let t = self.expr_inner(e, &Exp::Exact(lt.clone()));
        self.cx.ty.insert(e.id, t.clone());
        if !self.cx.inf.unify(&t, lt) {
            let a = self.display_ty(lt);
            let b = self.display_ty(&t);
            if a.is_numeric() && b.is_numeric() {
                let src = self.src(e.span);
                self.err(Diag::new("E408", e.span, format!("numeric types differ: {} and {}", self.p.ty_str(&a), self.p.ty_str(&b))).fix(format!("{}({})", self.p.ty_str(&a), src), e.span));
            } else {
                self.mismatch(e, &t, lt);
            }
        }
        lt.clone()
    }

    /// Zonks a type, showing unresolved literal variables as their defaults.
    fn display_ty(&self, t: &Ty) -> Ty {
        let mut inf = self.cx.inf.clone();
        for i in 0..inf.vals.len() {
            if inf.vals[i].is_none() {
                inf.vals[i] = match inf.kinds[i] {
                    VK::Int => Some(I64),
                    VK::Float => Some(F64),
                    VK::Any => None,
                };
            }
        }
        inf.zonk(t)
    }

    // ------------------------------------------------------------------ expressions

    fn expr(&mut self, e: &Expr, exp: &Exp) -> Ty {
        let t = self.expr_inner(e, exp);
        self.fit(e, t, exp)
    }

    fn local_ty(&self, id: NodeId) -> Ty {
        self.cx.locals.get(&id).cloned().unwrap_or(Ty::Err)
    }

    fn private_check(&mut self, name: &str, module: &str, span: Span) {
        if name.starts_with('_') && module != self.cx.module && !self.cx.is_std {
            self.err(Diag::new("E109", span, format!("'{}' is private to module '{}'", name, module)));
        }
    }

    fn fn_value(&mut self, e: &Expr, fid: FnId, hint: Option<&Ty>) -> Ty {
        let fd = self.p.func(fid).clone();
        self.private_check(&fd.name, &fd.module, e.span);
        let targs: Vec<Ty> = fd.tparams.iter().map(|_| self.cx.inf.fresh(VK::Any)).collect();
        let ft = Ty::Fn(Box::new(fd.fn_ty()));
        let ft = subst_list(&ft, &fd.tparams, &targs);
        if let Some(h) = hint {
            if let Ty::Fn(_) = self.res(h) {
                self.cx.inf.try_unify(&ft, h);
            }
        }
        self.push_bounds(&fd.tparams, &targs, e.span);
        self.cx.values.insert(e.id, ValRef::Fn { fid, targs });
        ft
    }

    fn push_bounds(&mut self, tparams: &[ParamId], targs: &[Ty], sp: Span) {
        for (p, t) in tparams.iter().zip(targs) {
            for b in self.p.params[*p as usize].bounds.clone() {
                self.cx.obligations.push((t.clone(), b, sp));
            }
        }
    }

    fn expr_inner(&mut self, e: &Expr, exp: &Exp) -> Ty {
        let hint = exp.hint().cloned();
        match &e.kind {
            ExprKind::Err => Ty::Err,
            ExprKind::Int(n) => {
                let t = match hint.as_ref().map(|h| self.unwrap_hint(h)) {
                    Some(Ty::Int(k)) => Ty::Int(k),
                    Some(Ty::Float(k)) => Ty::Float(k),
                    _ => self.cx.inf.fresh(VK::Int),
                };
                self.cx.lits.push((t.clone(), *n as i128, e.span));
                t
            }
            ExprKind::Float(_) => match hint.as_ref().map(|h| self.unwrap_hint(h)) {
                Some(Ty::Float(k)) => Ty::Float(k),
                _ => self.cx.inf.fresh(VK::Float),
            },
            ExprKind::Byte(_) => U8,
            ExprKind::Bool(_) => Ty::Bool,
            ExprKind::Str(parts) => {
                for p in parts {
                    if let StrPart::Expr(x) = p {
                        let t = self.expr(x, &Exp::Infer);
                        self.cx.obligations.push((t, Bound::Builtin(Builtin::Show), x.span));
                    }
                }
                Ty::Str
            }
            ExprKind::Ident(_) | ExprKind::SelfVal => match self.p.res.get(&e.id).cloned() {
                Some(Res::Local(id)) => {
                    self.cx.values.insert(e.id, ValRef::Local(id));
                    self.local_ty(id)
                }
                Some(Res::Fn(fid)) => self.fn_value(e, fid, hint.as_ref()),
                Some(Res::Const(c)) => {
                    self.cx.values.insert(e.id, ValRef::Const(c));
                    let cd = self.p.consts[c as usize].clone();
                    self.private_check(&cd.name, &cd.module, e.span);
                    self.const_ty(c)
                }
                Some(Res::Module(m)) => {
                    self.err(Diag::new("E401", e.span, format!("module '{}' is not a value; call one of its functions: {}.name(...)", m, m)));
                    Ty::Err
                }
                Some(Res::Prim(t)) => {
                    let n = self.p.ty_str(&t);
                    self.err(Diag::new("E401", e.span, format!("'{}' is a type; convert a value with {}(x)", n, n)));
                    Ty::Err
                }
                _ => Ty::Err,
            },
            ExprKind::TypePath { module, name, args, variant } => {
                let r = self.variant_ref(e, module.as_ref(), name, args, variant.as_ref(), hint.as_ref());
                match r {
                    Some((ty, idx, payload)) => {
                        if !payload.is_empty() {
                            let vn = variant.as_ref().unwrap_or(name).name.clone();
                            self.err(Diag::new("E402", e.span, format!("variant {} takes {} value(s)", vn, payload.len())).fix(format!("{}({})", self.src(e.span), vec!["..."; payload.len()].join(", ")), e.span));
                        }
                        self.cx.values.insert(e.id, ValRef::Variant { ty: ty.clone(), idx });
                        ty
                    }
                    None => Ty::Err,
                }
            }
            ExprKind::StructLit { module, name, args, fields } => self.struct_lit(e, module.as_ref(), name, args, fields, hint.as_ref()),
            ExprKind::Field(base, f) => self.field(e, base, f, hint.as_ref()),
            ExprKind::Call { callee, args } => self.call(e, callee, args, hint.as_ref()),
            ExprKind::MethodCall { recv, name, args } => self.method_call(e, recv, name, args, hint.as_ref()),
            ExprKind::Index(base, idx) => self.index(e, base, idx),
            ExprKind::Range(..) => {
                self.err(Diag::new("E013", e.span, "range '..' outside for, view or [ ]"));
                Ty::Err
            }
            ExprKind::Unary(op, x) => match op {
                UnOp::Not => {
                    self.expr(x, &Exp::Exact(Ty::Bool));
                    Ty::Bool
                }
                UnOp::Neg => {
                    let t = self.expr(x, &exp_numeric(hint.as_ref(), self));
                    if let ExprKind::Int(n) = &x.kind {
                        // the literal's own range check uses the negated value
                        if let Some(l) = self.cx.lits.iter_mut().rev().find(|l| l.2 == x.span) {
                            l.1 = -(*n as i128);
                        }
                    }
                    self.cx.ops.push((t.clone(), OpClass::Neg, e.span, "-"));
                    t
                }
            },
            ExprKind::Binary(op, a, b) => self.binary(e, *op, a, b, hint.as_ref()),
            ExprKind::Try(x) => self.try_expr(e, x),
            ExprKind::If { cond, then, els } => {
                self.cond(cond);
                match els {
                    None => {
                        if let Exp::Want(w) | Exp::Exact(w) = exp {
                            let w = self.res(w);
                            if !is_unitish(&w) && !matches!(w, Ty::Var(_) | Ty::Err) {
                                self.err(Diag::new("E409", e.span, "if without else used as a value").fix(" else { ... }", e.span.end()));
                            }
                        }
                        self.block(then, &Exp::Discard, false);
                        Ty::Unit
                    }
                    Some(el) => {
                        let branch_exp = self.branch_exp(exp);
                        let t1 = self.block(then, &branch_exp, false);
                        let exp2 = match &branch_exp {
                            Exp::Infer if self.res(&t1) != Ty::Never => Exp::Want(t1.clone()),
                            o => o.clone(),
                        };
                        let t2 = self.expr(el, &exp2);
                        self.join(&branch_exp, &t1, &t2)
                    }
                }
            }
            ExprKind::Match { own, mutable, scrut, arms } => self.match_expr(e, *own, *mutable, scrut, arms, exp),
            ExprKind::Block(b) => {
                let be = self.branch_exp(exp);
                self.block(b, &be, false)
            }
            ExprKind::View { mutable, bind, src, body } => {
                let _ = mutable;
                let (bt, kind) = self.view_src(src);
                self.info.views.insert(bind.id, kind);
                self.cx.locals.insert(bind.id, bt);
                let be = self.branch_exp(exp);
                self.block(body, &be, false)
            }
            ExprKind::Spawn(x) => {
                if !matches!(x.kind, ExprKind::Call { .. } | ExprKind::MethodCall { .. }) {
                    self.err(Diag::new("E406", x.span, "spawn needs a function call: spawn f(args)"));
                    self.expr(x, &Exp::Infer);
                    return Ty::Err;
                }
                let r = self.expr(x, &Exp::Infer);
                match self.cx.calls.get(&x.id) {
                    Some(Callee::Fn { .. }) | None => {}
                    Some(_) => self.err(Diag::new("E406", x.span, "spawn needs a named function or method")),
                }
                Ty::Task(Box::new(r))
            }
            ExprKind::Unsafe { body, .. } => {
                let be = self.branch_exp(exp);
                self.block(body, &be, false)
            }
            ExprKind::Return(v) => {
                let ret = self.cx.ret.clone();
                match v {
                    Some(v) => {
                        self.expr(v, &Exp::Want(ret));
                    }
                    None => {
                        if !is_unitish(&ret) && ret != Ty::Never && !ret.is_err() {
                            let rs = self.tstr(&ret);
                            self.err(Diag::new("E416", e.span, format!("return without a value in a function returning {}", rs)));
                        }
                    }
                }
                Ty::Never
            }
            ExprKind::Break => {
                if let Some(l) = self.cx.loops.last_mut() {
                    *l = true;
                }
                Ty::Never
            }
            ExprKind::Continue => Ty::Never,
            ExprKind::VecLit(elems) => {
                let et = match hint.as_ref().map(|h| self.res(h)) {
                    Some(Ty::Vec(t)) | Some(Ty::Slice(t)) => (*t).clone(),
                    _ => self.cx.inf.fresh(VK::Any),
                };
                for x in elems {
                    let t = self.expr(x, &Exp::Want(et.clone()));
                    let _ = t;
                }
                Ty::Vec(Box::new(et))
            }
            ExprKind::AssignExpr { op, target, value } => {
                self.assign(*op, target, value);
                Ty::Unit
            }
        }
    }

    /// The scalar type a literal should take from an expectation (`?T` and `T !E` look through).
    fn unwrap_hint(&self, h: &Ty) -> Ty {
        match self.res(h) {
            Ty::Opt(x) | Ty::Res(x, _) => self.res(&x),
            t => t,
        }
    }

    /// Expectation for the branches of if/match/blocks.
    fn branch_exp(&self, exp: &Exp) -> Exp {
        match exp {
            Exp::Exact(t) => Exp::Want(t.clone()),
            o => o.clone(),
        }
    }

    fn join(&mut self, exp: &Exp, a: &Ty, b: &Ty) -> Ty {
        match exp {
            Exp::Want(w) => {
                if self.res(a) == Ty::Never && self.res(b) == Ty::Never {
                    Ty::Never
                } else {
                    w.clone()
                }
            }
            Exp::Discard => {
                if self.res(a) == Ty::Never && self.res(b) == Ty::Never {
                    Ty::Never
                } else {
                    Ty::Unit
                }
            }
            _ => {
                if self.res(a) == Ty::Never {
                    b.clone()
                } else {
                    a.clone()
                }
            }
        }
    }

    // ------------------------------------------------------------------ binary operators

    fn binary(&mut self, e: &Expr, op: BinOp, a: &Expr, b: &Expr, hint: Option<&Ty>) -> Ty {
        match op {
            BinOp::And | BinOp::Or => {
                self.expr(a, &Exp::Exact(Ty::Bool));
                self.expr(b, &Exp::Exact(Ty::Bool));
                Ty::Bool
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let a_none = is_none_path(a);
                let lt = if a_none {
                    // `None == x`: type the right side first
                    let rt = self.expr(b, &Exp::Infer);
                    self.expr(a, &Exp::Exact(rt.clone()));
                    rt
                } else {
                    let lt = self.expr(a, &Exp::Infer);
                    let lt2 = self.res(&lt);
                    if is_lit(a) {
                        // literal on the left: let the right side decide
                        let rt = self.expr(b, &Exp::Infer);
                        self.operand(a, &rt);
                        rt
                    } else {
                        let _ = lt2;
                        self.operand(b, &lt);
                        lt
                    }
                };
                let none_cmp = a_none || is_none_path(b);
                if op == BinOp::Eq || op == BinOp::Ne {
                    if !none_cmp {
                        self.cx.ops.push((lt, OpClass::Eq, e.span, op.text()));
                    } else if !matches!(self.res(&lt), Ty::Opt(_) | Ty::Err | Ty::Var(_)) {
                        let ts = self.tstr(&lt);
                        self.err(Diag::new("E401", e.span, format!("only options can be compared with None, found {}", ts)));
                    }
                } else {
                    self.cx.ops.push((lt, OpClass::Ord, e.span, op.text()));
                }
                Ty::Bool
            }
            _ => {
                let class = match op {
                    BinOp::Add => OpClass::Arith { str_ok: true },
                    BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => OpClass::Arith { str_ok: false },
                    _ => OpClass::Bits,
                };
                let lexp = match hint.map(|h| self.res(h)) {
                    Some(h) if h.is_numeric() => Exp::Exact(h),
                    _ => Exp::Infer,
                };
                let lt = if is_lit(a) && matches!(lexp, Exp::Infer) {
                    // `2 * x`: the literal takes the other operand's type
                    let rt = self.expr(b, &Exp::Infer);
                    self.operand(a, &rt);
                    rt
                } else {
                    let lt = self.expr(a, &lexp);
                    self.operand(b, &lt);
                    lt
                };
                self.cx.ops.push((lt.clone(), class, e.span, op.text()));
                lt
            }
        }
    }

    // ------------------------------------------------------------------ `?`

    fn try_expr(&mut self, e: &Expr, x: &Expr) -> Ty {
        let t = self.expr(x, &Exp::Infer);
        let t = self.res(&t);
        let t = self.settle(t);
        let ret = self.res(&self.cx.ret.clone());
        match &t {
            Ty::Opt(inner) => {
                if !matches!(ret, Ty::Opt(_) | Ty::Err) {
                    let d = Diag::new("E404", e.span, format!("'?' on an option needs the function to return ?T, but {} returns {}", self.cx.fn_name, self.tstr(&ret)));
                    let d = match &ret {
                        Ty::Res(..) => {
                            let src = self.src(x.span);
                            d.fix(format!("{}.ok_or(NotFound(\"...\"))?", src), e.span)
                        }
                        _ => d,
                    };
                    self.err(d);
                }
                self.info.tries.insert(e.id, TryKind::Opt);
                (**inner).clone()
            }
            Ty::Res(inner, e1) => {
                match &ret {
                    Ty::Res(_, e2) => {
                        let e1z = self.cx.inf.zonk(e1);
                        let e2z = self.cx.inf.zonk(e2);
                        if self.cx.inf.try_unify(&e1z, &e2z) {
                            self.info.tries.insert(e.id, TryKind::Res { lift: None });
                        } else if let Ty::Adt(id, args) = &e2z {
                            let a = self.p.adt(*id).clone();
                            let mut found = vec![];
                            for (vi, (_, ps)) in a.variants().iter().enumerate() {
                                if ps.len() == 1 {
                                    let pt = subst_list(&ps[0], &a.params, args);
                                    if self.cx.inf.clone().unify(&pt, &e1z) {
                                        found.push(vi);
                                    }
                                }
                            }
                            if found.len() == 1 {
                                let pt = subst_list(&a.variants()[found[0]].1[0], &a.params, args);
                                self.cx.inf.unify(&pt, &e1z);
                                self.info.tries.insert(e.id, TryKind::Res { lift: Some((*id, found[0])) });
                            } else {
                                let (s1, s2) = (self.p.ty_str(&e1z), self.p.ty_str(&e2z));
                                // insert the variant before the enum's closing brace
                                let isp = self.p.item(a.loc).span;
                                let text = self.p.sm.text(isp);
                                let body = text.trim_end().trim_end_matches('}');
                                let at = Span::new(isp.file, isp.lo + body.trim_end().len() as u32, isp.lo + body.trim_end().len() as u32);
                                let sep = if body.trim_end().ends_with('{') { " " } else { ", " };
                                self.err(Diag::new("E411", e.span, format!("'?' cannot convert error {} into {}", s1, s2)).fix(format!("{}{}({})", sep, capitalize_first(&s1), s1), at));
                                self.info.tries.insert(e.id, TryKind::Res { lift: None });
                            }
                        } else {
                            let (s1, s2) = (self.p.ty_str(&e1z), self.p.ty_str(&e2z));
                            self.err(Diag::new("E411", e.span, format!("'?' cannot convert error {} into {}", s1, s2)));
                            self.info.tries.insert(e.id, TryKind::Res { lift: None });
                        }
                    }
                    Ty::Err => {
                        self.info.tries.insert(e.id, TryKind::Res { lift: None });
                    }
                    _ => {
                        let es = self.tstr(e1);
                        let d = Diag::new("E404", e.span, format!("'?' needs {} to return a result (e.g. !{})", self.cx.fn_name, es));
                        self.err(d);
                        self.info.tries.insert(e.id, TryKind::Res { lift: None });
                    }
                }
                (**inner).clone()
            }
            Ty::Err => Ty::Err,
            Ty::Var(_) => {
                self.cx.reported_infer = true;
                self.err(Diag::new("E405", x.span, "cannot infer the type of this expression"));
                Ty::Err
            }
            other => {
                let ts = self.tstr(other);
                self.err(Diag::new("E401", e.span, format!("'?' needs an option or result, found {}", ts)).fix("", Span::new(e.span.file, e.span.hi - 1, e.span.hi)));
                Ty::Err
            }
        }
    }

    // ------------------------------------------------------------------ paths, variants, structs

    /// Resolves a variant reference; returns (enum type, variant index, payload types).
    fn variant_ref(&mut self, e: &Expr, module: Option<&Ident>, name: &Ident, targs: &[TypeExpr], variant: Option<&Ident>, hint: Option<&Ty>) -> Option<(Ty, usize, Vec<Ty>)> {
        let hint = hint.map(|h| self.res(h));
        if let Some(v) = variant {
            // Type.Variant
            let ty = self.type_of_path(module, name, targs)?;
            return match &ty {
                Ty::Adt(id, args) if self.p.adt(*id).is_enum() => {
                    let a = self.p.adt(*id).clone();
                    match a.variants().iter().position(|(n, _)| *n == v.name) {
                        Some(i) => {
                            let ty = self.with_hint_args(ty.clone(), hint.as_ref());
                            let Ty::Adt(_, args2) = &ty else { unreachable!() };
                            let ps = a.variants()[i].1.iter().map(|t| subst_list(t, &a.params, args2)).collect();
                            let _ = args;
                            Some((ty, i, ps))
                        }
                        None => {
                            let mut d = Diag::new("E110", v.span, format!("enum {} has no variant '{}'", a.name, v.name));
                            if let Some(s) = closest(&v.name, a.variants().iter().map(|(n, _)| n.as_str())) {
                                d = d.fix(s, v.span);
                            }
                            self.err(d);
                            None
                        }
                    }
                }
                Ty::Opt(_) | Ty::Res(..) => self.builtin_variant(&v.name, Some(&ty), v.span),
                _ => {
                    self.err(Diag::new("E110", v.span, format!("{} is not an enum", self.tstr(&ty))));
                    None
                }
            };
        }
        let _ = e;
        if module.is_none() && matches!(name.name.as_str(), "Some" | "None" | "Ok" | "Err") {
            return self.builtin_variant(&name.name, hint.as_ref(), name.span);
        }
        let mut cands = match module {
            Some(m) => self.p.modules.get(&m.name).and_then(|s| s.variants.get(&name.name)).cloned().unwrap_or_default(),
            None => self.p.lookup_variants(&self.cx.module, &name.name),
        };
        if cands.is_empty() {
            // a type name used as a value?
            let is_type = self.p.lookup_type(&self.cx.module, &name.name).is_some() || BUILTIN_TYPES.contains(&name.name.as_str());
            if is_type {
                self.err(Diag::new("E401", name.span, format!("'{}' is a type, not a value; build a struct with {}{{...}} or call a static function", name.name, name.name)));
            } else {
                let mut all: Vec<String> = vec![];
                for m in [self.cx.module.as_str(), PRELUDE] {
                    if let Some(s) = self.p.modules.get(m) {
                        all.extend(s.variants.keys().cloned());
                        all.extend(s.types.keys().cloned());
                    }
                }
                let mut d = Diag::new("E110", name.span, format!("unknown variant or type '{}'", name.name));
                if let Some(s) = closest(&name.name, all.iter().map(|s| s.as_str())) {
                    d = d.fix(s, name.span);
                }
                self.err(d);
            }
            return None;
        }
        // the expected type may be wrapped: T -> ?T and T -> T !E coercions
        let hint = match &hint {
            Some(Ty::Opt(x)) | Some(Ty::Res(x, _)) if matches!(self.res(x), Ty::Adt(..)) => Some(self.res(x)),
            h => h.clone(),
        };
        if cands.len() > 1 {
            if let Some(Ty::Adt(hid, _)) = &hint {
                cands.retain(|(a, _)| a == hid);
            }
            if cands.len() > 1 {
                // prefer user module variants over prelude ones
                let user: Vec<(AdtId, usize)> = cands.iter().copied().filter(|(a, _)| self.p.adt(*a).module == self.cx.module).collect();
                if user.len() == 1 {
                    cands = user;
                }
            }
            if cands.len() != 1 {
                let names: Vec<String> = cands.iter().map(|(a, _)| self.p.adt(*a).name.clone()).collect();
                let fix = format!("{}.{}", names.first().cloned().unwrap_or_default(), name.name);
                self.err(Diag::new("E111", name.span, format!("ambiguous variant '{}' (in {})", name.name, names.join(" and "))).fix(fix, name.span));
                return None;
            }
        }
        let (id, vi) = cands[0];
        let a = self.p.adt(id).clone();
        let ty = Ty::Adt(id, a.params.iter().map(|_| self.cx.inf.fresh(VK::Any)).collect());
        let ty = self.with_hint_args(ty, hint.as_ref());
        let Ty::Adt(_, args) = &ty else { unreachable!() };
        let ps = a.variants()[vi].1.iter().map(|t| subst_list(t, &a.params, args)).collect();
        Some((ty.clone(), vi, ps))
    }

    fn with_hint_args(&mut self, ty: Ty, hint: Option<&Ty>) -> Ty {
        if let Some(h) = hint {
            if let (Ty::Adt(a, _), Ty::Adt(b, _)) = (&ty, h) {
                if a == b {
                    self.cx.inf.try_unify(&ty, h);
                }
            }
        }
        ty
    }

    fn builtin_variant(&mut self, name: &str, hint: Option<&Ty>, span: Span) -> Option<(Ty, usize, Vec<Ty>)> {
        let h = hint.map(|h| self.res(h));
        match name {
            "Some" | "None" => {
                let inner = match &h {
                    Some(Ty::Opt(t)) => (**t).clone(),
                    _ => self.cx.inf.fresh(VK::Any),
                };
                let ty = Ty::Opt(Box::new(inner.clone()));
                if name == "None" {
                    Some((ty, 0, vec![]))
                } else {
                    Some((ty, 1, vec![inner]))
                }
            }
            "Ok" | "Err" => {
                let (a, b) = match &h {
                    Some(Ty::Res(a, b)) => ((**a).clone(), (**b).clone()),
                    _ => (self.cx.inf.fresh(VK::Any), self.cx.inf.fresh(VK::Any)),
                };
                let ty = Ty::Res(Box::new(a.clone()), Box::new(b.clone()));
                if name == "Ok" {
                    Some((ty, 0, vec![a]))
                } else {
                    Some((ty, 1, vec![b]))
                }
            }
            _ => {
                self.err(Diag::new("E110", span, format!("unknown variant '{}'", name)));
                None
            }
        }
    }

    /// The type named by a type path in expression position (`Vec<i64>`, `Point`, `json.Json`).
    fn type_of_path(&mut self, module: Option<&Ident>, name: &Ident, targs: &[TypeExpr]) -> Option<Ty> {
        let gs: GScope = self.generic_scope();
        let module_name = self.cx.module.clone();
        let n = name.name.as_str();
        let args: Vec<Ty> = targs.iter().map(|t| resolve_ty(self.p, self.diags, &module_name, t, &gs)).collect();
        let fresh = |s: &mut Self, k: usize| -> Vec<Ty> {
            if args.is_empty() {
                (0..k).map(|_| s.cx.inf.fresh(VK::Any)).collect()
            } else {
                args.clone()
            }
        };
        if module.is_none() {
            let arity = match n {
                "Vec" | "Set" | "Lock" | "Chan" | "Tx" | "Task" | "Option" => Some(1),
                "Map" | "Result" => Some(2),
                "Str" | "Conn" | "Listener" | "Db" => Some(0),
                _ if prim_ty(n).is_some() => Some(0),
                _ => None,
            };
            if let Some(k) = arity {
                if !args.is_empty() && args.len() != k {
                    self.err(Diag::new("E420", name.span, format!("'{}' takes {} type argument(s), got {}", n, k, args.len())));
                    return None;
                }
            }
            let builtin = match n {
                "Str" => Some(Ty::Str),
                "Vec" | "Set" | "Lock" | "Chan" | "Tx" | "Task" | "Option" => {
                    let a = fresh(self, 1);
                    let a0 = Box::new(a.first().cloned().unwrap_or(Ty::Err));
                    Some(match n {
                        "Vec" => Ty::Vec(a0),
                        "Set" => Ty::Set(a0),
                        "Lock" => Ty::Lock(a0),
                        "Chan" => Ty::Chan(a0),
                        "Tx" => Ty::Tx(a0),
                        "Task" => Ty::Task(a0),
                        _ => Ty::Opt(a0),
                    })
                }
                "Map" | "Result" => {
                    let a = fresh(self, 2);
                    let x = Box::new(a.first().cloned().unwrap_or(Ty::Err));
                    let y = Box::new(a.get(1).cloned().unwrap_or(Ty::Err));
                    Some(if n == "Map" { Ty::Map(x, y) } else { Ty::Res(x, y) })
                }
                "Conn" => Some(Ty::Opaque(Opq::Conn)),
                "Listener" => Some(Ty::Opaque(Opq::Listener)),
                "Db" => Some(Ty::Opaque(Opq::Db)),
                _ => None,
            };
            if let Some(b) = builtin {
                return Some(b);
            }
            if let Some(pt) = prim_ty(n) {
                return Some(pt);
            }
            if let Some((_, pid)) = gs.iter().rev().find(|(g, _)| g == n) {
                return Some(Ty::Param(*pid));
            }
        }
        let scope_mod = match module {
            Some(m) => {
                if !self.p.modules.contains_key(&m.name) {
                    self.err(Diag::new("E106", m.span, format!("unknown module '{}'", m.name)));
                    return None;
                }
                m.name.clone()
            }
            None => self.cx.module.clone(),
        };
        let found = if module.is_some() { self.p.modules[&scope_mod].types.get(n).copied() } else { self.p.lookup_type(&scope_mod, n) };
        match found {
            Some(TypeDef::Adt(id)) => {
                let k = self.p.adt(id).params.len();
                let a = fresh(self, k);
                if a.len() != k {
                    self.err(Diag::new("E420", name.span, format!("'{}' takes {} type argument(s), got {}", n, k, a.len())));
                    return None;
                }
                Some(Ty::Adt(id, a))
            }
            Some(TypeDef::Alias(id)) => {
                let al = self.p.aliases[id as usize].clone();
                let a = fresh(self, al.params.len());
                Some(subst_list(&al.ty, &al.params, &a))
            }
            Some(TypeDef::Trait(_)) => {
                self.err(Diag::new("E401", name.span, format!("'{}' is a trait, not a type", n)));
                None
            }
            None => {
                unknown_type(self.p, self.diags, &scope_mod, name);
                None
            }
        }
    }

    fn generic_scope(&self) -> GScope {
        // generic parameters visible in the current function: recover from the FnDef by name
        let mut gs = vec![];
        if let Some(fd) = self.cx.fn_id.map(|f| self.p.func(f)) {
            for pid in &fd.tparams {
                gs.push((self.p.params[*pid as usize].name.clone(), *pid));
            }
        }
        gs
    }

    fn struct_lit(&mut self, e: &Expr, module: Option<&Ident>, name: &Ident, targs: &[TypeExpr], fields: &[(Ident, Expr)], hint: Option<&Ty>) -> Ty {
        let Some(ty) = self.type_of_path(module, name, targs) else {
            for (_, v) in fields {
                self.expr(v, &Exp::Infer);
            }
            return Ty::Err;
        };
        let Ty::Adt(id, _) = &ty else {
            self.err(Diag::new("E401", name.span, format!("{} is not a struct", self.tstr(&ty))));
            for (_, v) in fields {
                self.expr(v, &Exp::Infer);
            }
            return Ty::Err;
        };
        let id = *id;
        let a = self.p.adt(id).clone();
        if a.is_enum() {
            let mut d = Diag::new("E401", name.span, format!("{} is an enum; construct a variant like {}.{}(...)", a.name, a.name, a.variants().first().map(|v| v.0.clone()).unwrap_or_default()));
            if let Some(v) = a.variants().first() {
                d = d.fix(format!("{}.{}", a.name, v.0), name.span);
            }
            self.err(d);
            for (_, v) in fields {
                self.expr(v, &Exp::Infer);
            }
            return Ty::Err;
        }
        let ty = self.with_hint_args(ty, hint.map(|h| self.res(h)).as_ref());
        let Ty::Adt(_, args) = &ty else { unreachable!() };
        let args = args.clone();
        let mut seen = HashSet::default();
        for (f, v) in fields {
            if !seen.insert(f.name.clone()) {
                self.err(Diag::new("E108", f.span, format!("field '{}' given twice", f.name)));
            }
            match a.fields().iter().position(|(n, _)| *n == f.name) {
                Some(i) => {
                    let ft = subst_list(&a.fields()[i].1, &a.params, &args);
                    self.expr(v, &Exp::Want(ft));
                }
                None => {
                    let mut d = Diag::new("E104", f.span, format!("type {} has no field '{}'", a.name, f.name));
                    if let Some(s) = closest(&f.name, a.fields().iter().map(|(n, _)| n.as_str())) {
                        d = d.fix(s, f.span);
                    }
                    self.err(d);
                    self.expr(v, &Exp::Infer);
                }
            }
        }
        let missing: Vec<String> = a.fields().iter().filter(|(n, _)| !seen.contains(n)).map(|(n, _)| n.clone()).collect();
        if !missing.is_empty() {
            let ins: Vec<String> = missing.iter().map(|m| format!("{}: ...", m)).collect();
            let at = Span::new(e.span.file, e.span.hi - 1, e.span.hi - 1);
            let sep = if fields.is_empty() { "" } else { ", " };
            self.err(Diag::new("E410", e.span, format!("missing field(s) {} in {}{{}}", missing.join(", "), a.name)).fix(format!("{}{}", sep, ins.join(", ")), at));
        }
        ty
    }

    /// Types the expression before a `.name` or an index. A function without parameters there is
    /// called: `input.lines` is `input().lines()`.
    fn receiver(&mut self, base: &Expr) -> Ty {
        let t = self.expr(base, &Exp::Infer);
        let t = self.res(&t);
        if let (Ty::Fn(f), Some(ValRef::Fn { fid, .. })) = (&t, self.cx.values.get(&base.id).cloned()) {
            if f.params.is_empty() {
                self.cx.values.remove(&base.id);
                let r = self.direct_call(base, fid, &[], None);
                self.cx.ty.insert(base.id, r.clone());
                self.info.autocalls.insert(base.id);
                let r = self.res(&r);
                return self.settle(r);
            }
        }
        self.settle(t)
    }

    /// Does a value of type `t` have a method `name`? (Then `x.name` is a call.)
    fn has_method(&self, t: &Ty, name: &str) -> bool {
        if matches!(t, Ty::Err | Ty::Var(_)) {
            return false;
        }
        if matches!(name, "copy" | "to_state" | "restored") || name == "abs" && t.is_numeric() {
            return true;
        }
        if let Ty::Param(pid) = t {
            return self.p.params[*pid as usize].bounds.iter().any(|b| matches!(b, Bound::Trait(t) if self.p.trait_has_method(*t, name).is_some()));
        }
        let is_method = |k: TyKey| self.p.methods_for(k, name).iter().any(|f| self.p.func(*f).self_mode.is_some());
        t.key().is_some_and(|k| is_method(k) || k == TyKey::Vec && is_method(TyKey::Slice))
    }

    fn field(&mut self, e: &Expr, base: &Expr, f: &Ident, hint: Option<&Ty>) -> Ty {
        // module member: math.pi
        if let ExprKind::Ident(_) = base.kind {
            if let Some(Res::Module(m)) = self.p.res.get(&base.id).cloned() {
                match self.p.modules.get(&m).and_then(|s| s.values.get(&f.name)).copied() {
                    Some(ValDef::Const(c)) => {
                        self.private_check(&f.name, &m, f.span);
                        self.cx.values.insert(e.id, ValRef::Const(c));
                        return self.const_ty(c);
                    }
                    Some(ValDef::Fn(fid)) => return self.fn_value(e, fid, None),
                    None => {
                        let cands: Vec<String> = self.p.modules.get(&m).map(|s| s.values.keys().filter(|k| !k.starts_with('_')).cloned().collect()).unwrap_or_default();
                        let mut d = Diag::new("E101", f.span, format!("module '{}' has no '{}'", m, f.name));
                        if let Some(s) = closest(&f.name, cands.iter().map(|s| s.as_str())) {
                            d = d.fix(s, f.span);
                        }
                        self.err(d);
                        return Ty::Err;
                    }
                }
            }
        }
        let bt = self.receiver(base);
        let is_field = matches!(&bt, Ty::Adt(id, _) if self.p.adt(*id).fields().iter().any(|(n, _)| *n == f.name));
        if !is_field && self.has_method(&bt, &f.name) {
            // `x.len` is `x.len()`
            self.info.autocalls.insert(e.id);
            return self.method_on(e, base, bt, f, &[], hint);
        }
        match &bt {
            Ty::Adt(id, args) if !self.p.adt(*id).is_enum() => {
                let a = self.p.adt(*id).clone();
                match a.fields().iter().position(|(n, _)| *n == f.name) {
                    Some(i) => {
                        self.info.fields.insert(e.id, i);
                        subst_list(&a.fields()[i].1, &a.params, args)
                    }
                    None => {
                        let mut d = Diag::new("E104", f.span, format!("type {} has no field '{}'", a.name, f.name));
                        if let Some(s) = closest(&f.name, a.fields().iter().map(|(n, _)| n.as_str())) {
                            d = d.fix(s, f.span);
                        }
                        self.err(d);
                        Ty::Err
                    }
                }
            }
            Ty::Err => Ty::Err,
            Ty::Var(_) => {
                self.cx.reported_infer = true;
                self.err(Diag::new("E405", base.span, "cannot infer the type of this expression"));
                Ty::Err
            }
            other => {
                let ts = self.tstr(other);
                let mut d = Diag::new("E419", f.span, format!("{} has no field or method '{}'", ts, f.name));
                let mut names = other.key().map(|k| self.p.method_names(k)).unwrap_or_default();
                if matches!(other, Ty::Vec(_)) {
                    names.extend(self.p.method_names(TyKey::Slice));
                }
                names.retain(|n| !n.starts_with('_'));
                if matches!(f.name.as_str(), "length" | "size" | "count") && names.iter().any(|n| n == "len") {
                    d = d.fix("len", f.span);
                } else if let Some(s) = closest(&f.name, names.iter().map(|s| s.as_str())) {
                    d = d.fix(s, f.span);
                }
                self.err(d);
                Ty::Err
            }
        }
    }

    fn index(&mut self, e: &Expr, base: &Expr, idx: &Expr) -> Ty {
        let bt = self.receiver(base);
        if let ExprKind::Range(lo, hi) = &idx.kind {
            for x in [lo, hi].into_iter().flatten() {
                self.expr(x, &Exp::Exact(I64));
            }
            self.cx.ty.insert(idx.id, I64);
            return match &bt {
                Ty::Vec(t) => {
                    self.info.index.insert(e.id, IndexKind::VecRange);
                    Ty::Slice(t.clone())
                }
                Ty::Slice(t) => {
                    self.info.index.insert(e.id, IndexKind::SliceRange);
                    Ty::Slice(t.clone())
                }
                Ty::Str => {
                    self.info.index.insert(e.id, IndexKind::StrRange);
                    Ty::Str
                }
                Ty::Err => Ty::Err,
                other => {
                    let ts = self.tstr(other);
                    self.err(Diag::new("E419", base.span, format!("{} cannot be sliced", ts)));
                    Ty::Err
                }
            };
        }
        match &bt {
            Ty::Vec(t) => {
                self.expr(idx, &Exp::Exact(I64));
                self.info.index.insert(e.id, IndexKind::Vec);
                (**t).clone()
            }
            Ty::Slice(t) => {
                self.expr(idx, &Exp::Exact(I64));
                self.info.index.insert(e.id, IndexKind::Slice);
                (**t).clone()
            }
            Ty::Str => {
                self.expr(idx, &Exp::Exact(I64));
                self.info.index.insert(e.id, IndexKind::Str);
                U8
            }
            Ty::Map(k, v) => {
                self.expr(idx, &Exp::Exact((**k).clone()));
                self.info.index.insert(e.id, IndexKind::Map);
                (**v).clone()
            }
            Ty::Err => {
                self.expr(idx, &Exp::Infer);
                Ty::Err
            }
            Ty::Var(_) => {
                self.cx.reported_infer = true;
                self.err(Diag::new("E405", base.span, "cannot infer the type of this expression"));
                Ty::Err
            }
            other => {
                self.expr(idx, &Exp::Infer);
                let ts = self.tstr(other);
                let mut d = Diag::new("E419", base.span, format!("{} is not indexable", ts));
                if matches!(other, Ty::Opt(_)) {
                    let src = self.src(base.span);
                    d = d.fix(format!("{}.unwrap()", src), base.span);
                }
                self.err(d);
                Ty::Err
            }
        }
    }

    fn view_src(&mut self, src: &Expr) -> (Ty, ViewKind) {
        let t = self.expr(src, &Exp::Infer);
        let t = self.res(&t);
        if matches!(&src.kind, ExprKind::Index(_, i) if matches!(i.kind, ExprKind::Range(..))) {
            return match t {
                Ty::Slice(_) => (t, ViewKind::Slice { range: true }),
                Ty::Err => (Ty::Err, ViewKind::Place),
                _ => {
                    self.err(Diag::new("E419", src.span, "only Vec and slice ranges can be viewed; for Str use a local: s := text[a..b]"));
                    (Ty::Err, ViewKind::Place)
                }
            };
        }
        match &t {
            Ty::Lock(inner) => ((**inner).clone(), ViewKind::Lock),
            Ty::Vec(x) | Ty::Slice(x) => {
                if !src.is_place() {
                    self.err(Diag::new("E418", src.span, "a view source must be a variable, field or element"));
                }
                (Ty::Slice(x.clone()), ViewKind::Slice { range: false })
            }
            _ => {
                if !src.is_place() {
                    self.err(Diag::new("E418", src.span, "a view source must be a variable, field or element; bind it first: x := ..."));
                }
                (t, ViewKind::Place)
            }
        }
    }

    // ------------------------------------------------------------------ calls

    fn check_args(&mut self, callee_name: &str, call_span: Span, params: &[(Mode, Ty)], args: &[Arg]) {
        if params.len() != args.len() {
            self.err(Diag::new("E402", call_span, format!("{} takes {} argument(s), got {}", callee_name, params.len(), args.len())));
        }
        for (i, a) in args.iter().enumerate() {
            match params.get(i) {
                // `mut v` with `v: Vec<T>` may be passed as `mut []T` (§6); no other coercion
                // applies to a place passed for writing.
                Some((Mode::Mut, t)) if matches!(t, Ty::Slice(_)) => {
                    self.expr(&a.expr, &Exp::Want(t.clone()));
                }
                Some((Mode::Mut, t)) => {
                    self.expr(&a.expr, &Exp::Exact(t.clone()));
                }
                Some((_, t)) => {
                    self.expr(&a.expr, &Exp::Want(t.clone()));
                }
                None => {
                    self.expr(&a.expr, &Exp::Infer);
                }
            }
        }
    }

    fn instantiate(&mut self, fid: FnId) -> Vec<Ty> {
        let n = self.p.func(fid).tparams.len();
        (0..n).map(|_| self.cx.inf.fresh(VK::Any)).collect()
    }

    fn sig_of(&self, fid: FnId, targs: &[Ty]) -> (Vec<(Mode, Ty)>, Ty) {
        let fd = self.p.func(fid);
        let ps = fd.params.iter().map(|p| (p.mode, subst_list(&p.ty, &fd.tparams, targs))).collect();
        (ps, subst_list(&fd.full_ret(), &fd.tparams, targs))
    }

    fn direct_call(&mut self, e: &Expr, fid: FnId, args: &[Arg], hint: Option<&Ty>) -> Ty {
        let fd = self.p.func(fid).clone();
        self.private_check(&fd.name, &fd.module, e.span);
        let targs = self.instantiate(fid);
        let (ps, ret) = self.sig_of(fid, &targs);
        // let the expected type inform generic results before checking arguments
        if let Some(h) = hint {
            if ret.has_vars() {
                let snap = self.cx.inf.clone();
                if !self.cx.inf.unify(&ret, h) {
                    self.cx.inf = snap;
                }
            }
        }
        self.check_args(&fd.qual_name(), e.span, &ps, args);
        self.push_bounds(&fd.tparams, &targs, e.span);
        self.cx.calls.insert(e.id, Callee::Fn { fid, targs, slice_recv: false });
        ret
    }

    fn call(&mut self, e: &Expr, callee: &Expr, args: &[Arg], hint: Option<&Ty>) -> Ty {
        match &callee.kind {
            ExprKind::Ident(_) => match self.p.res.get(&callee.id).cloned() {
                Some(Res::Fn(fid)) => return self.direct_call(e, fid, args, hint),
                Some(Res::Prim(t)) => {
                    if args.len() != 1 {
                        self.err(Diag::new("E402", e.span, format!("{}(x) takes one argument", self.p.ty_str(&t))));
                    }
                    for a in args {
                        // An integer literal takes the target type (so `u8(300)` is a compile-time
                        // E401); a float literal only a float target (`i64(2.9)` converts).
                        let ae = if is_lit(&a.expr) && t.is_numeric() && (!is_float_lit(&a.expr) || matches!(t, Ty::Float(_))) { Exp::Exact(t.clone()) } else { Exp::Infer };
                        let at = self.expr(&a.expr, &ae);
                        let at = self.res(&at);
                        let ok = at.is_numeric() || at.is_err() || self.cx.inf.kind(&at).is_some();
                        if !ok || !t.is_numeric() {
                            let ts = self.tstr(&at);
                            self.err(Diag::new("E401", a.expr.span, format!("cannot convert {} to {}", ts, self.p.ty_str(&t))));
                        }
                    }
                    self.cx.calls.insert(e.id, Callee::Conv(t.clone()));
                    return t;
                }
                Some(Res::Local(_)) => {}
                Some(Res::Err) | None => {
                    for a in args {
                        self.expr(&a.expr, &Exp::Infer);
                    }
                    return Ty::Err;
                }
                Some(Res::Const(_)) | Some(Res::Module(_)) => {
                    let src = self.src(callee.span);
                    self.err(Diag::new("E406", callee.span, format!("'{}' is not a function", src)));
                    for a in args {
                        self.expr(&a.expr, &Exp::Infer);
                    }
                    return Ty::Err;
                }
            },
            ExprKind::TypePath { module, name, args: targs, variant } => {
                let r = self.variant_ref(callee, module.as_ref(), name, targs, variant.as_ref(), hint);
                return match r {
                    Some((ty, idx, payload)) => {
                        self.cx.ty.insert(callee.id, ty.clone());
                        let vn = variant.as_ref().unwrap_or(name).name.clone();
                        if payload.is_empty() {
                            self.err(Diag::new("E402", e.span, format!("variant {} takes no values", vn)).fix(vn.clone(), e.span));
                        }
                        let ps: Vec<(Mode, Ty)> = payload.into_iter().map(|t| (Mode::Own, t)).collect();
                        self.check_args(&vn, e.span, &ps, args);
                        self.cx.calls.insert(e.id, Callee::Variant { ty: ty.clone(), idx });
                        ty
                    }
                    None => {
                        for a in args {
                            self.expr(&a.expr, &Exp::Infer);
                        }
                        Ty::Err
                    }
                };
            }
            _ => {}
        }
        // call through a function value
        let ct = self.expr(callee, &Exp::Infer);
        match self.res(&ct) {
            Ty::Fn(f) => {
                let ps: Vec<(Mode, Ty)> = f.params.iter().map(|(m, t)| (Mode::from(*m), t.clone())).collect();
                let src = self.src(callee.span);
                self.check_args(&src, e.span, &ps, args);
                self.cx.calls.insert(e.id, Callee::Indirect);
                f.ret.clone()
            }
            Ty::Err => {
                for a in args {
                    self.expr(&a.expr, &Exp::Infer);
                }
                Ty::Err
            }
            other => {
                let src = self.src(callee.span);
                let ts = self.tstr(&other);
                self.err(Diag::new("E406", callee.span, format!("'{}' is not a function (it is {})", trunc(&src), ts)));
                for a in args {
                    self.expr(&a.expr, &Exp::Infer);
                }
                Ty::Err
            }
        }
    }

    fn method_call(&mut self, e: &Expr, recv: &Expr, name: &Ident, args: &[Arg], hint: Option<&Ty>) -> Ty {
        // module function: math.sqrt(x)
        if let ExprKind::Ident(_) = recv.kind {
            if let Some(Res::Module(m)) = self.p.res.get(&recv.id).cloned() {
                return match self.p.modules.get(&m).and_then(|s| s.values.get(&name.name)).copied() {
                    Some(ValDef::Fn(fid)) => self.direct_call(e, fid, args, hint),
                    Some(ValDef::Const(_)) => {
                        self.err(Diag::new("E406", name.span, format!("'{}.{}' is a constant, not a function", m, name.name)));
                        Ty::Err
                    }
                    None => {
                        let cands: Vec<String> = self.p.modules.get(&m).map(|s| s.values.keys().filter(|k| !k.starts_with('_')).cloned().collect()).unwrap_or_default();
                        let mut d = Diag::new("E101", name.span, format!("module '{}' has no function '{}'", m, name.name));
                        if let Some(s) = closest(&name.name, cands.iter().map(|s| s.as_str())) {
                            d = d.fix(s, name.span);
                        }
                        self.err(d);
                        for a in args {
                            self.expr(&a.expr, &Exp::Infer);
                        }
                        Ty::Err
                    }
                };
            }
        }
        // static function: Type.f(...)
        if let ExprKind::TypePath { module, name: tname, args: targs, variant: None } = &recv.kind {
            let Some(ty) = self.type_of_path(module.as_ref(), tname, targs) else {
                for a in args {
                    self.expr(&a.expr, &Exp::Infer);
                }
                return Ty::Err;
            };
            self.cx.ty.insert(recv.id, ty.clone());
            return self.static_call(e, &ty, name, args, hint);
        }
        let rt = self.receiver(recv);
        self.method_on(e, recv, rt, name, args, hint)
    }

    /// A method call on a receiver whose type `rt` is known.
    fn method_on(&mut self, e: &Expr, recv: &Expr, rt: Ty, name: &Ident, args: &[Arg], hint: Option<&Ty>) -> Ty {
        // intrinsics
        if name.name == "copy" && args.is_empty() {
            self.cx.copies.push((rt.clone(), e.span));
            self.cx.calls.insert(e.id, Callee::Copy);
            return match &rt {
                Ty::Slice(t) => Ty::Vec(t.clone()),
                _ => rt,
            };
        }
        // `x.to_state()` and `x.restored(text)`, unless the type has its own method of that name
        let own = rt.key().is_some_and(|k| !self.p.methods_for(k, &name.name).is_empty());
        if !own && name.name == "to_state" && args.is_empty() {
            self.cx.states.push((rt.clone(), e.span));
            self.cx.calls.insert(e.id, Callee::ToState);
            return Ty::Str;
        }
        if let (false, "restored", [a]) = (own, name.name.as_str(), args) {
            self.expr(&a.expr, &Exp::Want(Ty::Str));
            self.cx.states.push((rt.clone(), e.span));
            self.cx.calls.insert(e.id, Callee::Restored);
            return rt;
        }
        // `s.contains(b)` with a byte: is it one of the bytes of s?
        if let (Ty::Str, "contains", [a]) = (&rt, name.name.as_str(), args) {
            let at = self.expr(&a.expr, &Exp::Infer);
            if self.res(&at) == U8 {
                if let Some(&fid) = self.p.methods_for(TyKey::Str, "_has").first() {
                    self.cx.calls.insert(e.id, Callee::Fn { fid, targs: vec![], slice_recv: false });
                    return Ty::Bool;
                }
            }
        }
        let numeric = rt.is_numeric() || self.cx.inf.kind(&rt).is_some_and(|k| k != VK::Any);
        if numeric && matches!(name.name.as_str(), "abs" | "min" | "max" | "pow" | "wrap_add" | "wrap_sub" | "wrap_mul") {
            let op: &'static str = match name.name.as_str() {
                "abs" => "abs",
                "min" => "min",
                "max" => "max",
                "wrap_add" => "wrap_add",
                "wrap_sub" => "wrap_sub",
                "wrap_mul" => "wrap_mul",
                _ => "pow",
            };
            if op.starts_with("wrap_") && (matches!(rt, Ty::Float(_)) || self.cx.inf.kind(&rt) == Some(VK::Float)) {
                self.err(Diag::new("E105", name.span, format!("floats have no {} method (wrapping arithmetic is for integers)", op)));
            }
            let ps: Vec<(Mode, Ty)> = match op {
                "abs" => vec![],
                "pow" => vec![(Mode::Read, I64)],
                _ => vec![(Mode::Read, rt.clone())],
            };
            if op == "pow" && (matches!(rt, Ty::Float(_)) || self.cx.inf.kind(&rt) == Some(VK::Float)) {
                self.err(Diag::new("E105", name.span, "floats have no pow method; use math.pow(x, y)").fix(format!("math.pow({}, ...)", self.src(recv.span)), e.span));
            }
            if op == "abs" {
                self.cx.ops.push((rt.clone(), OpClass::Neg, e.span, "abs"));
            }
            for (i, a) in args.iter().enumerate() {
                match ps.get(i) {
                    Some((_, t)) => {
                        let t = t.clone();
                        if op == "pow" {
                            self.expr(&a.expr, &Exp::Exact(t));
                        } else {
                            self.operand(&a.expr, &t);
                        }
                    }
                    None => {
                        self.expr(&a.expr, &Exp::Infer);
                    }
                }
            }
            if ps.len() != args.len() {
                self.err(Diag::new("E402", e.span, format!("{} takes {} argument(s), got {}", name.name, ps.len(), args.len())));
            }
            self.cx.calls.insert(e.id, Callee::Num(op));
            return rt;
        }
        match &rt {
            Ty::Err => {
                for a in args {
                    self.expr(&a.expr, &Exp::Infer);
                }
                return Ty::Err;
            }
            Ty::Var(_) => {
                self.cx.reported_infer = true;
                self.err(Diag::new("E405", recv.span, "cannot infer the type of this expression"));
                for a in args {
                    self.expr(&a.expr, &Exp::Infer);
                }
                return Ty::Err;
            }
            Ty::Param(pid) => {
                // method through a trait bound
                let mut found = None;
                for b in &self.p.params[*pid as usize].bounds {
                    if let Bound::Trait(t) = b {
                        if let Some(m) = self.p.trait_has_method(*t, &name.name) {
                            found = Some(m.clone());
                        }
                    }
                }
                return match found {
                    Some(m) => {
                        let ps: Vec<(Mode, Ty)> = m.params.clone();
                        self.check_args(&name.name, e.span, &ps, args);
                        self.cx.calls.insert(e.id, Callee::Trait { name: name.name.clone() });
                        match &m.err {
                            Some(er) => Ty::Res(Box::new(m.ret.clone()), Box::new(er.clone())),
                            None => m.ret.clone(),
                        }
                    }
                    None => {
                        let pn = self.p.params[*pid as usize].name.clone();
                        self.err(Diag::new("E105", name.span, format!("type parameter {} has no method '{}' (add a trait bound that declares it)", pn, name.name)));
                        for a in args {
                            self.expr(&a.expr, &Exp::Infer);
                        }
                        Ty::Err
                    }
                };
            }
            _ => {}
        }
        let key = match &rt {
            Ty::Var(_) => None,
            t => t.key(),
        }
        .or_else(|| match self.cx.inf.kind(&rt) {
            Some(VK::Int) => Some(TyKey::Int),
            Some(VK::Float) => Some(TyKey::Float),
            _ => None,
        });
        let Some(key) = key else {
            let ts = self.tstr(&rt);
            self.err(Diag::new("E105", name.span, format!("{} has no method '{}'", ts, name.name)));
            for a in args {
                self.expr(&a.expr, &Exp::Infer);
            }
            return Ty::Err;
        };
        let mut cands: Vec<(FnId, bool)> = self.p.methods_for(key, &name.name).iter().map(|f| (*f, false)).collect();
        if key == TyKey::Vec {
            cands.extend(self.p.methods_for(TyKey::Slice, &name.name).iter().map(|f| (*f, true)));
        }
        cands.retain(|(f, _)| !self.cx.is_std || self.p.func(*f).is_std);
        let mut static_only = false;
        let mut chosen = None;
        for (fid, slice_recv) in cands {
            let fd = self.p.func(fid);
            if fd.self_mode.is_none() {
                static_only = true;
                continue;
            }
            let targs = self.instantiate(fid);
            let (_, oty) = fd.owner.clone().unwrap();
            let oty = subst_list(&oty, &fd.tparams, &targs);
            let recv_ty = if slice_recv {
                match &rt {
                    Ty::Vec(x) => Ty::Slice(x.clone()),
                    o => o.clone(),
                }
            } else {
                rt.clone()
            };
            if self.cx.inf.try_unify(&oty, &recv_ty) {
                chosen = Some((fid, targs, slice_recv));
                break;
            }
        }
        let Some((fid, targs, slice_recv)) = chosen else {
            let ts = self.tstr(&rt);
            let mut names = self.p.method_names(key);
            if key == TyKey::Vec {
                names.extend(self.p.method_names(TyKey::Slice));
            }
            names.retain(|n| !n.starts_with('_') || self.cx.is_std);
            let msg = if static_only {
                format!("'{}' is a static function of {}; call it as {}.{}(...)", name.name, ts, type_head(&ts), name.name)
            } else {
                format!("{} has no method '{}'", ts, name.name)
            };
            let mut d = Diag::new("E105", name.span, msg);
            let special = match name.name.as_str() {
                "length" | "size" | "count" => Some("len"),
                "append" | "add" if key == TyKey::Vec => Some("push"),
                "clone" | "dup" => Some("copy"),
                "to_string" | "string" | "str" if key != TyKey::Str => None,
                "has" | "includes" | "contains_key" => Some("contains"),
                "to_upper" | "uppercase" | "to_uppercase" => Some("upper"),
                "to_lower" | "lowercase" | "to_lowercase" => Some("lower"),
                "parse" | "to_int" | "atoi" if key == TyKey::Str => Some("int"),
                _ => None,
            };
            let chan_hint = match (key, name.name.as_str()) {
                (TyKey::Chan, "send") => Some("Chan is the receiving end; send on the Tx it came from"),
                (TyKey::Chan, "close") => Some("a channel closes when its last sender (Tx) is dropped or closed: tx.close()"),
                (TyKey::Tx, "recv") => Some("Tx only sends; receive on the Chan it came from"),
                _ => None,
            };
            if let Some(h) = chan_hint {
                d.msg = format!("{} ({})", d.msg, h);
            } else if let Some(s) = special.map(|s| s.to_string()).or_else(|| closest(&name.name, names.iter().map(|s| s.as_str()))) {
                d = d.fix(s, name.span);
            }
            if matches!(name.name.as_str(), "to_string" | "string" | "str") {
                d = d.fix(format!("\"{{{}}}\"", self.src(recv.span)), e.span).why("Any Show value converts to Str by interpolation: \"{x}\".");
            }
            self.err(d);
            for a in args {
                self.expr(&a.expr, &Exp::Infer);
            }
            return Ty::Err;
        };
        let fd = self.p.func(fid).clone();
        self.private_check(&fd.name, &fd.module, name.span);
        let (ps, ret) = self.sig_of(fid, &targs);
        if let Some(h) = hint {
            if ret.has_vars() {
                let snap = self.cx.inf.clone();
                if !self.cx.inf.unify(&ret, h) {
                    self.cx.inf = snap;
                }
            }
        }
        self.check_args(&fd.qual_name(), e.span, &ps, args);
        self.push_bounds(&fd.tparams, &targs, e.span);
        self.cx.calls.insert(e.id, Callee::Fn { fid, targs, slice_recv });
        ret
    }

    fn static_call(&mut self, e: &Expr, ty: &Ty, name: &Ident, args: &[Arg], hint: Option<&Ty>) -> Ty {
        let key = ty.key();
        let cands: Vec<FnId> = key.map(|k| self.p.methods_for(k, &name.name).to_vec()).unwrap_or_default();
        let mut chosen = None;
        let mut has_method = false;
        for fid in cands {
            let fd = self.p.func(fid);
            if self.cx.is_std && !fd.is_std {
                continue;
            }
            if fd.self_mode.is_some() {
                has_method = true;
                continue;
            }
            let targs = self.instantiate(fid);
            let (_, oty) = fd.owner.clone().unwrap();
            let oty = subst_list(&oty, &fd.tparams, &targs);
            if self.cx.inf.try_unify(&oty, ty) {
                chosen = Some((fid, targs));
                break;
            }
        }
        let Some((fid, targs)) = chosen else {
            let ts = self.tstr(ty);
            let mut d = if has_method {
                Diag::new("E105", name.span, format!("'{}' is a method of {}; call it on a value: x.{}(...)", name.name, ts, name.name))
            } else {
                let mut m = format!("{} has no function '{}'", ts, name.name);
                if key == Some(TyKey::Chan) && name.name == "new" {
                    m.push_str(" (a channel is created from its sender: tx := Tx<T>.new(cap), then rx := tx.receiver())");
                }
                Diag::new("E105", name.span, m)
            };
            if let Some(k) = key {
                let names: Vec<String> = self.p.method_names(k).into_iter().filter(|n| !n.starts_with('_')).collect();
                if let Some(s) = closest(&name.name, names.iter().map(|s| s.as_str())) {
                    d = d.fix(s, name.span);
                }
            }
            self.err(d);
            for a in args {
                self.expr(&a.expr, &Exp::Infer);
            }
            return Ty::Err;
        };
        let fd = self.p.func(fid).clone();
        self.private_check(&fd.name, &fd.module, name.span);
        let (ps, ret) = self.sig_of(fid, &targs);
        if let Some(h) = hint {
            if ret.has_vars() {
                let snap = self.cx.inf.clone();
                if !self.cx.inf.unify(&ret, h) {
                    self.cx.inf = snap;
                }
            }
        }
        self.check_args(&fd.qual_name(), e.span, &ps, args);
        self.push_bounds(&fd.tparams, &targs, e.span);
        self.cx.calls.insert(e.id, Callee::Fn { fid, targs, slice_recv: false });
        ret
    }

    // ------------------------------------------------------------------ match

    fn match_expr(&mut self, e: &Expr, own: bool, mutable: bool, scrut: &Expr, arms: &[Arm], exp: &Exp) -> Ty {
        let _ = (own, mutable);
        let st = self.expr(scrut, &Exp::Infer);
        let st_res = self.res(&st);
        let st_res = self.settle(st_res);
        if let Ty::Var(_) = st_res {
            self.cx.reported_infer = true;
            self.err(Diag::new("E405", scrut.span, "cannot infer the type of the match scrutinee"));
        }
        let mut branch = self.branch_exp(exp);
        let mut result: Option<Ty> = None;
        for arm in arms {
            self.pat(&arm.pat, &st);
            if let Some(g) = &arm.guard {
                self.cond(g);
            }
            let t = self.expr(&arm.body, &branch);
            if let Exp::Infer = branch {
                if self.res(&t) != Ty::Never {
                    branch = Exp::Want(t.clone());
                    result = Some(t);
                }
            } else if self.res(&t) != Ty::Never && result.is_none() {
                result = Some(t);
            }
        }
        // exhaustiveness
        let st_z = self.cx.inf.zonk(&st);
        if !st_z.has_vars() && !st_z.is_err() {
            let rows: Vec<Vec<DPat>> = arms.iter().filter(|a| a.guard.is_none()).flat_map(|a| self.dpat_rows(&a.pat)).collect();
            if let Some(w) = useful(self.p, &rows, &[DPat::Wild], std::slice::from_ref(&st_z)) {
                let ws = render_witness(self.p, &w[0], &st_z);
                let at = Span::new(e.span.file, e.span.hi.saturating_sub(1), e.span.hi.saturating_sub(1));
                self.err(Diag::new("E403", e.span, format!("non-exhaustive match: missing {}", ws)).fix(format!("{} => ...", ws), at));
            }
        }
        match exp {
            Exp::Discard => {
                if result.is_none() && !arms.is_empty() {
                    Ty::Never
                } else {
                    Ty::Unit
                }
            }
            Exp::Want(w) | Exp::Exact(w) => {
                if result.is_none() && !arms.is_empty() {
                    Ty::Never
                } else {
                    w.clone()
                }
            }
            Exp::Infer => result.unwrap_or(if arms.is_empty() { Ty::Unit } else { Ty::Never }),
        }
    }

    fn pat(&mut self, p: &Pat, t: &Ty) {
        self.cx.pat_ty.insert(p.id, t.clone());
        let rt = self.res(t);
        match &p.kind {
            PatKind::Wild => {}
            PatKind::Bind(_) => {
                self.cx.locals.insert(p.id, t.clone());
            }
            PatKind::Int(n) => {
                let ok = matches!(rt, Ty::Int(_) | Ty::Err) || self.cx.inf.kind(&rt) == Some(VK::Int);
                if !ok {
                    let ts = self.tstr(&rt);
                    self.err(Diag::new("E401", p.span, format!("integer pattern on a value of type {}", ts)));
                } else {
                    self.cx.lits.push((t.clone(), *n, p.span));
                }
            }
            PatKind::Byte(_) => {
                if !self.cx.inf.unify(&rt, &U8) {
                    let ts = self.tstr(&rt);
                    self.err(Diag::new("E401", p.span, format!("byte pattern on a value of type {}", ts)));
                }
            }
            PatKind::Str(_) => {
                if !self.cx.inf.unify(&rt, &Ty::Str) {
                    let ts = self.tstr(&rt);
                    self.err(Diag::new("E401", p.span, format!("string pattern on a value of type {}", ts)));
                }
            }
            PatKind::Bool(_) => {
                if !self.cx.inf.unify(&rt, &Ty::Bool) {
                    let ts = self.tstr(&rt);
                    self.err(Diag::new("E401", p.span, format!("bool pattern on a value of type {}", ts)));
                }
            }
            PatKind::Or(alts) => {
                for a in alts {
                    self.pat(a, t);
                }
            }
            PatKind::Variant { enum_name, name, args } => {
                let payload: Option<(usize, Vec<Ty>)> = match &rt {
                    Ty::Opt(inner) => match name.name.as_str() {
                        "None" | "$none" => Some((0, vec![])),
                        "Some" | "$some" => Some((1, vec![(**inner).clone()])),
                        _ => None,
                    },
                    Ty::Res(a, b) => match name.name.as_str() {
                        "Ok" | "$some" => Some((0, vec![(**a).clone()])),
                        "$none" => Some((1, vec![])),
                        "Err" => Some((1, vec![(**b).clone()])),
                        _ => None,
                    },
                    Ty::Adt(id, targs) if self.p.adt(*id).is_enum() => {
                        let a = self.p.adt(*id).clone();
                        if let Some(en) = enum_name {
                            if en.name != a.name {
                                self.err(Diag::new("E110", en.span, format!("pattern names enum {}, but the value is {}", en.name, a.name)).fix(a.name.clone(), en.span));
                            }
                        }
                        a.variants().iter().position(|(n, _)| *n == name.name).map(|i| (i, a.variants()[i].1.iter().map(|x| subst_list(x, &a.params, targs)).collect()))
                    }
                    Ty::Err => {
                        for a in args {
                            self.pat(a, &Ty::Err);
                        }
                        return;
                    }
                    _ if name.name.starts_with('$') => {
                        let ts = self.tstr(&rt);
                        self.err(Diag::new("E401", p.span, format!("`??` and `:=` conditions need an option or result, found {}", ts)));
                        for a in args {
                            self.pat(a, &Ty::Err);
                        }
                        return;
                    }
                    _ => {
                        let ts = self.tstr(&rt);
                        self.err(Diag::new("E401", p.span, format!("variant pattern {} on a value of type {}", name.name, ts)));
                        for a in args {
                            self.pat(a, &Ty::Err);
                        }
                        return;
                    }
                };
                match payload {
                    Some((idx, ps)) => {
                        self.info.pat_variant.insert(p.id, idx);
                        if ps.len() != args.len() {
                            let fix = if ps.is_empty() { name.name.clone() } else { format!("{}({})", name.name, vec!["_"; ps.len()].join(", ")) };
                            self.err(Diag::new("E402", p.span, format!("variant {} has {} value(s), the pattern has {}", name.name, ps.len(), args.len())).fix(fix, p.span));
                        }
                        for (i, a) in args.iter().enumerate() {
                            let at = ps.get(i).cloned().unwrap_or(Ty::Err);
                            self.pat(a, &at);
                        }
                    }
                    None => {
                        let names: Vec<String> = match &rt {
                            Ty::Opt(_) => vec!["Some".into(), "None".into()],
                            Ty::Res(..) => vec!["Ok".into(), "Err".into()],
                            Ty::Adt(id, _) => self.p.adt(*id).variants().iter().map(|(n, _)| n.clone()).collect(),
                            _ => vec![],
                        };
                        let ts = self.tstr(&rt);
                        let mut d = Diag::new("E110", name.span, format!("{} has no variant '{}'", ts, name.name));
                        if let Some(s) = closest(&name.name, names.iter().map(|s| s.as_str())) {
                            d = d.fix(s, name.span);
                        }
                        self.err(d);
                        for a in args {
                            self.pat(a, &Ty::Err);
                        }
                    }
                }
            }
        }
    }

    fn dpat_rows(&self, p: &Pat) -> Vec<Vec<DPat>> {
        dpat_alts(self, p).into_iter().map(|d| vec![d]).collect()
    }
}

fn dpat_alts(c: &Checker, p: &Pat) -> Vec<DPat> {
    match &p.kind {
        PatKind::Wild | PatKind::Bind(_) => vec![DPat::Wild],
        PatKind::Int(n) => vec![DPat::Lit(format!("i{}", n))],
        PatKind::Byte(b) => vec![DPat::Lit(format!("i{}", b))],
        PatKind::Str(s) => vec![DPat::Lit(format!("s{}", s))],
        PatKind::Bool(b) => vec![DPat::Ctor(*b as usize, vec![])],
        PatKind::Or(alts) => alts.iter().flat_map(|a| dpat_alts(c, a)).collect(),
        PatKind::Variant { args, .. } => {
            let Some(idx) = c.info.pat_variant.get(&p.id).copied() else { return vec![DPat::Wild] };
            // cartesian product over or-patterns inside arguments
            let mut acc: Vec<Vec<DPat>> = vec![vec![]];
            for a in args {
                let alts = dpat_alts(c, a);
                let mut next = vec![];
                for prefix in &acc {
                    for al in &alts {
                        let mut v = prefix.clone();
                        v.push(al.clone());
                        next.push(v);
                    }
                }
                acc = next;
            }
            acc.into_iter().map(|v| DPat::Ctor(idx, v)).collect()
        }
    }
}

// ============================================================================ exhaustiveness

#[derive(Clone, Debug, PartialEq)]
pub enum DPat {
    Wild,
    Ctor(usize, Vec<DPat>),
    Lit(String),
}

/// Constructors of a type: Some(list of payload types per constructor) or None if infinite.
fn ctors(p: &Program, t: &Ty) -> Option<Vec<Vec<Ty>>> {
    match t {
        Ty::Bool => Some(vec![vec![], vec![]]),
        Ty::Opt(a) => Some(vec![vec![], vec![(**a).clone()]]),
        Ty::Res(a, b) => Some(vec![vec![(**a).clone()], vec![(**b).clone()]]),
        Ty::Adt(id, args) if p.adt(*id).is_enum() => {
            let a = p.adt(*id);
            Some(a.variants().iter().map(|(_, ps)| ps.iter().map(|x| subst_list(x, &a.params, args)).collect()).collect())
        }
        _ => None,
    }
}

fn specialize(rows: &[Vec<DPat>], c: usize, arity: usize) -> Vec<Vec<DPat>> {
    let mut out = vec![];
    for r in rows {
        match &r[0] {
            DPat::Ctor(k, args) if *k == c => {
                let mut v = args.clone();
                v.resize(arity, DPat::Wild);
                v.extend_from_slice(&r[1..]);
                out.push(v);
            }
            DPat::Wild => {
                let mut v = vec![DPat::Wild; arity];
                v.extend_from_slice(&r[1..]);
                out.push(v);
            }
            _ => {}
        }
    }
    out
}

/// Returns a witness vector (one pattern per column) if `q` is useful with respect to `rows`.
fn useful(p: &Program, rows: &[Vec<DPat>], q: &[DPat], tys: &[Ty]) -> Option<Vec<DPat>> {
    if q.is_empty() {
        return if rows.is_empty() { Some(vec![]) } else { None };
    }
    let t = &tys[0];
    match &q[0] {
        DPat::Ctor(c, args) => {
            let cs = ctors(p, t)?;
            let ps = cs.get(*c)?.clone();
            let rows2 = specialize(rows, *c, ps.len());
            let mut q2 = args.clone();
            q2.resize(ps.len(), DPat::Wild);
            q2.extend_from_slice(&q[1..]);
            let mut tys2 = ps.clone();
            tys2.extend_from_slice(&tys[1..]);
            let w = useful(p, &rows2, &q2, &tys2)?;
            let mut out = vec![DPat::Ctor(*c, w[..ps.len()].to_vec())];
            out.extend_from_slice(&w[ps.len()..]);
            Some(out)
        }
        DPat::Lit(l) => {
            let rows2: Vec<Vec<DPat>> = rows.iter().filter(|r| matches!(&r[0], DPat::Wild) || r[0] == DPat::Lit(l.clone())).map(|r| r[1..].to_vec()).collect();
            let w = useful(p, &rows2, &q[1..], &tys[1..])?;
            let mut out = vec![q[0].clone()];
            out.extend(w);
            Some(out)
        }
        DPat::Wild => {
            let used: HashSet<usize> = rows
                .iter()
                .filter_map(|r| match &r[0] {
                    DPat::Ctor(k, _) => Some(*k),
                    _ => None,
                })
                .collect();
            match ctors(p, t) {
                Some(cs) if used.len() == cs.len() => {
                    for (c, ps) in cs.iter().enumerate() {
                        let rows2 = specialize(rows, c, ps.len());
                        let mut q2 = vec![DPat::Wild; ps.len()];
                        q2.extend_from_slice(&q[1..]);
                        let mut tys2 = ps.clone();
                        tys2.extend_from_slice(&tys[1..]);
                        if let Some(w) = useful(p, &rows2, &q2, &tys2) {
                            let mut out = vec![DPat::Ctor(c, w[..ps.len()].to_vec())];
                            out.extend_from_slice(&w[ps.len()..]);
                            return Some(out);
                        }
                    }
                    None
                }
                cs => {
                    let rows2: Vec<Vec<DPat>> = rows.iter().filter(|r| matches!(&r[0], DPat::Wild)).map(|r| r[1..].to_vec()).collect();
                    let w = useful(p, &rows2, &q[1..], &tys[1..])?;
                    let first = match cs {
                        Some(cs) => {
                            let missing = (0..cs.len()).find(|c| !used.contains(c)).unwrap_or(0);
                            DPat::Ctor(missing, vec![DPat::Wild; cs[missing].len()])
                        }
                        None => DPat::Wild,
                    };
                    let mut out = vec![first];
                    out.extend(w);
                    Some(out)
                }
            }
        }
    }
}

fn render_witness(p: &Program, w: &DPat, t: &Ty) -> String {
    match w {
        DPat::Wild => "_".into(),
        DPat::Lit(l) => l[1..].to_string(),
        DPat::Ctor(c, args) => {
            let (name, ptys): (String, Vec<Ty>) = match t {
                Ty::Bool => ((if *c == 1 { "true" } else { "false" }).into(), vec![]),
                Ty::Opt(a) => {
                    if *c == 0 {
                        ("None".into(), vec![])
                    } else {
                        ("Some".into(), vec![(**a).clone()])
                    }
                }
                Ty::Res(a, b) => {
                    if *c == 0 {
                        ("Ok".into(), vec![(**a).clone()])
                    } else {
                        ("Err".into(), vec![(**b).clone()])
                    }
                }
                Ty::Adt(id, targs) => {
                    let a = p.adt(*id);
                    let (n, ps) = &a.variants()[*c];
                    (n.clone(), ps.iter().map(|x| subst_list(x, &a.params, targs)).collect())
                }
                _ => ("_".into(), vec![]),
            };
            if args.is_empty() {
                name
            } else {
                let inner: Vec<String> = args.iter().zip(ptys.iter().chain(std::iter::repeat(&Ty::Err))).map(|(a, t)| render_witness(p, a, t)).collect();
                format!("{}({})", name, inner.join(", "))
            }
        }
    }
}

// ============================================================================ helpers

fn exp_numeric(hint: Option<&Ty>, c: &Checker) -> Exp {
    match hint.map(|h| c.res(h)) {
        Some(h) if h.is_numeric() => Exp::Exact(h),
        _ => Exp::Infer,
    }
}

fn erase_vars(t: &Ty) -> Ty {
    match t {
        Ty::Var(_) => Ty::Err,
        o => o.map(&mut |c| erase_vars(c)),
    }
}

fn is_lit(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) => true,
        ExprKind::Unary(UnOp::Neg, x) => is_lit(x),
        _ => false,
    }
}

fn is_float_lit(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Float(_) => true,
        ExprKind::Unary(UnOp::Neg, x) => is_float_lit(x),
        _ => false,
    }
}

fn is_none_path(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::TypePath { module: None, name, variant: None, .. } if name.name == "None")
}

pub(crate) fn is_const_expr(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Byte(_) | ExprKind::Bool(_) | ExprKind::Ident(_) => true,
        ExprKind::Str(parts) => parts.iter().all(|p| matches!(p, StrPart::Lit(_))),
        ExprKind::Unary(_, x) => is_const_expr(x),
        ExprKind::Binary(_, a, b) => is_const_expr(a) && is_const_expr(b),
        ExprKind::Field(b, _) => matches!(b.kind, ExprKind::Ident(_)),
        _ => false,
    }
}

fn call_name(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Call { callee, .. } => match &callee.kind {
            ExprKind::Ident(n) => Some(format!("'{}'", n)),
            _ => None,
        },
        ExprKind::MethodCall { name, .. } => Some(format!("'{}'", name.name)),
        _ => None,
    }
}

fn trunc(s: &str) -> String {
    if s.len() > 40 {
        let mut end = 37;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &s[..end])
    } else {
        s.to_string()
    }
}

fn type_head(ts: &str) -> String {
    ts.split('<').next().unwrap_or(ts).to_string()
}

fn capitalize_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn find_block(b: &Block, id: NodeId, f: &dyn Fn(&Expr, NodeId) -> Option<Span>) -> Option<Span> {
    for s in &b.stmts {
        let r = match &s.kind {
            StmtKind::Let { init, .. } => f(init, id),
            StmtKind::Assign { target, value, .. } => f(target, id).or_else(|| f(value, id)),
            StmtKind::While { cond, body } => f(cond, id).or_else(|| find_block(body, id, f)),
            StmtKind::For { iter, body, .. } => f(iter, id).or_else(|| find_block(body, id, f)),
            StmtKind::Assert { cond, .. } => f(cond, id),
            StmtKind::Expr(e) => f(e, id),
        };
        if r.is_some() {
            return r;
        }
    }
    b.tail.as_ref().and_then(|t| f(t, id))
}

/// Calls `f` on every direct child expression (blocks are entered).
pub fn walk_children(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    fn block(b: &Block, f: &mut dyn FnMut(&Expr)) {
        for s in &b.stmts {
            match &s.kind {
                StmtKind::Let { init, .. } => f(init),
                StmtKind::Assign { target, value, .. } => {
                    f(target);
                    f(value)
                }
                StmtKind::While { cond, body } => {
                    f(cond);
                    block(body, f)
                }
                StmtKind::For { iter, body, .. } => {
                    f(iter);
                    block(body, f)
                }
                StmtKind::Assert { cond, .. } => f(cond),
                StmtKind::Expr(e) => f(e),
            }
        }
        if let Some(t) = &b.tail {
            f(t)
        }
    }
    match &e.kind {
        ExprKind::Str(parts) => {
            for p in parts {
                if let StrPart::Expr(x) = p {
                    f(x)
                }
            }
        }
        ExprKind::StructLit { fields, .. } => {
            for (_, v) in fields {
                f(v)
            }
        }
        ExprKind::Field(b, _) => f(b),
        ExprKind::Call { callee, args } => {
            f(callee);
            for a in args {
                f(&a.expr)
            }
        }
        ExprKind::MethodCall { recv, args, .. } => {
            f(recv);
            for a in args {
                f(&a.expr)
            }
        }
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
            f(a);
            f(b)
        }
        ExprKind::AssignExpr { target, value, .. } => {
            f(target);
            f(value)
        }
        ExprKind::Range(a, b) => {
            if let Some(a) = a {
                f(a)
            }
            if let Some(b) = b {
                f(b)
            }
        }
        ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Spawn(a) => f(a),
        ExprKind::If { cond, then, els } => {
            f(cond);
            block(then, f);
            if let Some(e) = els {
                f(e)
            }
        }
        ExprKind::Match { scrut, arms, .. } => {
            f(scrut);
            for a in arms {
                if let Some(g) = &a.guard {
                    f(g)
                }
                f(&a.body)
            }
        }
        ExprKind::Block(b) | ExprKind::Unsafe { body: b, .. } => block(b, f),
        ExprKind::View { src, body, .. } => {
            f(src);
            block(body, f)
        }
        ExprKind::Return(Some(v)) => f(v),
        ExprKind::VecLit(es) => {
            for x in es {
                f(x)
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use crate::driver::testutil::*;
    use crate::types::Ty;

    /// Types of the `:=` locals at the top level of the user file's function bodies.
    fn local_types(src: &str) -> Vec<String> {
        use crate::ast::{ItemKind, StmtKind};
        let (c, codes) = check_src(src);
        assert!(codes.is_empty(), "{:?}", codes);
        let fi = c.program.sm.files.iter().position(|f| f.path == "t.kl").unwrap();
        let mut v = vec![];
        for item in &c.program.files[fi].items {
            if let ItemKind::Fn(fd) = &item.kind {
                for st in &fd.body.stmts {
                    if let StmtKind::Let { bind, .. } = &st.kind {
                        v.push(c.program.ty_str(&c.info.locals[&bind.id]));
                    }
                }
            }
        }
        v.sort();
        v
    }

    #[test]
    fn literals_default_to_i64_and_f64() {
        let ts = local_types("fn main() {\n  a := 1\n  b := 2.5\n  c := \"s\"\n}\n");
        assert_eq!(ts, vec!["Str", "f64", "i64"]);
    }

    #[test]
    fn context_fixes_literal_types() {
        let ts = local_types("fn f(x u8) u8 { x }\nfn main() {\n  a := f(7)\n  b := u16(3) + 4\n}\n");
        assert!(ts.contains(&"u8".to_string()) && ts.contains(&"u16".to_string()), "{:?}", ts);
        // an out-of-range literal for the context is E401
        assert_eq!(check_src("fn f(x u8) u8 { x }\nfn main() { print(f(300)) }\n").1, vec!["E401"]);
    }

    #[test]
    fn generic_calls_infer_type_arguments() {
        let ts = local_types("fn first<T>(v Vec<T>) ?T { v.get(0) }\nfn main() {\n  a := first([\"x\"])\n  b := first([1.5])\n}\n");
        assert!(ts.contains(&"?Str".to_string()) && ts.contains(&"?f64".to_string()), "{:?}", ts);
    }

    #[test]
    fn coercions_into_options_and_results() {
        let (_, codes) = check_src("fn f(x i64) ?i64 { if x > 0 { return x }\n None }\nfn g() i64 !Error { 3 }\nfn main() { print(f(1)) }\n");
        assert!(codes.is_empty(), "{:?}", codes);
        assert_eq!(check_src("fn f(x ?i64) i64 { x }\nfn main() { }\n").1, vec!["E421"]);
    }

    #[test]
    fn numeric_types_never_mix() {
        assert_eq!(check_src("fn main() {\n  a := 1\n  b := 1.0\n  print(a + b)\n}\n").1, vec!["E408"]);
        assert_eq!(check_src("fn main() {\n  a := u8(1)\n  b := 2\n  print(a + i64(b))\n}\n").1, vec!["E408"]);
    }

    #[test]
    fn matches_are_exhaustive() {
        let src = "enum C { R, G }\nfn f(c C) i64 {\n  match c {\n    R => 1\n  }\n}\nfn main() { }\n";
        assert_eq!(check_src(src).1, vec!["E403"]);
        let ok = "enum C { R, G }\nfn f(c ?C) i64 {\n  match c {\n    Some(R) => 1\n    Some(G) => 2\n    None => 0\n  }\n}\nfn main() { }\n";
        assert!(check_src(ok).1.is_empty());
    }

    #[test]
    fn question_mark_needs_a_compatible_return() {
        assert_eq!(check_src("fn f(s Str) i64 { s.int()? }\nfn main() { }\n").1, vec!["E404"]);
        assert!(check_src("fn f(s Str) ?i64 { n := s.int()?\n n + 1 }\nfn main() { }\n").1.is_empty());
        assert!(check_src("fn f() Str !Error +fs { fs.read(\"x\")? }\nfn main() { }\n").1.is_empty());
    }

    #[test]
    fn ignored_results_are_errors() {
        assert_eq!(check_src("fn f() i64 !Error { 1 }\nfn main() { f() }\n").1, vec!["E412"]);
    }

    #[test]
    fn bounds_are_checked_at_instantiation() {
        let src = "struct P { x Vec<i64> }\nfn m<T: Ord>(a T) T { a.copy() }\nfn main() { m(P{x: []}) }\n";
        assert!(check_src(src).1.contains(&"E407"));
        // structs of ordered fields are ordered (field by field)
        let src = "struct P { x i64 }\nfn m<T: Ord>(a T) T { a.copy() }\nfn main() { m(P{x: 1}) }\n";
        assert!(check_src(src).1.is_empty());
    }

    #[test]
    fn recursive_types_are_boxed() {
        let (c, codes) = check_src("enum T { Leaf, Node(T, i64, T) }\nfn main() { }\n");
        assert!(codes.is_empty());
        let id = c.program.adts.iter().position(|a| a.name == "T").unwrap();
        assert_eq!(c.info.boxed[id][1], vec![true, false, true]);
        let _ = Ty::Unit;
    }
}
