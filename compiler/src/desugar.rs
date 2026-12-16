//! Syntactic sugar removed before name resolution.
//!
//! * Positional struct construction: `Point(1, 2)` is `Point{x: 1, y: 2}` (fields in declaration
//!   order) when `Point` is a struct and no enum variant has that name.
use crate::ast::*;
use std::collections::{HashMap, HashSet};

pub fn run(files: &mut [File]) {
    // struct name (module-qualified and bare) -> field names
    let mut structs: HashMap<(String, String), Vec<Ident>> = HashMap::new();
    let mut variants: HashSet<String> = HashSet::new();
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
                _ => {}
            }
        }
    }
    let cx = Cx { structs, variants };
    for f in files.iter_mut() {
        let module = f.module.clone();
        for it in &mut f.items {
            match &mut it.kind {
                ItemKind::Fn(fd) => cx.block(&module, &mut fd.body),
                ItemKind::Test(t) => cx.block(&module, &mut t.body),
                ItemKind::Const(c) => cx.expr(&module, &mut c.value),
                ItemKind::Contract(c) => cx.expr(&module, &mut c.cond),
                _ => {}
            }
        }
    }
}

struct Cx {
    structs: HashMap<(String, String), Vec<Ident>>,
    variants: HashSet<String>,
}

impl Cx {
    fn fields(&self, module: &str, m: &Option<Ident>, name: &str) -> Option<&Vec<Ident>> {
        if self.variants.contains(name) {
            return None;
        }
        match m {
            Some(m) => self.structs.get(&(m.name.clone(), name.to_string())),
            None => self.structs.get(&(module.to_string(), name.to_string())).or_else(|| self.structs.get(&(crate::resolve::PRELUDE.to_string(), name.to_string()))),
        }
    }

    fn block(&self, m: &str, b: &mut Block) {
        for s in &mut b.stmts {
            match &mut s.kind {
                StmtKind::Let { init, .. } => self.expr(m, init),
                StmtKind::Assign { target, value, .. } => {
                    self.expr(m, target);
                    self.expr(m, value);
                }
                StmtKind::While { cond, body } => {
                    self.expr(m, cond);
                    self.block(m, body);
                }
                StmtKind::For { iter, body, .. } => {
                    self.expr(m, iter);
                    self.block(m, body);
                }
                StmtKind::Assert { cond, .. } => self.expr(m, cond),
                StmtKind::Expr(e) => self.expr(m, e),
            }
        }
        if let Some(t) = &mut b.tail {
            self.expr(m, t);
        }
    }

    fn expr(&self, m: &str, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Str(parts) => {
                for p in parts {
                    if let StrPart::Expr(x) = p {
                        self.expr(m, x);
                    }
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for (_, x) in fields {
                    self.expr(m, x);
                }
            }
            ExprKind::Field(b, _) | ExprKind::Unary(_, b) | ExprKind::Try(b) | ExprKind::Spawn(b) => self.expr(m, b),
            ExprKind::Call { callee, args } => {
                self.expr(m, callee);
                for a in args.iter_mut() {
                    self.expr(m, &mut a.expr);
                }
                if let ExprKind::TypePath { module, name, args: targs, variant: None } = &callee.kind {
                    if let Some(fs) = self.fields(m, module, &name.name) {
                        if fs.len() == args.len() {
                            let fields = fs.iter().zip(args.drain(..)).map(|(f, a)| (Ident { name: f.name.clone(), span: a.expr.span }, a.expr)).collect();
                            e.kind = ExprKind::StructLit { module: module.clone(), name: name.clone(), args: targs.clone(), fields };
                        }
                    }
                }
            }
            ExprKind::MethodCall { recv, args, .. } => {
                self.expr(m, recv);
                for a in args {
                    self.expr(m, &mut a.expr);
                }
            }
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
                self.expr(m, a);
                self.expr(m, b);
            }
            ExprKind::Range(a, b) => {
                if let Some(a) = a {
                    self.expr(m, a);
                }
                if let Some(b) = b {
                    self.expr(m, b);
                }
            }
            ExprKind::If { cond, then, els } => {
                self.expr(m, cond);
                self.block(m, then);
                if let Some(x) = els {
                    self.expr(m, x);
                }
            }
            ExprKind::Match { scrut, arms, .. } => {
                self.expr(m, scrut);
                for a in arms {
                    if let Some(g) = &mut a.guard {
                        self.expr(m, g);
                    }
                    self.expr(m, &mut a.body);
                }
            }
            ExprKind::Block(b) | ExprKind::Unsafe { body: b, .. } => self.block(m, b),
            ExprKind::View { src, body, .. } => {
                self.expr(m, src);
                self.block(m, body);
            }
            ExprKind::Return(Some(x)) => self.expr(m, x),
            ExprKind::VecLit(xs) => {
                for x in xs {
                    self.expr(m, x);
                }
            }
            ExprKind::AssignExpr { target, value, .. } => {
                self.expr(m, target);
                self.expr(m, value);
            }
            _ => {}
        }
    }
}
