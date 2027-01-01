//! Effect checking: every effect a body performs must be declared in its signature (E301),
//! `unsafe` blocks need `+unsafe` (E302), C calls must sit inside `unsafe` (E303), and contracts
//! must be pure (E304).
use crate::ast::*;
use crate::diag::{Diag, Diags};
use crate::resolve::*;
use crate::span::Span;
use crate::typeck::{Callee, IndexKind, TypeInfo, ViewKind};
use crate::types::*;

struct Ec<'a> {
    p: &'a Program,
    info: &'a TypeInfo,
    diags: &'a mut Diags,
    /// effects the current body may use
    allowed: u8,
    fn_name: String,
    sig_end: Span,
    in_unsafe: bool,
    in_panic: bool,
    contract: bool,
    /// effects used (for contracts)
    used: u8,
    reported: u8,
}

pub fn check_freestanding(p: &Program, diags: &mut Diags) {
    // The compiler loads the entire standard library even for a single-file kernel.
    for f in p.fns.iter().filter(|f| !f.is_std && !f.is_test_file) {
        for effect in &f.declared_effects {
            if matches!(effect.name.as_str(), "io" | "fs" | "net" | "db" | "time" | "alloc") {
                diags.push(Diag::new("E307", effect.span,
                    format!("freestanding function '{}' cannot declare +{}", f.qual_name(), effect.name)));
            }
        }
    }
}

pub fn check(p: &Program, info: &TypeInfo, diags: &mut Diags) {
    for (fi, f) in p.files.iter().enumerate() {
        for (ii, item) in f.items.iter().enumerate() {
            match &item.kind {
                ItemKind::Fn(fd) => {
                    let Some(fid) = p.fn_locs.get(&(fi, ii)).copied() else { continue };
                    let def = p.func(fid as FnId);
                    let is_main = def.name == "main" && def.owner.is_none() && def.module == "main";
                    let allowed = if is_main { E_ALL } else if def.is_std { def.effects | E_UNSAFE } else { def.effects };
                    let mut ec = Ec { p, info, diags, allowed, fn_name: def.qual_name(), sig_end: def.sig_end, in_unsafe: false, in_panic: false, contract: false, used: 0, reported: 0 };
                    ec.block(&fd.body);
                }
                ItemKind::Test(t) => {
                    let mut ec = Ec { p, info, diags, allowed: E_ALL, fn_name: format!("test \"{}\"", t.name), sig_end: Span::default(), in_unsafe: false, in_panic: false, contract: false, used: 0, reported: 0 };
                    ec.block(&t.body);
                }
                ItemKind::Contract(c) => {
                    let mut ec = Ec { p, info, diags, allowed: E_ALL, fn_name: c.func.name.clone(), sig_end: Span::default(), in_unsafe: false, in_panic: false, contract: true, used: 0, reported: 0 };
                    ec.expr(&c.cond);
                    let bad = ec.used & !E_ALLOC;
                    if bad != 0 {
                        let names: Vec<String> = effect_names(bad).iter().map(|n| format!("+{}", n)).collect();
                        diags.push(Diag::new("E304", c.cond.span, format!("contract must be pure, but it uses {}", names.join(" "))));
                    }
                }
                ItemKind::Const(c) => {
                    let mut ec = Ec { p, info, diags, allowed: 0, fn_name: c.name.name.clone(), sig_end: Span::default(), in_unsafe: false, in_panic: false, contract: false, used: 0, reported: 0 };
                    ec.expr(&c.value);
                }
                _ => {}
            }
        }
    }
}

impl<'a> Ec<'a> {
    fn need(&mut self, eff: u8, span: Span, what: &str) {
        self.used |= eff;
        // allocation is implicit: it is tracked (contracts, `keel audit`) but never declared
        let eff = eff & !E_ALLOC;
        if eff == 0 {
            return;
        }
        if self.contract {
            return;
        }
        let mut missing = eff & !self.allowed & !self.reported;
        // any declared effect implies +alloc (§7.3): when another effect is missing or already
        // reported for this function, its fix covers allocation too
        if (missing | self.reported) & !E_ALLOC != 0 {
            missing &= !E_ALLOC;
        }
        if missing == 0 {
            return;
        }
        for (n, b) in EFFECTS {
            if missing & b != 0 {
                if *b == E_UNSAFE && what == "unsafe block" {
                    continue;
                }
                self.reported |= b;
                let mut d = Diag::new("E301", span, format!("{} needs +{} (called from {})", what, n, self.fn_name));
                if self.sig_end != Span::default() {
                    d = d.fix(format!(" +{}", n), self.sig_end);
                }
                self.diags.push(d);
            }
        }
    }

    fn block(&mut self, b: &Block) {
        for s in &b.stmts {
            self.stmt(s);
        }
        if let Some(t) = &b.tail {
            self.expr(t);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Let { init, .. } => self.expr(init),
            StmtKind::Assign { op, target, value } => self.assign(*op, target, value),
            StmtKind::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            StmtKind::For { iter, body, .. } => {
                if let ExprKind::Range(a, b) = &iter.kind {
                    for x in [a, b].into_iter().flatten() {
                        self.expr(x);
                    }
                } else {
                    self.expr(iter);
                    if let Some(Ty::Chan(_)) = self.info.ty.get(&iter.id) {
                        self.need(E_IO, iter.span, "receiving from a channel");
                    }
                }
                self.block(body);
            }
            StmtKind::Assert { cond, .. } => self.expr(cond),
            StmtKind::Expr(e) => self.expr(e),
        }
    }

    fn assign(&mut self, op: AssignOp, target: &Expr, value: &Expr) {
        self.place_args(target);
        self.expr(value);
        if self.writes_cow(target) || matches!(self.info.index.get(&target.id), Some(IndexKind::Map)) {
            self.need(E_ALLOC, target.span, "writing into a copy-on-write value");
        }
        if op == AssignOp::Add && self.info.ty.get(&target.id) == Some(&Ty::Str) {
            self.need(E_ALLOC, target.span, "Str concatenation");
        }
    }

    /// Visits the sub-expressions of a place (indices, bases) without treating it as a read.
    fn place_args(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Field(b, _) => self.place_args(b),
            ExprKind::Index(b, i) => {
                self.place_args(b);
                self.expr(i);
            }
            _ => self.expr(e),
        }
    }

    /// Does a write to this place need to make a shared buffer unique (Vec element, Map value,
    /// recursive field)?
    fn writes_cow(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Field(b, f) => {
                let boxed = match self.info.ty.get(&b.id) {
                    Some(Ty::Adt(id, _)) => self.info.boxed.get(*id as usize).and_then(|v| v.first()).is_some_and(|slots| {
                        let a = self.p.adt(*id);
                        a.fields().iter().position(|(n, _)| *n == f.name).is_some_and(|i| slots.get(i).copied().unwrap_or(false))
                    }),
                    _ => false,
                };
                boxed || self.writes_cow(b)
            }
            ExprKind::Index(b, _) => match self.info.index.get(&e.id) {
                Some(IndexKind::Vec) | Some(IndexKind::Map) => true,
                _ => self.writes_cow(b),
            },
            _ => false,
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Str(parts) => {
                let mut interp = false;
                for p in parts {
                    if let StrPart::Expr(x) = p {
                        interp = true;
                        self.expr(x);
                    }
                }
                if interp && !self.in_panic {
                    self.need(E_ALLOC, e.span, "string interpolation");
                }
            }
            ExprKind::Binary(op, a, b) => {
                self.expr(a);
                self.expr(b);
                if *op == BinOp::Add && self.info.ty.get(&a.id) == Some(&Ty::Str) {
                    self.need(E_ALLOC, e.span, "Str concatenation");
                }
            }
            ExprKind::VecLit(es) => {
                for x in es {
                    self.expr(x);
                }
                if !es.is_empty() {
                    self.need(E_ALLOC, e.span, "a [...] literal");
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for (_, v) in fields {
                    self.expr(v);
                }
                if let Some(Ty::Adt(id, _)) = self.info.ty.get(&e.id) {
                    if self.info.boxed.get(*id as usize).is_some_and(|v| v.iter().any(|s| s.iter().any(|b| *b))) {
                        self.need(E_ALLOC, e.span, "constructing a recursive value");
                    }
                }
            }
            ExprKind::Call { callee, args } => {
                let callee_info = self.info.calls.get(&e.id).cloned();
                let is_panic = matches!(&callee_info, Some(Callee::Fn { fid, .. }) if self.p.func(*fid).name == "panic" && self.p.func(*fid).module == PRELUDE);
                let saved = self.in_panic;
                if is_panic {
                    self.in_panic = true;
                }
                if !matches!(callee.kind, ExprKind::Ident(_) | ExprKind::TypePath { .. }) {
                    self.expr(callee);
                }
                for a in args {
                    self.arg(a);
                }
                self.in_panic = saved;
                self.callee(e, callee_info, None);
            }
            ExprKind::MethodCall { recv, args, .. } => {
                let callee_info = self.info.calls.get(&e.id).cloned();
                let is_module = matches!(&recv.kind, ExprKind::Ident(_)) && matches!(self.p.res.get(&recv.id), Some(Res::Module(_)));
                let is_static = matches!(&recv.kind, ExprKind::TypePath { .. });
                if !is_module && !is_static {
                    self.place_args(recv);
                }
                for a in args {
                    self.arg(a);
                }
                self.callee(e, callee_info, if is_module || is_static { None } else { Some(recv) });
            }
            ExprKind::TypePath { .. } => {}
            ExprKind::Spawn(x) => {
                self.need(E_IO, e.span, "spawn");
                self.expr(x);
            }
            ExprKind::View { mutable, bind, src, body } => {
                match self.info.views.get(&bind.id) {
                    Some(ViewKind::Lock) => {
                        self.expr(src);
                        self.need(E_IO, e.span, "locking");
                    }
                    Some(ViewKind::Slice { .. }) | Some(ViewKind::Place) | None => {
                        self.place_args(src);
                        if *mutable {
                            let slice_whole = matches!(self.info.views.get(&bind.id), Some(ViewKind::Slice { range: false })) && matches!(self.info.ty.get(&src.id), Some(Ty::Vec(_)));
                            let range_of_vec = matches!(self.info.index.get(&src.id), Some(IndexKind::VecRange));
                            if self.writes_cow(src) || slice_whole || range_of_vec {
                                self.need(E_ALLOC, e.span, "a mutable view into a copy-on-write value");
                            }
                        }
                    }
                }
                self.block(body);
            }
            ExprKind::Match { mutable, scrut, arms, .. } => {
                if *mutable {
                    self.place_args(scrut);
                    if self.writes_cow(scrut) {
                        self.need(E_ALLOC, e.span, "a mutable match into a copy-on-write value");
                    }
                    // payloads in recursive cells are made unique
                    if let Some(Ty::Adt(id, _)) = self.info.ty.get(&scrut.id) {
                        if self.info.boxed.get(*id as usize).is_some_and(|v| v.iter().any(|s| s.iter().any(|b| *b))) {
                            self.need(E_ALLOC, e.span, "a mutable match on a recursive value");
                        }
                    }
                } else {
                    self.expr(scrut);
                }
                for a in arms {
                    if let Some(g) = &a.guard {
                        self.expr(g);
                    }
                    self.expr(&a.body);
                }
            }
            ExprKind::Unsafe { body, .. } => {
                if self.allowed & E_UNSAFE == 0 && self.reported & E_UNSAFE == 0 && !self.contract {
                    let mut d = Diag::new("E302", e.span, format!("unsafe block requires +unsafe on {}", self.fn_name));
                    if self.sig_end != Span::default() {
                        d = d.fix(" +unsafe", self.sig_end);
                    }
                    self.diags.push(d);
                    self.reported |= E_UNSAFE;
                }
                self.used |= E_UNSAFE;
                let saved = self.in_unsafe;
                self.in_unsafe = true;
                self.block(body);
                self.in_unsafe = saved;
            }
            ExprKind::AssignExpr { op, target, value } => self.assign(*op, target, value),
            _ => crate::typeck::walk_children(e, &mut |c| self.expr(c)),
        }
    }

    fn arg(&mut self, a: &Arg) {
        if a.mode == Mode::Mut {
            self.place_args(&a.expr);
            if self.writes_cow(&a.expr) {
                self.need(E_ALLOC, a.expr.span, "lending part of a copy-on-write value as mut");
            }
            if matches!(self.info.ty.get(&a.expr.id), Some(Ty::Vec(_))) {
                // a Vec lent to a mut []T parameter is made unique first
            }
        } else {
            self.expr(&a.expr);
        }
    }

    fn callee(&mut self, e: &Expr, c: Option<Callee>, recv: Option<&Expr>) {
        match c {
            Some(Callee::Fn { fid, slice_recv, .. }) => {
                let fd = self.p.func(fid);
                let name = format!("'{}'", fd.qual_name());
                if fd.abi.as_deref() == Some("c") && !self.in_unsafe {
                    self.diags.push(Diag::new("E303", e.span, format!("extern {} called outside unsafe", name)).fix(format!("unsafe {{ {} }} reason \"TODO\"", self.p.sm.text(e.span)), e.span));
                }
                let eff = fd.effects;
                self.need(eff, e.span, &name);
                // a mutating method reached through a COW path, or a Vec viewed as a mut slice
                if fd.self_mode == Some(Mode::Mut) {
                    if let Some(r) = recv {
                        if self.writes_cow(r) || slice_recv {
                            self.need(E_ALLOC, e.span, &format!("{} on a copy-on-write value", name));
                        }
                    }
                }
                // Vec arguments to `mut []T` parameters are made unique
                if let ExprKind::Call { args, .. } | ExprKind::MethodCall { args, .. } = &e.kind {
                    for (a, p) in args.iter().zip(&fd.params) {
                        if p.mode == Mode::Mut && matches!(p.ty, Ty::Slice(_)) && matches!(self.info.ty.get(&a.expr.id), Some(Ty::Vec(_))) {
                            self.need(E_ALLOC, a.expr.span, "lending a Vec as a mut slice");
                        }
                    }
                }
            }
            Some(Callee::Indirect) => {
                if let ExprKind::Call { callee, .. } = &e.kind {
                    if let Some(Ty::Fn(f)) = self.info.ty.get(&callee.id) {
                        let src = self.p.sm.text(callee.span).to_string();
                        self.need(f.effects, e.span, &format!("'{}'", src));
                    }
                }
            }
            Some(Callee::Trait { name }) => {
                // effects come from the trait declaration of the bound
                if let Some(r) = recv {
                    if let Some(Ty::Param(pid)) = self.info.ty.get(&r.id) {
                        for b in &self.p.params[*pid as usize].bounds {
                            if let Bound::Trait(t) = b {
                                if let Some(m) = self.p.trait_has_method(*t, &name) {
                                    let eff = m.effects;
                                    self.need(eff, e.span, &format!("'{}'", name));
                                }
                            }
                        }
                    }
                }
            }
            Some(Callee::Variant { ty: Ty::Adt(id, _), idx })
                if self.info.boxed.get(id as usize).and_then(|v| v.get(idx)).is_some_and(|s| s.iter().any(|b| *b)) => {
                    self.need(E_ALLOC, e.span, "constructing a recursive value");
                }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::driver::testutil::*;

    #[test]
    fn pure_functions_need_no_markers() {
        assert!(check_src("fn add(a i64, b i64) i64 { a + b }\nfn main() { print(add(1, 2)) }\n").1.is_empty());
    }

    #[test]
    fn effects_propagate_through_calls() {
        assert_eq!(check_src("fn a() +io { print(1) }\nfn b() { a() }\nfn main() { b() }\n").1, vec!["E301"]);
        assert!(check_src("fn a() +io { print(1) }\nfn b() +io { a() }\nfn main() { b() }\n").1.is_empty());
    }

    #[test]
    fn allocation_is_implicit() {
        assert!(check_src("fn f(x i64) Str +io { \"{x}\" }\nfn main() { print(f(1)) }\n").1.is_empty());
        assert!(check_src("fn f(x i64) Str { \"{x}\" }\nfn main() { print(f(1)) }\n").1.is_empty());
        assert!(check_src("fn f(x i64) Str +alloc { \"{x}\" }\nfn main() { print(f(1)) }\n").1.is_empty());
    }

    #[test]
    fn function_values_carry_effects() {
        let src = "fn p(x i64) i64 +io { print(x)\n x }\nfn ap(f fn(i64) i64, x i64) i64 { f(x) }\nfn main() { print(ap(p, 1)) }\n";
        assert_eq!(check_src(src).1, vec!["E301"]);
    }

    #[test]
    fn unsafe_rules() {
        let ext = "extern \"c\" fn getpid() i32\n";
        assert_eq!(check_src(&format!("{}fn main() {{ print(getpid()) }}\n", ext)).1, vec!["E303"]);
        assert_eq!(check_src(&format!("{}fn f() i32 {{ unsafe {{ getpid() }} reason \"ok\" }}\nfn main() {{ }}\n", ext)).1, vec!["E302"]);
        assert!(check_src(&format!("{}fn f() i32 +unsafe {{ unsafe {{ getpid() }} reason \"ok\" }}\nfn main() {{ print(f()) }}\n", ext)).1.is_empty());
    }

    #[test]
    fn contracts_must_be_pure() {
        let t = "f ensures g(result)\n";
        let src = "fn f() i64 { 1 }\nfn g(x i64) bool +io { print(x)\n true }\nfn main() { }\n";
        assert_eq!(check_with_test(src, Some(t)).1, vec!["E304"]);
    }

    #[test]
    fn writes_to_shared_values_need_no_marker() {
        assert!(check_src("fn f(mut v Vec<i64>) { v[0] = 1 }\nfn main() { }\n").1.is_empty());
        assert!(check_src("fn f(mut v Vec<i64>) +alloc { v[0] = 1 }\nfn main() { }\n").1.is_empty());
        // plain locals of Copy type are free
        assert!(check_src("fn f(mut n i64) { n += 1 }\nfn main() { }\n").1.is_empty());
    }
}
