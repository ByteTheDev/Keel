//! Finds what source positions refer to: one name for editor hover and go-to-definition,
//! or every name in the program for find-references and rename.
use crate::ast::*;
use crate::driver::Checked;
use crate::iface;
use crate::resolve::{FnDef, Res, TypeDef, ValDef};
use crate::span::Span;
use crate::typeck::{Callee, ValRef};
use crate::types::Ty;
use crate::map::{HashMap, HashSet};

/// The name under the cursor, a one-declaration description and where it is declared.
#[derive(Clone, Debug)]
pub struct Hit {
    pub span: Span,
    pub text: String,
    pub doc: Option<String>,
    pub def: Option<Span>,
}

/// What a name stands for. Two names are the same thing when their symbols are equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sym {
    /// A parameter or local, by binder.
    Local(NodeId),
    /// Anything declared by name, by the span of that name.
    Def(Span),
    /// Modules, effects and built-ins: known, but declared nowhere.
    Other,
}

/// One name written in a user file. Names that do not resolve have none.
#[derive(Clone, Debug)]
pub struct Occ {
    pub span: Span,
    pub name: String,
    pub sym: Sym,
    /// This is the name in the declaration itself.
    pub decl: bool,
}

/// Every resolved name in the user files, in a deterministic order.
pub fn occurrences(c: &Checked) -> Vec<Occ> {
    let p = &c.program;
    let mut occs = vec![];
    let mut binders = HashMap::default();
    for f in p.files.iter().filter(|f| !p.sm.file(f.file).is_std) {
        for it in &f.items {
            let mut n = Nav { c, module: &f.module, at: None, binders, hit: None, occs, generics: vec![] };
            n.item(it);
            (occs, binders) = (n.occs, n.binders);
        }
    }
    let mut seen = HashSet::default();
    occs.retain(|o| seen.insert((o.span, o.sym)));
    occs
}

/// The name at byte `at` of source file `file`. A `Point{x}` shorthand means the local `x`.
pub fn occurrence_at(occs: &[Occ], file: u32, at: u32) -> Option<&Occ> {
    let on = |o: &&Occ| o.span.file == file && o.span.lo <= at && at <= o.span.hi;
    occs.iter().filter(on).find(|o| o.sym != Sym::Other).or_else(|| occs.iter().find(on))
}

/// Is the name really written at this span? Sugar (`x in v`, `x!`) calls methods unwritten.
pub fn written(c: &Checked, o: &Occ) -> bool {
    c.program.sm.file(o.span.file).src.get(o.span.lo as usize..o.span.hi as usize) == Some(o.name.as_str())
}

/// Every place the name at `at` is written, in all user files.
pub fn references(c: &Checked, file: u32, at: u32, include_declaration: bool) -> Vec<Span> {
    let occs = occurrences(c);
    let Some(sym) = occurrence_at(&occs, file, at).map(|o| o.sym).filter(|s| *s != Sym::Other) else {
        return vec![];
    };
    occs.iter().filter(|o| o.sym == sym && (include_declaration || !o.decl) && written(c, o)).map(|o| o.span).collect()
}

/// Looks up the name at byte `at` of source file `file`.
pub fn find(c: &Checked, file: u32, at: u32) -> Option<Hit> {
    let f = c.program.files.iter().find(|f| f.file == file)?;
    let it = f.items.iter().find(|it| it.span.lo <= at && at <= it.span.hi)?;
    let mut n = Nav { c, module: &f.module, at: Some(at), binders: HashMap::default(), hit: None, occs: vec![], generics: vec![] };
    n.item(it);
    n.hit
}

struct Nav<'a> {
    c: &'a Checked,
    module: &'a str,
    /// The cursor to describe, or `None` to collect every name.
    at: Option<u32>,
    /// Declaration of every local seen so far; locals are declared before use.
    binders: HashMap<NodeId, Span>,
    hit: Option<Hit>,
    occs: Vec<Occ>,
    /// Type parameters in scope (collecting only).
    generics: Vec<(String, Span)>,
}

impl<'a> Nav<'a> {
    /// Is the name at `s` of interest?
    fn on(&self, s: Span) -> bool {
        s.lo < s.hi && self.at.is_none_or(|at| self.hit.is_none() && s.lo <= at && at <= s.hi)
    }

    fn collecting(&self) -> bool {
        self.at.is_none()
    }

    /// Notes a name while collecting. `$` names are made up by the parser.
    fn record(&mut self, span: Span, name: &str, sym: Sym, decl: bool) {
        if self.collecting() && span.lo < span.hi && name != "_" && !name.starts_with('$') {
            self.occs.push(Occ { span, name: name.into(), sym, decl });
        }
    }

    fn refer(&mut self, name: &Ident, sym: Sym) {
        self.record(name.span, &name.name, sym, false);
    }

    fn declare(&mut self, name: &Ident) {
        self.record(name.span, &name.name, Sym::Def(name.span), true);
    }

    /// The declaring name of a trait or type alias, which have no span of their own.
    fn item_name(&self, module: &str, name: &str) -> Option<Span> {
        self.c.program.files.iter().filter(|f| f.module == module).flat_map(|f| &f.items).find_map(|it| match &it.kind {
            ItemKind::Trait(t) if t.name.name == name => Some(t.name.span),
            ItemKind::Alias(a) if a.name.name == name => Some(a.name.span),
            _ => None,
        })
    }

    fn type_sym(&self, t: TypeDef) -> Sym {
        let p = &self.c.program;
        let span = match t {
            TypeDef::Adt(id) => Some(p.adts[id as usize].span),
            TypeDef::Trait(id) => {
                let t = &p.traits[id as usize];
                self.item_name(&t.module, &t.name)
            }
            // aliases keep no name: find it through the scope that holds it
            TypeDef::Alias(_) => p.modules.iter().find_map(|(m, s)| {
                let name = s.types.iter().find(|(_, d)| **d == t)?.0;
                self.item_name(m, name)
            }),
        };
        span.map_or(Sym::Other, Sym::Def)
    }

    /// The name of variant `name` of the enum `t`; built-in options and results have none.
    fn variant_sym(&self, t: &Ty, name: &str) -> Sym {
        let p = &self.c.program;
        let Ty::Adt(id, _) = t else { return Sym::Other };
        match &p.item(p.adts[*id as usize].loc).kind {
            ItemKind::Enum(e) => e.variants.iter().find(|(v, _)| v.name == name).map_or(Sym::Other, |(v, _)| Sym::Def(v.span)),
            _ => Sym::Other,
        }
    }

    /// A variant the type checker did not see, if only one enum has it.
    fn unchecked_variant(&mut self, name: &Ident) {
        if let [(id, _)] = self.c.program.lookup_variants(self.module, &name.name)[..] {
            let sym = self.variant_sym(&Ty::Adt(id, vec![]), &name.name);
            self.refer(name, sym);
        }
    }

    /// The field `name` of the value computed by expression `base`.
    fn struct_field(&mut self, base: NodeId, name: &Ident) {
        if let Some(Ty::Adt(id, _)) = self.c.info.ty.get(&base) {
            self.adt_field(*id, name);
        }
    }

    fn adt_field(&mut self, id: u32, name: &Ident) {
        let p = &self.c.program;
        if let ItemKind::Struct(s) = &p.item(p.adts[id as usize].loc).kind {
            if let Some((f, _)) = s.fields.iter().find(|(f, _)| f.name == name.name) {
                self.refer(name, Sym::Def(f.span));
            }
        }
    }

    /// `T.name` where `base` has the type parameter `T`: the method of one of its bounds.
    fn trait_method(&mut self, base: NodeId, name: &Ident) {
        let p = &self.c.program;
        let Some(Ty::Param(id)) = self.c.info.ty.get(&base) else { return };
        let found = p.params[*id as usize].bounds.iter().find_map(|b| match b {
            crate::resolve::Bound::Trait(t) if p.trait_has_method(*t, &name.name).is_some() => Some(&p.traits[*t as usize]),
            _ => None,
        });
        let Some(t) = found else { return };
        let span = p.files.iter().filter(|f| f.module == t.module).flat_map(|f| &f.items).find_map(|it| match &it.kind {
            ItemKind::Trait(d) if d.name.name == t.name => d.methods.iter().find(|m| m.name.name == name.name).map(|m| m.name.span),
            _ => None,
        });
        if let Some(span) = span {
            self.refer(name, Sym::Def(span));
        }
    }

    fn effects(&mut self, effects: &[Ident]) {
        effects.iter().for_each(|e| self.refer(e, Sym::Other));
    }

    fn generic_params(&mut self, gs: &[GParam]) {
        if !self.collecting() {
            return;
        }
        for g in gs {
            self.declare(&g.name);
            self.generics.push((g.name.name.clone(), g.name.span));
        }
        for b in gs.iter().flat_map(|g| &g.bounds) {
            match self.c.program.lookup_type(self.module, &b.name) {
                Some(t) => {
                    let sym = self.type_sym(t);
                    self.refer(b, sym)
                }
                None if ["Eq", "Ord", "Hash", "Show", "Copy"].contains(&b.name.as_str()) => self.refer(b, Sym::Other),
                None => {}
            }
        }
    }

    fn set(&mut self, span: Span, text: String, def: Option<Span>) {
        self.hit = Some(Hit { span, text, doc: None, def });
    }

    fn declared(&mut self, span: Span, loc: Option<(usize, usize)>, fallback: impl FnOnce() -> String, def: Span) {
        let p = &self.c.program;
        let item = loc.and_then(|(f, i)| p.files.get(f).and_then(|f| Some((f.file, f.items.get(i)?))));
        let text = item.and_then(|(f, it)| iface::declaration(&it.kind, &p.sm.file(f).src)).unwrap_or_else(fallback);
        self.set(span, text, Some(def));
        self.hit.as_mut().unwrap().doc = item.and_then(|(_, it)| it.doc.clone());
    }

    fn func(&mut self, span: Span, f: &FnDef) {
        let p = &self.c.program;
        let text = || {
            let own = f.self_mode.map(|m| format!("{}self", m.marker()));
            let params = f.params.iter().filter(|a| a.name != "self").map(|a| format!("{}{} {}", a.mode.marker(), a.name, p.ty_str(&a.ty)));
            let all: Vec<String> = own.into_iter().chain(params).collect();
            format!("fn {}({}) {}", f.qual_name(), all.join(", "), p.ty_str(&f.full_ret()))
        };
        self.declared(span, f.loc, text, f.span);
    }

    fn value(&mut self, span: Span, v: ValDef) {
        let p = &self.c.program;
        match v {
            ValDef::Fn(id) => self.func(span, &p.fns[id as usize]),
            ValDef::Const(id) => {
                let k = &p.consts[id as usize];
                self.declared(span, Some(k.loc), || k.name.clone(), k.span)
            }
        }
    }

    fn type_name(&mut self, module: Option<&Ident>, name: &Ident) {
        if let Some(m) = module {
            self.refer(m, Sym::Other);
        }
        if !self.on(name.span) {
            return;
        }
        let p = &self.c.program;
        let found = match module {
            Some(m) => p.modules.get(&m.name).and_then(|s| s.types.get(&name.name)).copied(),
            None => p.lookup_type(self.module, &name.name),
        };
        if self.collecting() {
            let generic = self.generics.iter().rev().find(|(g, _)| module.is_none() && *g == name.name);
            let builtin = crate::resolve::BUILTIN_TYPES.contains(&name.name.as_str()) || crate::resolve::prim_ty(&name.name).is_some() || ["Int", "Float", "Never"].contains(&name.name.as_str());
            let sym = match (generic, found) {
                (Some((_, span)), _) => Sym::Def(*span),
                (None, Some(t)) => self.type_sym(t),
                (None, None) if builtin => Sym::Other,
                _ => return,
            };
            return self.refer(name, sym);
        }
        if let Some(TypeDef::Adt(id)) = found {
            let a = &p.adts[id as usize];
            self.declared(name.span, Some(a.loc), || a.name.clone(), a.span);
        }
    }

    fn ty(&mut self, t: &TypeExpr) {
        match t {
            TypeExpr::Named { module, name, args, .. } => {
                self.type_name(module.as_ref(), name);
                args.iter().for_each(|a| self.ty(a));
            }
            TypeExpr::Unit(_) => {}
            TypeExpr::Opt(a, _) | TypeExpr::Slice(a, _) => self.ty(a),
            TypeExpr::Fn { params, ret, err, effects, .. } => {
                self.effects(effects);
                params.iter().for_each(|(_, a)| self.ty(a));
                ret.iter().chain(err).for_each(|a| self.ty(a));
            }
        }
    }

    fn local(&mut self, span: Span, name: &str, id: NodeId) {
        if self.collecting() {
            return self.record(span, name, Sym::Local(id), false);
        }
        let Some(t) = self.c.info.locals.get(&id) else { return };
        let text = format!("{name} {}", self.c.program.ty_str(t));
        self.set(span, text, self.binders.get(&id).copied());
    }

    fn bind(&mut self, id: NodeId, name: &Ident) {
        self.binders.insert(id, name.span);
        if self.collecting() {
            return self.record(name.span, &name.name, Sym::Local(id), true);
        }
        if self.on(name.span) {
            self.local(name.span, &name.name, id);
        }
    }

    fn sig(&mut self, s: &FnSig, item: Option<&Item>) {
        if let Some(o) = &s.owner {
            self.generic_params(&o.gparams);
            self.type_name(None, &o.name);
            o.args.iter().for_each(|a| self.ty(a));
        }
        self.generic_params(&s.generics);
        self.effects(&s.effects);
        match item {
            Some(it) => self.name(&s.name, it),
            None => self.declare(&s.name),
        }
        for p in &s.params {
            self.bind(p.id, &p.name);
            p.ty.iter().for_each(|t| self.ty(t));
        }
        s.ret.iter().chain(&s.err).for_each(|t| self.ty(t));
    }

    /// A declaration's own name.
    fn name(&mut self, name: &Ident, it: &Item) {
        if self.collecting() {
            return self.declare(name);
        }
        if self.on(name.span) {
            let src = &self.c.program.sm.file(name.span.file).src;
            let text = iface::declaration(&it.kind, src).unwrap_or_else(|| name.name.clone());
            self.hit = Some(Hit { span: name.span, text, doc: it.doc.clone(), def: Some(name.span) });
        }
    }

    fn item(&mut self, it: &Item) {
        match &it.kind {
            ItemKind::Fn(f) => {
                self.sig(&f.sig, Some(it));
                self.block(&f.body);
            }
            ItemKind::Extern(e) => self.sig(&e.sig, Some(it)),
            ItemKind::Struct(s) => {
                self.generic_params(&s.generics);
                self.name(&s.name, it);
                s.fields.iter().for_each(|(f, t)| {
                    self.declare(f);
                    self.ty(t)
                });
            }
            ItemKind::Enum(e) => {
                self.generic_params(&e.generics);
                self.name(&e.name, it);
                e.variants.iter().for_each(|(v, _)| self.declare(v));
                e.variants.iter().flat_map(|(_, ts)| ts).for_each(|t| self.ty(t));
            }
            ItemKind::Trait(t) => {
                self.name(&t.name, it);
                t.methods.iter().for_each(|m| self.sig(m, None));
            }
            ItemKind::Alias(a) => {
                self.generic_params(&a.generics);
                self.name(&a.name, it);
                self.ty(&a.ty);
            }
            ItemKind::Const(c) => {
                self.name(&c.name, it);
                self.expr(&c.value);
            }
            ItemKind::Test(t) => self.block(&t.body),
            ItemKind::Contract(x) => {
                if self.collecting() {
                    let p = &self.c.program;
                    if let Some(o) = &x.owner {
                        self.type_name(None, o);
                    }
                    let func = p.contracts.iter().find(|r| p.item(r.loc).span == it.span).and_then(|r| r.func);
                    if let Some(f) = func {
                        self.refer(&x.func, Sym::Def(p.fns[f as usize].span));
                    }
                }
                self.expr(&x.cond)
            }
        }
    }

    fn block(&mut self, b: &Block) {
        for s in &b.stmts {
            match &s.kind {
                StmtKind::Let { bind, init } => {
                    self.expr(init);
                    self.bind(bind.id, &bind.name);
                }
                StmtKind::Assign { target, value, .. } => {
                    self.expr(target);
                    self.expr(value);
                }
                StmtKind::While { cond, body } => {
                    self.expr(cond);
                    self.block(body);
                }
                StmtKind::For { a, b, iter, body, .. } => {
                    self.expr(iter);
                    self.bind(a.id, &a.name);
                    if let Some(b) = b {
                        self.bind(b.id, &b.name);
                    }
                    self.block(body);
                }
                StmtKind::Assert { cond, .. } => self.expr(cond),
                StmtKind::Expr(e) => self.expr(e),
            }
        }
        if let Some(t) = &b.tail {
            self.expr(t);
        }
    }

    fn pat(&mut self, p: &Pat) {
        match &p.kind {
            PatKind::Bind(name) => self.bind(p.id, name),
            PatKind::Variant { enum_name, name, args } => {
                if let Some(e) = enum_name {
                    self.type_name(None, e);
                }
                match self.c.info.pat_ty.get(&p.id) {
                    Some(t) if self.on(name.span) => self.variant(name.span, t, &name.name),
                    None if self.collecting() => self.unchecked_variant(name),
                    _ => {}
                }
                args.iter().for_each(|a| self.pat(a));
            }
            PatKind::Or(ps) => ps.iter().for_each(|a| self.pat(a)),
            _ => {}
        }
    }

    fn variant(&mut self, span: Span, t: &Ty, name: &str) {
        if self.collecting() {
            let sym = self.variant_sym(t, name);
            return self.record(span, name, sym, false);
        }
        let p = &self.c.program;
        if let Ty::Adt(id, _) = t {
            let a = &p.adts[*id as usize];
            self.declared(span, Some(a.loc), || a.name.clone(), a.span);
        } else {
            self.set(span, format!("{name} {}", p.ty_str(t)), None);
        }
    }

    /// The method or variant `name` called by expression `id`, on `recv` if there is one.
    fn callee(&mut self, id: NodeId, name: &Ident, recv: Option<NodeId>) {
        let c = self.c;
        if !self.on(name.span) {
            return;
        }
        match c.info.calls.get(&id) {
            Some(Callee::Fn { fid, .. }) if self.collecting() => self.refer(name, Sym::Def(c.program.fns[*fid as usize].span)),
            Some(Callee::Trait { .. }) if self.collecting() => recv.into_iter().for_each(|r| self.trait_method(r, name)),
            Some(Callee::Conv(_) | Callee::Copy | Callee::Num(_)) => self.refer(name, Sym::Other),
            // a function held in a field
            Some(Callee::Indirect) => recv.into_iter().for_each(|r| self.struct_field(r, name)),
            Some(Callee::Fn { fid, .. }) => self.func(name.span, &c.program.fns[*fid as usize]),
            Some(Callee::Variant { ty, .. }) => self.variant(name.span, ty, &name.name),
            _ => {}
        }
    }

    /// The name `name` used as expression `id`.
    fn used(&mut self, id: NodeId, name: &Ident) {
        let c = self.c;
        if !self.on(name.span) {
            return;
        }
        if self.collecting() {
            let p = &c.program;
            let sym = match (c.info.values.get(&id), p.res.get(&id)) {
                (Some(ValRef::Local(b)), _) | (None, Some(Res::Local(b))) => Sym::Local(*b),
                (Some(ValRef::Fn { fid, .. }), _) | (None, Some(Res::Fn(fid))) => Sym::Def(p.fns[*fid as usize].span),
                (Some(ValRef::Const(k)), _) | (None, Some(Res::Const(k))) => Sym::Def(p.consts[*k as usize].span),
                (Some(ValRef::Variant { ty, .. }), _) => self.variant_sym(ty, &name.name),
                (None, Some(Res::Module(_) | Res::Prim(_))) => Sym::Other,
                (None, Some(Res::Err) | None) => return,
            };
            return self.refer(name, sym);
        }
        match c.info.values.get(&id) {
            Some(ValRef::Local(b)) => return self.local(name.span, &name.name, *b),
            Some(ValRef::Fn { fid, .. }) => return self.value(name.span, ValDef::Fn(*fid)),
            Some(ValRef::Const(k)) => return self.value(name.span, ValDef::Const(*k)),
            Some(ValRef::Variant { ty, .. }) => return self.variant(name.span, ty, &name.name),
            None => {}
        }
        match c.program.res.get(&id) {
            Some(Res::Local(b)) => self.local(name.span, &name.name, *b),
            Some(Res::Fn(fid)) => self.value(name.span, ValDef::Fn(*fid)),
            Some(Res::Const(k)) => self.value(name.span, ValDef::Const(*k)),
            Some(Res::Module(m)) => self.set(name.span, format!("module {m}"), None),
            _ => {
                if let Some(t) = c.info.ty.get(&id) {
                    self.set(name.span, format!("{} {}", name.name, c.program.ty_str(t)), None);
                }
            }
        }
    }

    /// `base.name`: a module member, a method called without `()` or a field.
    fn member(&mut self, e: &Expr, base: &Expr, name: &Ident) {
        let c = self.c;
        if c.info.calls.contains_key(&e.id) {
            self.callee(e.id, name, Some(base.id));
        } else if c.info.values.contains_key(&e.id) {
            self.used(e.id, name);
        } else if let Some(Res::Module(m)) = c.program.res.get(&base.id) {
            // only reached when the type checker did not run
            match c.program.modules.get(m).and_then(|s| s.values.get(&name.name)) {
                Some(ValDef::Fn(f)) => self.refer(name, Sym::Def(c.program.fns[*f as usize].span)),
                Some(ValDef::Const(k)) => self.refer(name, Sym::Def(c.program.consts[*k as usize].span)),
                None => {}
            }
        } else {
            self.struct_field(base.id, name);
        }
    }

    /// A `TypePath` or a call of one that names a variant without its enum.
    fn bare_variant(&mut self, e: &Expr, name: &Ident) -> bool {
        let c = self.c;
        let ty = match (c.info.values.get(&e.id), c.info.calls.get(&e.id)) {
            (Some(ValRef::Variant { ty, .. }), _) | (_, Some(Callee::Variant { ty, .. })) => ty,
            _ => return false,
        };
        self.variant(name.span, ty, &name.name);
        true
    }

    fn expr(&mut self, e: &Expr) {
        if self.hit.is_some() {
            return;
        }
        match &e.kind {
            ExprKind::Ident(name) => self.used(e.id, &Ident { name: name.clone(), span: e.span }),
            ExprKind::SelfVal => self.used(e.id, &Ident { name: "self".into(), span: e.span }),
            ExprKind::TypePath { module, name, args, variant } => {
                if let Some(v) = variant {
                    self.used(e.id, v);
                }
                if !(self.collecting() && variant.is_none() && self.bare_variant(e, name)) {
                    self.type_name(module.as_ref(), name);
                    if self.collecting() && variant.is_none() && self.c.program.lookup_type(self.module, &name.name).is_none() && !self.c.info.ty.contains_key(&e.id) {
                        self.unchecked_variant(name);
                    }
                }
                args.iter().for_each(|a| self.ty(a));
            }
            ExprKind::StructLit { module, name, args, fields } => {
                self.type_name(module.as_ref(), name);
                args.iter().for_each(|a| self.ty(a));
                // `Point(1, 2)` names no fields
                let src = &self.c.program.sm.file(e.span.file).src;
                let braces = self.collecting() && src.get(name.span.hi as usize..e.span.hi as usize).is_some_and(|s| s.ends_with('}'));
                let adt = match self.c.info.ty.get(&e.id) {
                    Some(Ty::Adt(id, _)) => Some(*id),
                    _ => match module {
                        Some(m) => self.c.program.modules.get(&m.name).and_then(|s| s.types.get(&name.name)).copied(),
                        None => self.c.program.lookup_type(self.module, &name.name),
                    }
                    .and_then(|t| match t {
                        TypeDef::Adt(id) => Some(id),
                        _ => None,
                    }),
                };
                for (f, v) in fields {
                    self.expr(v);
                    if let (true, Some(id)) = (braces, adt) {
                        self.adt_field(id, f);
                    }
                }
            }
            ExprKind::Field(b, name) => {
                self.expr(b);
                if self.collecting() {
                    self.member(e, b, name);
                } else {
                    self.used(e.id, name);
                }
            }
            ExprKind::Call { callee, args } => {
                match &callee.kind {
                    ExprKind::Field(b, name) => self.callee(e.id, name, Some(b.id)),
                    ExprKind::TypePath { variant: Some(name), .. } => self.callee(e.id, name, None),
                    // a function value is recorded when the callee itself is walked
                    ExprKind::Ident(name) if !(self.collecting() && matches!(self.c.info.calls.get(&e.id), Some(Callee::Indirect))) => {
                        self.callee(e.id, &Ident { name: name.clone(), span: callee.span }, None)
                    }
                    _ => {}
                }
                match &callee.kind {
                    // the enum and the variant may share a name: record only the variant
                    ExprKind::TypePath { name, args, variant: None, module } if self.collecting() && self.bare_variant(e, name) => {
                        module.iter().for_each(|m| self.refer(m, Sym::Other));
                        args.iter().for_each(|a| self.ty(a));
                    }
                    _ => self.expr(callee),
                }
                args.iter().for_each(|a| self.expr(&a.expr));
            }
            ExprKind::MethodCall { recv, name, args } => {
                self.expr(recv);
                self.callee(e.id, name, Some(recv.id));
                args.iter().for_each(|a| self.expr(&a.expr));
            }
            ExprKind::If { cond, then, els } => {
                self.expr(cond);
                self.block(then);
                els.iter().for_each(|x| self.expr(x));
            }
            ExprKind::Match { scrut, arms, .. } => {
                self.expr(scrut);
                for a in arms {
                    self.pat(&a.pat);
                    a.guard.iter().for_each(|g| self.expr(g));
                    self.expr(&a.body);
                }
            }
            ExprKind::Block(b) | ExprKind::Unsafe { body: b, .. } => self.block(b),
            ExprKind::View { bind, src, body, .. } => {
                self.expr(src);
                self.bind(bind.id, &bind.name);
                self.block(body);
            }
            _ => crate::typeck::walk_children(e, &mut |x| self.expr(x)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::Diags;
    use crate::driver::{check, Input};

    /// The lines of every reference to the name just after `@` (`module:line`).
    fn refs(files: &[(&str, &str)], declaration: bool) -> Vec<String> {
        let mut cursor = None;
        let inputs: Vec<Input> = files
            .iter()
            .enumerate()
            .map(|(i, (module, src))| {
                if let Some(at) = src.find('@') {
                    cursor = Some((i, at as u32));
                }
                Input::new(&format!("{module}.kl"), &src.replace('@', ""), module, false)
            })
            .collect();
        let c = check(&inputs, &mut Diags::default());
        let (i, at) = cursor.unwrap();
        let file = c.program.sm.files.len() - inputs.len() + i;
        let mut v: Vec<String> = references(&c, file as u32, at, declaration)
            .into_iter()
            .map(|s| {
                let f = c.program.sm.file(s.file);
                format!("{}:{}", f.module, f.line_col(s.lo).0)
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn declaration_is_optional() {
        let files = [("main", "fn @f() int { 1 }\nfn main() {\n  print(f() + f())\n}\n")];
        assert_eq!(refs(&files, true), ["main:1", "main:3", "main:3"]);
        assert_eq!(refs(&files, false), ["main:3", "main:3"]);
    }

    #[test]
    fn locals_with_the_same_name_stay_apart() {
        let src = "fn x() int { 0 }\nfn f() {\n  @x := 1\n  print(x)\n}\nfn g() {\n  x := 2\n  print(x)\n}\nfn main() {\n  print(x())\n}\n";
        assert_eq!(refs(&[("main", src)], true), ["main:3", "main:4"]);
        // forbidden shadowing (E102) still resolves to the innermost binding
        let src = "fn main() {\n  @x := 1\n  if true {\n    x := 2\n    print(x)\n  }\n  print(x)\n}\n";
        assert_eq!(refs(&[("main", src)], true), ["main:2", "main:7"]);
    }

    #[test]
    fn modules_are_not_conflated() {
        let a = "struct Item { id int }\nfn @load() Item { Item{id: 1} }\n";
        let b = "struct Item { id int }\nfn load() Item { Item{id: 2} }\n";
        let main = "fn main() {\n  print(a.load().id)\n  print(b.load().id)\n}\n";
        assert_eq!(refs(&[("a", a), ("b", b), ("main", main)], true), ["a:2", "main:2"]);
        let a = "struct @Item { id int }\nfn load() Item { Item{id: 1} }\n";
        assert_eq!(refs(&[("a", a), ("b", b), ("main", main)], true), ["a:1", "a:2", "a:2"]);
    }

    #[test]
    fn strings_and_comments_are_not_references() {
        let src = "// count the count\nfn main() {\n  @count := 1\n  print(\"count {count} \\{count}\")\n}\n";
        assert_eq!(refs(&[("main", src)], true), ["main:3", "main:4"]);
    }

    #[test]
    fn fields_variants_and_generics() {
        let shop = "struct Item { @price int }\nfn Item.cost(self) int { self.price }\n";
        let main = "fn main() {\n  price := 2\n  a := shop.Item{price}\n  a.price += shop.Item(3).cost\n}\n";
        assert_eq!(refs(&[("shop", shop), ("main", main)], true), ["main:3", "main:4", "shop:1", "shop:2"]);
        let src = "enum Shape { @Dot, Line(int) }\nfn f(s Shape) int {\n  match s {\n    Dot => 0\n    Shape.Line(n) => n\n  }\n}\nfn main() {\n  print(f(Dot) + f(Shape.Dot))\n}\n";
        assert_eq!(refs(&[("main", src)], true), ["main:1", "main:4", "main:9", "main:9"]);
        let src = "struct Box<@T> { v T }\nfn main() { print(Box<int>{v: 1}.v) }\n";
        assert_eq!(refs(&[("main", src)], true), ["main:1", "main:1"]);
    }

    #[test]
    fn trait_methods_constants_and_aliases() {
        let src = "trait Named { fn @name(self) Str }\nstruct P {}\nfn P.name(self) Str { \"p\" }\nfn f<T: Named>(x T) Str {\n  x.name()\n}\nfn main() { print(f(P{})) }\n";
        assert_eq!(refs(&[("main", src)], true), ["main:1", "main:5"]);
        let files = [("a", "@max := 3\ntype Id = int\n"), ("main", "fn f() int { a.max }\nfn main() { print(f()) }\n")];
        assert_eq!(refs(&files, true), ["a:1", "main:1"]);
        let src = "type @Id = int\nfn f(x Id) Id { x }\nfn main() { print(f(1)) }\n";
        assert_eq!(refs(&[("main", src)], true), ["main:1", "main:2", "main:2"]);
    }

    #[test]
    fn errors_leave_the_rest_resolved() {
        // a type error, and an unknown name
        let src = "fn @f() int { 1 }\nfn main() {\n  x := f() + true\n  print(nope, f())\n}\n";
        assert_eq!(refs(&[("main", src)], true), ["main:1", "main:3", "main:4"]);
        // a syntax error skips type checking
        let src = "fn @f() int { 1 }\nfn main() {\n  print(f())\n}\nfn broken( {\n";
        assert_eq!(refs(&[("main", src)], true), ["main:1", "main:3"]);
    }
}
