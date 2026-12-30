//! Finds what a source position refers to, for editor hover and go-to-definition.
use crate::ast::*;
use crate::driver::Checked;
use crate::iface;
use crate::resolve::{FnDef, Res, TypeDef, ValDef};
use crate::span::Span;
use crate::typeck::{Callee, ValRef};
use crate::types::Ty;
use crate::map::HashMap;

/// The name under the cursor, a one-declaration description and where it is declared.
#[derive(Clone, Debug)]
pub struct Hit {
    pub span: Span,
    pub text: String,
    pub doc: Option<String>,
    pub def: Option<Span>,
}

/// Looks up the name at byte `at` of source file `file`.
pub fn find(c: &Checked, file: u32, at: u32) -> Option<Hit> {
    let f = c.program.files.iter().find(|f| f.file == file)?;
    let it = f.items.iter().find(|it| it.span.lo <= at && at <= it.span.hi)?;
    let mut n = Nav { c, module: &f.module, at, binders: HashMap::default(), hit: None };
    n.item(it);
    n.hit
}

struct Nav<'a> {
    c: &'a Checked,
    module: &'a str,
    at: u32,
    /// Declaration of every local seen so far; locals are declared before use.
    binders: HashMap<NodeId, Span>,
    hit: Option<Hit>,
}

impl<'a> Nav<'a> {
    fn on(&self, s: Span) -> bool {
        self.hit.is_none() && s.lo <= self.at && self.at <= s.hi && s.lo < s.hi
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
        if !self.on(name.span) {
            return;
        }
        let p = &self.c.program;
        let found = match module {
            Some(m) => p.modules.get(&m.name).and_then(|s| s.types.get(&name.name)).copied(),
            None => p.lookup_type(self.module, &name.name),
        };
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
            TypeExpr::Fn { params, ret, err, .. } => {
                params.iter().for_each(|(_, a)| self.ty(a));
                ret.iter().chain(err).for_each(|a| self.ty(a));
            }
        }
    }

    fn local(&mut self, span: Span, name: &str, id: NodeId) {
        let Some(t) = self.c.info.locals.get(&id) else { return };
        let text = format!("{name} {}", self.c.program.ty_str(t));
        self.set(span, text, self.binders.get(&id).copied());
    }

    fn bind(&mut self, id: NodeId, name: &Ident) {
        self.binders.insert(id, name.span);
        if self.on(name.span) {
            self.local(name.span, &name.name, id);
        }
    }

    fn sig(&mut self, s: &FnSig, item: Option<&Item>) {
        if let Some(o) = &s.owner {
            self.type_name(None, &o.name);
            o.args.iter().for_each(|a| self.ty(a));
        }
        if let Some(it) = item {
            self.name(&s.name, it);
        }
        for p in &s.params {
            self.bind(p.id, &p.name);
            p.ty.iter().for_each(|t| self.ty(t));
        }
        s.ret.iter().chain(&s.err).for_each(|t| self.ty(t));
    }

    /// A declaration's own name.
    fn name(&mut self, name: &Ident, it: &Item) {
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
                self.name(&s.name, it);
                s.fields.iter().for_each(|(_, t)| self.ty(t));
            }
            ItemKind::Enum(e) => {
                self.name(&e.name, it);
                e.variants.iter().flat_map(|(_, ts)| ts).for_each(|t| self.ty(t));
            }
            ItemKind::Trait(t) => {
                self.name(&t.name, it);
                t.methods.iter().for_each(|m| self.sig(m, None));
            }
            ItemKind::Alias(a) => {
                self.name(&a.name, it);
                self.ty(&a.ty);
            }
            ItemKind::Const(c) => {
                self.name(&c.name, it);
                self.expr(&c.value);
            }
            ItemKind::Test(t) => self.block(&t.body),
            ItemKind::Contract(c) => self.expr(&c.cond),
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
                if let (true, Some(t)) = (self.on(name.span), self.c.info.pat_ty.get(&p.id)) {
                    self.variant(name.span, t, &name.name);
                }
                args.iter().for_each(|a| self.pat(a));
            }
            PatKind::Or(ps) => ps.iter().for_each(|a| self.pat(a)),
            _ => {}
        }
    }

    fn variant(&mut self, span: Span, t: &Ty, name: &str) {
        let p = &self.c.program;
        if let Ty::Adt(id, _) = t {
            let a = &p.adts[*id as usize];
            self.declared(span, Some(a.loc), || a.name.clone(), a.span);
        } else {
            self.set(span, format!("{name} {}", p.ty_str(t)), None);
        }
    }

    fn callee(&mut self, id: NodeId, name: &Ident) {
        let c = self.c;
        if !self.on(name.span) {
            return;
        }
        match c.info.calls.get(&id) {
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
                self.type_name(module.as_ref(), name);
                args.iter().for_each(|a| self.ty(a));
            }
            ExprKind::StructLit { module, name, args, fields } => {
                self.type_name(module.as_ref(), name);
                args.iter().for_each(|a| self.ty(a));
                fields.iter().for_each(|(_, v)| self.expr(v));
            }
            ExprKind::Field(b, name) => {
                self.expr(b);
                self.used(e.id, name);
            }
            ExprKind::Call { callee, args } => {
                match &callee.kind {
                    ExprKind::Field(_, name) => self.callee(e.id, name),
                    ExprKind::TypePath { variant: Some(name), .. } => self.callee(e.id, name),
                    ExprKind::Ident(name) => self.callee(e.id, &Ident { name: name.clone(), span: callee.span }),
                    _ => {}
                }
                self.expr(callee);
                args.iter().for_each(|a| self.expr(&a.expr));
            }
            ExprKind::MethodCall { recv, name, args } => {
                self.expr(recv);
                self.callee(e.id, name);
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
