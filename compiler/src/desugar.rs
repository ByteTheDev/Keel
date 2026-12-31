//! Syntactic sugar removed around type checking.
//!
//! Before name resolution (`run`):
//! * Positional struct construction: `Point(1, 2)` is `Point{x: 1, y: 2}` (fields in declaration
//!   order) when `Point` is a struct and no enum variant has that name.
//! * `print(a, b)` is `print("{a} {b}")` (and `log`), unless the module defines its own.
//!
//! After type checking (`finish`), which decides what they mean:
//! * Calls without parentheses: `x.len` is `x.len()`, `input.lines` is `input().lines()`.
//! * Counting loops: `for i in n` is `for i in 0..n`.
use crate::ast::*;
use crate::parser::IdGen;
use crate::resolve::Program;
use crate::typeck::TypeInfo;
use crate::map::{HashMap, HashSet};

pub fn run(files: &mut [File], ids: &IdGen) {
    // struct name (module-qualified and bare) -> field names
    let mut structs: HashMap<(String, String), Vec<Ident>> = HashMap::default();
    let mut variants: HashSet<String> = HashSet::default();
    let mut printers: HashSet<(String, String)> = HashSet::default();
    for f in files.iter() {
        for it in &f.items {
            match &it.kind {
                ItemKind::Struct(s) => {
                    structs.insert((f.module.clone(), s.name.name.clone()), s.fields.iter().map(|(n, _)| n.clone()).collect());
                }
                ItemKind::Enum(e) => {
                    for (v, _) in &e.variants {
                        variants.insert(v.name.clone());
                    }
                }
                ItemKind::Fn(d) if d.sig.owner.is_none() && matches!(d.sig.name.name.as_str(), "print" | "log") => {
                    printers.insert((f.module.clone(), d.sig.name.name.clone()));
                }
                _ => {}
            }
        }
    }
    let cx = Cx { ids, structs, variants, printers };
    visit(files, &mut |m, e| cx.rewrite(m, e));
}

/// Rewrites the forms the type checker resolved (see the module comment).
pub fn finish(p: &mut Program, info: &mut TypeInfo) {
    let mut files = std::mem::take(&mut p.files);
    visit(&mut files, &mut |_, e| {
        let span = e.span;
        if info.autocalls.contains(&e.id) {
            let kind = std::mem::replace(&mut e.kind, ExprKind::Err);
            e.kind = match kind {
                ExprKind::Field(recv, name) => ExprKind::MethodCall { recv, name, args: vec![] },
                callee => {
                    let id = p.ids.next();
                    if let Some(r) = p.res.get(&e.id).cloned() {
                        p.res.insert(id, r);
                    }
                    ExprKind::Call { callee: Box::new(Expr { id, kind: callee, span }), args: vec![] }
                }
            };
        }
        if info.counts.contains(&e.id) {
            let mut expr = |kind: ExprKind| {
                let id = p.ids.next();
                if let Some(t) = info.ty.get(&e.id).cloned() {
                    info.ty.insert(id, t);
                }
                Box::new(Expr { id, kind, span })
            };
            let (lo, hi) = (expr(ExprKind::Int(0)), expr(ExprKind::Err));
            let (hi_id, mut hi) = (hi.id, hi);
            // the bound keeps its id, which the type information refers to
            *hi = std::mem::replace(e, Expr { id: hi_id, kind: ExprKind::Err, span });
            e.kind = ExprKind::Range(Some(lo), Some(hi));
        }
    });
    p.files = files;
}

/// Calls `f(module, e)` on every expression, children first.
fn visit(files: &mut [File], f: &mut dyn FnMut(&str, &mut Expr)) {
    for file in files.iter_mut() {
        let module = file.module.clone();
        let mut v = Visitor { m: &module, f };
        for it in &mut file.items {
            match &mut std::sync::Arc::make_mut(it).kind {
                ItemKind::Fn(fd) => v.block(&mut fd.body),
                ItemKind::Test(t) => v.block(&mut t.body),
                ItemKind::Const(c) => v.expr(&mut c.value),
                ItemKind::Contract(c) => v.expr(&mut c.cond),
                _ => {}
            }
        }
    }
}

struct Cx<'a> {
    ids: &'a IdGen,
    structs: HashMap<(String, String), Vec<Ident>>,
    variants: HashSet<String>,
    /// (module, name) of user functions called print or log
    printers: HashSet<(String, String)>,
}

impl Cx<'_> {
    fn fields(&self, module: &str, m: &Option<Ident>, name: &str) -> Option<&Vec<Ident>> {
        if self.variants.contains(name) {
            return None;
        }
        match m {
            Some(m) => self.structs.get(&(m.name.clone(), name.to_string())),
            None => self.structs.get(&(module.to_string(), name.to_string())).or_else(|| self.structs.get(&(crate::resolve::PRELUDE.to_string(), name.to_string()))),
        }
    }

    fn rewrite(&self, m: &str, e: &mut Expr) {
        let ExprKind::Call { callee, args } = &mut e.kind else { return };
        match &callee.kind {
            ExprKind::TypePath { module, name, args: targs, variant: None } => {
                if let Some(fs) = self.fields(m, module, &name.name) {
                    if fs.len() == args.len() {
                        let fields = fs.iter().zip(args.drain(..)).map(|(f, a)| (Ident { name: f.name.clone(), span: a.expr.span }, a.expr)).collect();
                        e.kind = ExprKind::StructLit { module: module.clone(), name: name.clone(), args: targs.clone(), fields };
                    }
                }
            }
            ExprKind::Ident(n) if matches!(n.as_str(), "print" | "log") && args.len() > 1 && !self.printers.contains(&(m.to_string(), n.clone())) => {
                let span = args[0].expr.span.to(args[args.len() - 1].expr.span);
                let mut parts = vec![];
                for a in args.drain(..) {
                    if !parts.is_empty() {
                        parts.push(StrPart::Lit(" ".into()));
                    }
                    parts.push(StrPart::Expr(a.expr));
                }
                let id = self.ids.next();
                args.push(Arg { mode: Mode::Read, mode_span: None, expr: Expr { id, kind: ExprKind::Str(parts), span } });
            }
            _ => {}
        }
    }
}

struct Visitor<'a> {
    m: &'a str,
    f: &'a mut dyn FnMut(&str, &mut Expr),
}

impl Visitor<'_> {
    fn block(&mut self, b: &mut Block) {
        for s in &mut b.stmts {
            match &mut s.kind {
                StmtKind::Let { init, .. } => self.expr(init),
                StmtKind::Assign { target, value, .. } => {
                    self.expr(target);
                    self.expr(value);
                }
                StmtKind::While { cond, body } => {
                    self.expr(cond);
                    self.block(body);
                }
                StmtKind::For { iter, body, .. } => {
                    self.expr(iter);
                    self.block(body);
                }
                StmtKind::Assert { cond, .. } => self.expr(cond),
                StmtKind::Expr(e) => self.expr(e),
            }
        }
        if let Some(t) = &mut b.tail {
            self.expr(t);
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Str(parts) => {
                for p in parts {
                    if let StrPart::Expr(x) = p {
                        self.expr(x);
                    }
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for (_, x) in fields {
                    self.expr(x);
                }
            }
            ExprKind::Field(b, _) | ExprKind::Unary(_, b) | ExprKind::Try(b) | ExprKind::Spawn(b) => self.expr(b),
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                for a in args.iter_mut() {
                    self.expr(&mut a.expr);
                }
            }
            ExprKind::MethodCall { recv, args, .. } => {
                self.expr(recv);
                for a in args {
                    self.expr(&mut a.expr);
                }
            }
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Range(a, b) => {
                if let Some(a) = a {
                    self.expr(a);
                }
                if let Some(b) = b {
                    self.expr(b);
                }
            }
            ExprKind::If { cond, then, els } => {
                self.expr(cond);
                self.block(then);
                if let Some(x) = els {
                    self.expr(x);
                }
            }
            ExprKind::Match { scrut, arms, .. } => {
                self.expr(scrut);
                for a in arms {
                    if let Some(g) = &mut a.guard {
                        self.expr(g);
                    }
                    self.expr(&mut a.body);
                }
            }
            ExprKind::Block(b) | ExprKind::Unsafe { body: b, .. } => self.block(b),
            ExprKind::View { src, body, .. } => {
                self.expr(src);
                self.block(body);
            }
            ExprKind::Return(Some(x)) => self.expr(x),
            ExprKind::VecLit(xs) => {
                for x in xs {
                    self.expr(x);
                }
            }
            ExprKind::AssignExpr { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            _ => {}
        }
        (self.f)(self.m, e)
    }
}
