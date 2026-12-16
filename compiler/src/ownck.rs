//! Ownership checking (E2xx): flow-sensitive move tracking, root modes (owned / read / mut),
//! call-site markers, exclusivity of `mut` arguments, freezing during views, loops and matches,
//! and owned spawn arguments.
use crate::ast::*;
use crate::diag::{Diag, Diags};
use crate::resolve::*;
use crate::span::Span;
use crate::typeck::{is_copy, Callee, ForKind, TypeInfo, ViewKind};
use crate::types::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Debug)]
enum RMode {
    Owned,
    Read,
    Mut,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum RKind {
    Param,
    SelfParam,
    Local,
    View,
    ForBind,
    MatchBind,
}

#[derive(Clone, Debug)]
struct Root {
    name: String,
    mode: RMode,
    kind: RKind,
    copy: bool,
    decl: Span,
}

#[derive(Clone, PartialEq, Debug)]
enum Mv {
    Moved(Site),
    Maybe(Site),
}

/// Where a value was moved. `copy`: the moving expression, if it can copy instead.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Site {
    at: Span,
    copy: Option<NodeId>,
}

#[derive(Clone, Debug)]
struct St {
    reach: bool,
    m: HashMap<NodeId, Mv>,
}

impl St {
    fn live() -> St {
        St { reach: true, m: HashMap::new() }
    }
    fn dead() -> St {
        St { reach: false, m: HashMap::new() }
    }
    fn join(&self, o: &St) -> St {
        if !self.reach {
            return o.clone();
        }
        if !o.reach {
            return self.clone();
        }
        let mut m = HashMap::new();
        for (k, v) in self.m.iter().chain(o.m.iter()) {
            let a = self.m.get(k);
            let b = o.m.get(k);
            let r = match (a, b) {
                (Some(Mv::Moved(s)), Some(Mv::Moved(_))) => Mv::Moved(*s),
                (Some(Mv::Moved(s)), _) | (Some(Mv::Maybe(s)), _) => Mv::Maybe(*s),
                (_, Some(Mv::Moved(s))) | (_, Some(Mv::Maybe(s))) => Mv::Maybe(*s),
                _ => v.clone(),
            };
            m.insert(*k, r);
        }
        St { reach: true, m }
    }
}

#[derive(Clone, Debug)]
struct Place {
    root: NodeId,
    /// path elements: Some(field) or None for an index
    path: Vec<Option<String>>,
}

impl Place {
    fn whole(&self) -> bool {
        self.path.is_empty()
    }
    fn overlaps(&self, o: &Place) -> bool {
        if self.root != o.root {
            return false;
        }
        for (a, b) in self.path.iter().zip(o.path.iter()) {
            match (a, b) {
                (Some(x), Some(y)) if x != y => return false,
                _ => {}
            }
        }
        true
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ctx {
    /// value is borrowed or read
    Read,
    /// value is consumed (moved if it is a non-Copy place)
    Move,
}

struct Loop {
    breaks: St,
    conts: St,
}

struct Oc<'a> {
    p: &'a Program,
    info: &'a TypeInfo,
    diags: &'a mut Diags,
    roots: HashMap<NodeId, Root>,
    st: St,
    /// (root, mutable freeze, span of the view/loop/match)
    freezes: Vec<(NodeId, bool, Span)>,
    loops: Vec<Loop>,
    stmt_start: Span,
    /// parameter names of the callee whose arguments are being checked (empty: unknown)
    pnames: Vec<String>,
    /// places that copy their value instead of moving it
    copies: &'a mut HashSet<NodeId>,
}

/// Checks every body. Returns the places where a value is copied implicitly: plain (unmarked)
/// uses that would move out of a borrow, a field or an element, or move a value that is used
/// again. Values that hold handles or a type parameter never copy implicitly (`auto_copy`).
pub fn check(p: &Program, info: &TypeInfo, diags: &mut Diags) -> HashSet<NodeId> {
    let mut copies = HashSet::new();
    for fi in 0..p.files.len() {
        for ii in 0..p.files[fi].items.len() {
            // A use after a move turns the move into a copy, which changes the state after it:
            // repeat until nothing changes.
            loop {
                let n = copies.len();
                let mut d = Diags::default();
                check_item(p, info, &mut d, fi, ii, &mut copies);
                if copies.len() == n {
                    for x in d.list {
                        diags.push(x);
                    }
                    break;
                }
            }
        }
    }
    copies
}

/// Is an implicit copy of `t` cheap and free of side effects? Strings, collections and plain
/// data share their storage until written. Channel ends, locks, tasks and connections are
/// handles (a copied sender keeps its channel open), and a type parameter may stand for one.
fn auto_copy(p: &Program, t: &Ty, seen: &mut Vec<Ty>) -> bool {
    match t {
        Ty::Str | Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Unit | Ty::Fn(_) => true,
        Ty::Vec(a) | Ty::Set(a) | Ty::Opt(a) => auto_copy(p, a, seen),
        Ty::Map(a, b) | Ty::Res(a, b) => auto_copy(p, a, seen) && auto_copy(p, b, seen),
        Ty::Adt(id, args) => {
            if seen.contains(t) {
                return true;
            }
            seen.push(t.clone());
            let a = p.adt(*id);
            let mut ok = |x: &Ty| auto_copy(p, &subst_list(x, &a.params, args), seen);
            a.fields().iter().all(|(_, x)| ok(x)) && a.variants().iter().all(|(_, xs)| xs.iter().all(&mut ok))
        }
        _ => false,
    }
}

fn check_item(p: &Program, info: &TypeInfo, diags: &mut Diags, fi: usize, ii: usize, copies: &mut HashSet<NodeId>) {
    {
        {
            let item = &p.files[fi].items[ii];
            let mut oc = Oc { p, info, copies, diags: &mut *diags, roots: HashMap::new(), st: St::live(), freezes: vec![], loops: vec![], stmt_start: Span::default(), pnames: vec![] };
            match &item.kind {
                ItemKind::Fn(fd) => {
                    let Some(fid) = p.fns.iter().position(|d| d.loc == Some((fi, ii))) else { return };
                    let def = p.func(fid as FnId).clone();
                    if let (Some(sid), Some(m), Some((_, oty))) = (def.self_id, def.self_mode, &def.owner) {
                        let mode = match m {
                            Mode::Read => RMode::Read,
                            Mode::Mut => RMode::Mut,
                            Mode::Own => RMode::Owned,
                        };
                        let copy = is_copy(p, info, oty);
                        oc.roots.insert(sid, Root { name: "self".into(), mode, kind: RKind::SelfParam, copy, decl: def.span });
                    }
                    for pd in &def.params {
                        let mode = match pd.mode {
                            Mode::Read => RMode::Read,
                            Mode::Mut => RMode::Mut,
                            Mode::Own => RMode::Owned,
                        };
                        let copy = is_copy(p, info, &pd.ty);
                        oc.roots.insert(pd.id, Root { name: pd.name.clone(), mode, kind: RKind::Param, copy, decl: pd.span });
                    }
                    let unit_ret = def.ret == Ty::Unit && def.err.is_none();
                    oc.block(&fd.body, if unit_ret { Ctx::Read } else { Ctx::Move });
                }
                ItemKind::Test(t) => oc.block(&t.body, Ctx::Read),
                ItemKind::Contract(c) => {
                    if let Some(cr) = p.contracts.iter().find(|x| x.loc == (fi, ii)) {
                        if let Some(fid) = cr.func {
                            let def = p.func(fid).clone();
                            if let Some(sid) = def.self_id {
                                oc.roots.insert(sid, Root { name: "self".into(), mode: RMode::Read, kind: RKind::SelfParam, copy: false, decl: def.span });
                            }
                            for pd in &def.params {
                                oc.roots.insert(pd.id, Root { name: pd.name.clone(), mode: RMode::Read, kind: RKind::Param, copy: is_copy(p, info, &pd.ty), decl: pd.span });
                            }
                            oc.roots.insert(cr.result_id, Root { name: "result".into(), mode: RMode::Read, kind: RKind::Param, copy: true, decl: def.span });
                        }
                    }
                    oc.expr(&c.cond, Ctx::Read);
                }
                ItemKind::Const(c) => oc.expr(&c.value, Ctx::Read),
                _ => {}
            }
        }
    }
}

impl<'a> Oc<'a> {
    fn err(&mut self, d: Diag) {
        self.diags.push(d);
    }
    fn src(&self, sp: Span) -> String {
        self.p.sm.text(sp).to_string()
    }
    fn ty(&self, e: &Expr) -> Ty {
        self.info.ty.get(&e.id).cloned().unwrap_or(Ty::Err)
    }
    fn copy_ty(&self, t: &Ty) -> bool {
        is_copy(self.p, self.info, t)
    }

    fn declare(&mut self, id: NodeId, name: &str, mode: RMode, kind: RKind, decl: Span) {
        let ty = self.info.locals.get(&id).cloned().unwrap_or(Ty::Err);
        let copy = self.copy_ty(&ty);
        self.roots.insert(id, Root { name: name.to_string(), mode, kind, copy, decl });
        self.st.m.remove(&id);
    }

    /// The place an expression denotes, if any.
    fn place(&self, e: &Expr) -> Option<Place> {
        match &e.kind {
            ExprKind::Ident(_) | ExprKind::SelfVal => match self.p.res.get(&e.id) {
                Some(Res::Local(id)) => Some(Place { root: *id, path: vec![] }),
                _ => None,
            },
            ExprKind::Field(b, f) => {
                self.info.fields.get(&e.id)?;
                let mut pl = self.place(b)?;
                pl.path.push(Some(f.name.clone()));
                Some(pl)
            }
            ExprKind::Index(b, i) => {
                if matches!(i.kind, ExprKind::Range(..)) {
                    return None;
                }
                let mut pl = self.place(b)?;
                pl.path.push(None);
                Some(pl)
            }
            _ => None,
        }
    }

    /// Visits the non-place parts of a place expression (index expressions).
    fn place_parts(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Field(b, _) => self.place_parts(b),
            ExprKind::Index(b, i) => {
                self.place_parts(b);
                self.expr(i, Ctx::Read);
            }
            _ => {}
        }
    }

    fn root_name(&self, r: NodeId) -> String {
        self.roots.get(&r).map(|x| x.name.clone()).unwrap_or_else(|| "?".into())
    }

    fn check_live(&mut self, pl: &Place, span: Span) {
        if !self.st.reach {
            return;
        }
        if let Some(mv) = self.st.m.get(&pl.root).cloned() {
            let (Mv::Moved(site) | Mv::Maybe(site)) = mv;
            if let Some(id) = site.copy {
                self.copies.insert(id);
                self.st.m.remove(&pl.root);
                return;
            }
            let at = site.at;
            let name = self.root_name(pl.root);
            let (l, c) = self.p.sm.file(at.file).line_col(at.lo);
            let maybe = matches!(mv, Mv::Maybe(_));
            let msg = if maybe { format!("'{}' may have been moved and is used again", name) } else { format!("moved '{}' used again", name) };
            let why = format!("'{}' was moved at {}:{} ({}); a moved value cannot be used until it is reassigned", name, l, c, self.src(at));
            self.err(Diag::new("E204", span, msg).fix(format!("{}.copy()", name), at).why(why));
            // report once
            self.st.m.remove(&pl.root);
        }
    }

    fn check_frozen(&mut self, pl: &Place, span: Span, write: bool) {
        for (r, mutable, at) in self.freezes.clone() {
            if r == pl.root && (write || mutable) {
                let name = self.root_name(r);
                let (l, c) = self.p.sm.file(at.file).line_col(at.lo);
                let what = if write { "modify or move" } else { "use" };
                self.err(Diag::new("E208", span, format!("cannot {} '{}' while it is viewed (since {}:{})", what, name, l, c)));
                return;
            }
        }
    }

    fn read_place(&mut self, pl: &Place, span: Span) {
        self.check_live(pl, span);
        self.check_frozen(pl, span, false);
    }

    fn mutate_place(&mut self, pl: &Place, span: Span, whole_assign: bool) {
        if !whole_assign {
            self.check_live(pl, span);
        }
        self.check_frozen(pl, span, true);
        let Some(r) = self.roots.get(&pl.root).cloned() else { return };
        if r.mode == RMode::Read {
            let mut d = Diag::new("E202", span, format!("cannot mutate read-only '{}'", r.name));
            match r.kind {
                RKind::Param => d = d.fix(format!("mut {}", self.src(r.decl)), r.decl),
                RKind::SelfParam => d = d.why("The method takes `self` read-only; declare it `mut self` to modify the receiver."),
                RKind::View => d = d.why("A `view x` is read-only; use `view mut x` to modify the viewed value."),
                RKind::ForBind => d = d.why("Loop variables borrow the elements read-only; index the container to modify: v[i] = ..."),
                RKind::MatchBind => d = d.why("Bindings of a matched place are read-only; use `match mut x` to modify the payload in place."),
                RKind::Local => {}
            }
            self.err(d);
        }
    }

    fn auto(&self, e: &Expr) -> bool {
        auto_copy(self.p, &self.ty(e), &mut vec![])
    }

    /// `explicit`: the program says `own`, so the value must move.
    fn move_place(&mut self, pl: &Place, e: &Expr, site: Span, explicit: bool) {
        let Some(r) = self.roots.get(&pl.root).cloned() else { return };
        let auto = !explicit && self.auto(e);
        if auto {
            let viewed = self.freezes.iter().any(|f| f.0 == pl.root);
            if !pl.whole() || r.mode != RMode::Owned || viewed {
                self.copies.insert(e.id);
            }
            if self.copies.contains(&e.id) {
                self.read_place(pl, e.span);
                return;
            }
        }
        if !pl.whole() {
            self.check_live(pl, e.span);
            let src = self.src(e.span);
            self.err(Diag::new("E210", e.span, format!("cannot move out of field or element '{}'", src)).fix(format!("{}.copy()", src), e.span));
            return;
        }
        self.check_live(pl, e.span);
        self.check_frozen(pl, e.span, true);
        match r.mode {
            RMode::Owned => {
                if self.st.reach {
                    self.st.m.insert(pl.root, Mv::Moved(Site { at: site, copy: auto.then_some(e.id) }));
                }
            }
            _ => {
                let code = match r.kind {
                    RKind::Param | RKind::SelfParam => "E201",
                    _ => "E205",
                };
                let msg = if code == "E201" { format!("cannot move borrowed '{}'", r.name) } else { format!("implicit copy of non-Copy '{}'", r.name) };
                self.err(Diag::new(code, e.span, msg).fix(format!("{}.copy()", r.name), e.span));
            }
        }
    }

    /// Uses an expression whose value is consumed (moved if it is a non-Copy place).
    fn consume(&mut self, e: &Expr, site: Span) {
        self.consume_as(e, site, false)
    }

    fn consume_as(&mut self, e: &Expr, site: Span, explicit: bool) {
        let t = self.ty(e);
        if let Some(pl) = self.place(e) {
            self.place_parts(e);
            if self.copy_ty(&t) || t.is_err() {
                self.read_place(&pl, e.span);
            } else {
                self.move_place(&pl, e, site, explicit);
            }
        } else {
            self.expr(e, Ctx::Move);
        }
    }

    // ------------------------------------------------------------------ blocks

    fn block(&mut self, b: &Block, ctx: Ctx) {
        let saved: Vec<NodeId> = vec![];
        let _ = saved;
        for s in &b.stmts {
            self.stmt(s);
        }
        if let Some(t) = &b.tail {
            self.stmt_start = t.span;
            self.expr(t, ctx);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        self.stmt_start = s.span;
        match &s.kind {
            StmtKind::Let { bind, init } => {
                self.consume(init, init.span);
                self.declare(bind.id, &bind.name.name, RMode::Owned, RKind::Local, bind.name.span);
            }
            StmtKind::Assign { op, target, value } => self.assign(*op, target, value),
            StmtKind::While { cond, body } => {
                self.loop_body(Some(cond), body, &[]);
            }
            StmtKind::For { a, b, own, iter, body } => {
                let kind = self.info.fors.get(&a.id).copied();
                let mut frozen = None;
                if let ExprKind::Range(x, y) = &iter.kind {
                    for v in [x, y].into_iter().flatten() {
                        self.expr(v, Ctx::Read);
                    }
                } else if *own {
                    self.consume_as(iter, iter.span, true);
                } else if let Some(pl) = self.place(iter) {
                    self.place_parts(iter);
                    self.read_place(&pl, iter.span);
                    frozen = Some(pl.root);
                } else {
                    self.expr(iter, Ctx::Read);
                }
                let elem_mode = if *own || kind == Some(ForKind::Chan) { RMode::Owned } else { RMode::Read };
                let mut binds: Vec<(NodeId, String, RMode, Span)> = vec![];
                match (b, kind) {
                    (Some(b), Some(ForKind::Vec)) | (Some(b), Some(ForKind::Slice)) => {
                        binds.push((a.id, a.name.name.clone(), RMode::Owned, a.name.span));
                        binds.push((b.id, b.name.name.clone(), elem_mode, b.name.span));
                    }
                    (Some(b), _) => {
                        binds.push((a.id, a.name.name.clone(), elem_mode, a.name.span));
                        binds.push((b.id, b.name.name.clone(), elem_mode, b.name.span));
                    }
                    (None, Some(ForKind::Range)) => binds.push((a.id, a.name.name.clone(), RMode::Owned, a.name.span)),
                    (None, _) => binds.push((a.id, a.name.name.clone(), elem_mode, a.name.span)),
                }
                if let Some(r) = frozen {
                    self.freezes.push((r, false, iter.span));
                }
                self.loop_body(None, body, &binds);
                if frozen.is_some() {
                    self.freezes.pop();
                }
            }
            StmtKind::Assert { cond, .. } => self.expr(cond, Ctx::Read),
            StmtKind::Expr(e) => self.expr(e, Ctx::Read),
        }
    }

    /// Checks a loop body twice so that moves in one iteration are seen by the next.
    fn loop_body(&mut self, cond: Option<&Expr>, body: &Block, binds: &[(NodeId, String, RMode, Span)]) {
        let entry = self.st.clone();
        let mut head = entry.clone();
        let mut exit = St::dead();
        for _pass in 0..2 {
            self.st = head.clone();
            if let Some(c) = cond {
                self.expr(c, Ctx::Read);
            }
            let after_cond = self.st.clone();
            for (id, name, mode, sp) in binds {
                let kind = if *mode == RMode::Owned && name != "_" { RKind::Local } else { RKind::ForBind };
                self.declare(*id, name, *mode, kind, *sp);
            }
            self.loops.push(Loop { breaks: St::dead(), conts: St::dead() });
            self.block(body, Ctx::Read);
            let lp = self.loops.pop().unwrap();
            let end = self.st.join(&lp.conts);
            let infinite = matches!(cond.map(|c| &c.kind), Some(ExprKind::Bool(true)));
            exit = if infinite { lp.breaks.clone() } else { after_cond.join(&lp.breaks) };
            head = entry.join(&end);
            // loop-local bindings do not survive the iteration
            for (id, ..) in binds {
                head.m.remove(id);
                exit.m.remove(id);
            }
        }
        self.st = exit;
    }

    fn assign(&mut self, op: AssignOp, target: &Expr, value: &Expr) {
        let Some(pl) = self.place(target) else {
            self.expr(target, Ctx::Read);
            self.expr(value, Ctx::Read);
            return;
        };
        if op == AssignOp::Set {
            self.consume(value, value.span);
            self.place_parts(target);
            self.mutate_place(&pl, target.span, pl.whole());
            if pl.whole() && self.st.reach {
                self.st.m.remove(&pl.root);
            }
        } else {
            self.expr(value, Ctx::Read);
            self.place_parts(target);
            self.mutate_place(&pl, target.span, false);
        }
    }

    // ------------------------------------------------------------------ expressions

    fn expr(&mut self, e: &Expr, ctx: Ctx) {
        if ctx == Ctx::Move
            && self.place(e).is_some() {
                self.consume(e, e.span);
                return;
            }
        match &e.kind {
            ExprKind::Ident(_) | ExprKind::SelfVal | ExprKind::Field(..) | ExprKind::Index(..) if self.place(e).is_some() => {
                let pl = self.place(e).unwrap();
                self.place_parts(e);
                self.read_place(&pl, e.span);
            }
            ExprKind::Index(b, i) => {
                // range index: a temporary slice/Str of the base
                if let Some(pl) = self.place(b) {
                    self.place_parts(b);
                    self.read_place(&pl, b.span);
                } else {
                    self.expr(b, Ctx::Read);
                }
                self.expr(i, Ctx::Read);
            }
            ExprKind::Field(b, _) => self.expr(b, Ctx::Read),
            ExprKind::StructLit { fields, .. } => {
                for (_, v) in fields {
                    self.consume(v, v.span);
                }
            }
            ExprKind::VecLit(es) => {
                for x in es {
                    self.consume(x, x.span);
                }
            }
            ExprKind::Call { callee, args } => self.call(e, callee, args, false),
            ExprKind::MethodCall { recv, args, .. } => self.method_call(e, recv, args, false),
            ExprKind::Spawn(x) => match &x.kind {
                ExprKind::Call { callee, args } => self.call(x, callee, args, true),
                ExprKind::MethodCall { recv, args, .. } => self.method_call(x, recv, args, true),
                _ => self.expr(x, Ctx::Read),
            },
            ExprKind::Try(x) => self.consume(x, x.span),
            ExprKind::Return(v) => {
                if let Some(v) = v {
                    self.consume(v, v.span);
                }
                self.st = St::dead();
            }
            ExprKind::Break => {
                let st = self.st.clone();
                if let Some(l) = self.loops.last_mut() {
                    l.breaks = l.breaks.join(&st);
                }
                self.st = St::dead();
            }
            ExprKind::Continue => {
                let st = self.st.clone();
                if let Some(l) = self.loops.last_mut() {
                    l.conts = l.conts.join(&st);
                }
                self.st = St::dead();
            }
            ExprKind::If { cond, then, els } => {
                self.expr(cond, Ctx::Read);
                let before = self.st.clone();
                self.block(then, ctx);
                let after_then = std::mem::replace(&mut self.st, before);
                if let Some(el) = els { self.expr(el, ctx) }
                self.st = after_then.join(&self.st);
            }
            ExprKind::Block(b) | ExprKind::Unsafe { body: b, .. } => self.block(b, ctx),
            ExprKind::Match { own, mutable, scrut, arms } => self.match_expr(*own, *mutable, scrut, arms, ctx),
            ExprKind::View { mutable, bind, src, body } => {
                let kind = self.info.views.get(&bind.id).copied().unwrap_or(ViewKind::Place);
                let mut frozen = None;
                match kind {
                    ViewKind::Lock => {
                        self.expr(src, Ctx::Read);
                    }
                    _ => {
                        // the viewed place: for v[a..b] it is v
                        let (pe, range) = match &src.kind {
                            ExprKind::Index(b, i) if matches!(i.kind, ExprKind::Range(..)) => (&**b, Some(&**i)),
                            _ => (&**src, None),
                        };
                        if let Some(r) = range {
                            self.expr(r, Ctx::Read);
                        }
                        match self.place(pe) {
                            Some(pl) => {
                                self.place_parts(pe);
                                if *mutable {
                                    self.mutate_place(&pl, pe.span, false);
                                } else {
                                    self.read_place(&pl, pe.span);
                                }
                                frozen = Some(pl.root);
                            }
                            None => self.expr(pe, Ctx::Read),
                        }
                    }
                }
                let mode = if *mutable { RMode::Mut } else { RMode::Read };
                self.declare(bind.id, &bind.name.name, mode, RKind::View, bind.name.span);
                if let Some(r) = frozen {
                    self.freezes.push((r, *mutable, e.span));
                }
                self.block(body, ctx);
                if frozen.is_some() {
                    self.freezes.pop();
                }
            }
            ExprKind::AssignExpr { op, target, value } => self.assign(*op, target, value),
            ExprKind::Str(_) | ExprKind::Unary(..) | ExprKind::Binary(..) | ExprKind::Range(..) => {
                crate::typeck::walk_children(e, &mut |c| self.expr(c, Ctx::Read));
            }
            _ => {}
        }
    }

    fn match_expr(&mut self, own: bool, mutable: bool, scrut: &Expr, arms: &[Arm], ctx: Ctx) {
        let scrut_place = self.place(scrut);
        let (bind_mode, kind, frozen): (RMode, RKind, Option<(NodeId, bool)>) = if own {
            self.consume_as(scrut, scrut.span, true);
            (RMode::Owned, RKind::Local, None)
        } else if mutable {
            match &scrut_place {
                Some(pl) => {
                    self.place_parts(scrut);
                    self.mutate_place(pl, scrut.span, false);
                    (RMode::Mut, RKind::MatchBind, Some((pl.root, true)))
                }
                None => {
                    // a temporary scrutinee is owned by the match: places inside it are moved
                    self.expr(scrut, Ctx::Move);
                    (RMode::Owned, RKind::Local, None)
                }
            }
        } else {
            match &scrut_place {
                Some(pl) => {
                    self.place_parts(scrut);
                    self.read_place(pl, scrut.span);
                    (RMode::Read, RKind::MatchBind, Some((pl.root, false)))
                }
                None => {
                    // a temporary scrutinee is owned by the match: places inside it are moved
                    self.expr(scrut, Ctx::Move);
                    (RMode::Owned, RKind::Local, None)
                }
            }
        };
        let before = self.st.clone();
        let mut out = St::dead();
        for arm in arms {
            self.st = before.clone();
            let mut binds = vec![];
            collect_binds(&arm.pat, &mut binds);
            let mut needs_freeze = false;
            for (id, name, sp) in &binds {
                self.declare(*id, name, bind_mode, kind, *sp);
                if !self.roots[id].copy {
                    needs_freeze = true;
                }
            }
            let pushed = match frozen {
                Some((r, m)) if needs_freeze || m => {
                    self.freezes.push((r, m, scrut.span));
                    true
                }
                _ => false,
            };
            if let Some(g) = &arm.guard {
                self.expr(g, Ctx::Read);
            }
            self.expr(&arm.body, ctx);
            if pushed {
                self.freezes.pop();
            }
            out = out.join(&self.st);
        }
        if arms.is_empty() {
            out = before;
        }
        self.st = out;
    }

    // ------------------------------------------------------------------ calls

    fn call(&mut self, e: &Expr, callee: &Expr, args: &[Arg], spawn: bool) {
        let info = self.info.calls.get(&e.id).cloned();
        let (modes, name): (Vec<Mode>, String) = match &info {
            Some(Callee::Fn { fid, .. }) => {
                let fd = self.p.func(*fid);
                self.pnames = fd.params.iter().map(|p| p.name.clone()).collect();
                (fd.params.iter().map(|p| p.mode).collect(), fd.qual_name())
            }
            Some(Callee::Variant { .. }) => {
                // payloads are value contexts: implicit moves, no markers
                for a in args {
                    self.marker_not_allowed(a, "a variant payload");
                    self.consume(&a.expr, a.expr.span);
                }
                return;
            }
            Some(Callee::Indirect) => {
                self.expr(callee, Ctx::Read);
                match self.info.ty.get(&callee.id) {
                    Some(Ty::Fn(f)) => (f.params.iter().map(|(m, _)| Mode::from(*m)).collect(), self.src(callee.span)),
                    _ => (args.iter().map(|_| Mode::Read).collect(), self.src(callee.span)),
                }
            }
            _ => (args.iter().map(|_| Mode::Read).collect(), self.src(callee.span)),
        };
        self.args(e, &name, None, &modes, args, spawn);
    }

    fn method_call(&mut self, e: &Expr, recv: &Expr, args: &[Arg], spawn: bool) {
        let info = self.info.calls.get(&e.id).cloned();
        let is_module = matches!(&recv.kind, ExprKind::Ident(_)) && matches!(self.p.res.get(&recv.id), Some(Res::Module(_)));
        let is_static = matches!(&recv.kind, ExprKind::TypePath { .. });
        let (modes, self_mode, name): (Vec<Mode>, Option<Mode>, String) = match &info {
            Some(Callee::Fn { fid, .. }) => {
                let fd = self.p.func(*fid);
                self.pnames = fd.params.iter().map(|p| p.name.clone()).collect();
                (fd.params.iter().map(|p| p.mode).collect(), fd.self_mode, fd.qual_name())
            }
            Some(Callee::Trait { name }) => {
                let mut r = (args.iter().map(|_| Mode::Read).collect::<Vec<_>>(), Some(Mode::Read), name.clone());
                if let Some(Ty::Param(pid)) = self.info.ty.get(&recv.id) {
                    for b in &self.p.params[*pid as usize].bounds {
                        if let Bound::Trait(t) = b {
                            if let Some(m) = self.p.trait_has_method(*t, name) {
                                r = (m.params.iter().map(|(m, _)| *m).collect(), Some(m.self_mode), name.clone());
                            }
                        }
                    }
                }
                r
            }
            _ => (args.iter().map(|_| Mode::Read).collect(), Some(Mode::Read), "method".into()),
        };
        let recv_arg = if is_module || is_static { None } else { Some((recv, self_mode.unwrap_or(Mode::Read))) };
        self.args(e, &name, recv_arg, &modes, args, spawn);
    }



    fn marker_not_allowed(&mut self, a: &Arg, what: &str) {
        if let Some(ms) = a.mode_span {
            if a.mode != Mode::Read {
                let m = if a.mode == Mode::Mut { "mut" } else { "own" };
                if !(a.mode == Mode::Own && what == "a variant payload") {
                    self.err(Diag::new("E212", ms, format!("'{}' marker not allowed on {}", m, what)).fix("", Span::new(ms.file, ms.lo, a.expr.span.lo)));
                }
            }
        }
    }

    fn args(&mut self, _e: &Expr, name: &str, recv: Option<(&Expr, Mode)>, modes: &[Mode], args: &[Arg], spawn: bool) {
        // nested calls in the arguments reuse the field: keep this callee's names
        let pnames = std::mem::take(&mut self.pnames);
        // marker checks
        for (i, a) in args.iter().enumerate() {
            let pm = modes.get(i).copied().unwrap_or(Mode::Read);
            let t = self.ty(&a.expr);
            let copy = self.copy_ty(&t) || t.is_err();
            let is_place = self.place(&a.expr).is_some();
            let src = self.src(a.expr.span);
            let marker_span = a.mode_span.map(|ms| Span::new(ms.file, ms.lo, a.expr.span.lo));
            if spawn {
                if a.mode == Mode::Mut || pm == Mode::Mut {
                    self.err(Diag::new("E211", a.expr.span, format!("spawn argument '{}' must be owned, not mut", src)));
                } else if is_place && !copy && a.mode != Mode::Own && !self.auto(&a.expr) {
                    let pl = self.place(&a.expr).unwrap();
                    let owned_root = pl.whole() && self.roots.get(&pl.root).is_some_and(|r| r.mode == RMode::Owned);
                    let fix = if owned_root { format!("own {}", src) } else { format!("{}.copy()", src) };
                    self.err(Diag::new("E211", a.expr.span, format!("spawn argument '{}' must be owned", src)).fix(fix, a.expr.span));
                }
                continue;
            }
            match (pm, a.mode) {
                (Mode::Read, Mode::Read) => {}
                (Mode::Read, m) => {
                    let ms = if m == Mode::Mut { "mut" } else { "own" };
                    self.err(Diag::new("E212", a.expr.span, format!("parameter {} of {} is not {}", pdesc(&pnames, i), name, ms)).fix("", marker_span.unwrap_or(a.expr.span.empty_at())));
                }
                (Mode::Mut, Mode::Mut) => {
                    if !is_place {
                        self.err(Diag::new("E215", a.expr.span, "a mut argument must be a variable or field").fix(format!("tmp := {}\n", src), self.stmt_start.empty_at()));
                    }
                }
                (Mode::Mut, Mode::Read) => {
                    if is_place {
                        self.err(Diag::new("E203", a.expr.span, format!("missing 'mut' for parameter {} of {}", pdesc(&pnames, i), name)).fix(format!("mut {}", src), a.expr.span));
                    } else {
                        self.err(Diag::new("E215", a.expr.span, "a mut argument must be a variable or field").fix(format!("tmp := {}\n", src), self.stmt_start.empty_at()));
                    }
                }
                (Mode::Mut, Mode::Own) => {
                    self.err(Diag::new("E212", a.expr.span, format!("parameter {} of {} is mut, not own", pdesc(&pnames, i), name)).fix("mut ", marker_span.unwrap_or(a.expr.span.empty_at())));
                }
                (Mode::Own, Mode::Own) => {}
                (Mode::Own, Mode::Read) => {
                    if is_place && !copy && !self.auto(&a.expr) {
                        self.err(Diag::new("E206", a.expr.span, format!("missing 'own' for parameter {} of {}", pdesc(&pnames, i), name)).fix(format!("own {}", src), a.expr.span));
                    }
                }
                (Mode::Own, Mode::Mut) => {
                    self.err(Diag::new("E212", a.expr.span, format!("parameter {} of {} is own, not mut", pdesc(&pnames, i), name)).fix("own ", marker_span.unwrap_or(a.expr.span.empty_at())));
                }
            }
        }
        // exclusivity: places lent mut or moved must not overlap other non-Copy arguments
        let mut uses: Vec<(Place, bool, Span, bool, Option<NodeId>)> = vec![]; // (place, exclusive, span, copy, can copy)
        if let Some((r, m)) = recv {
            if let Some(pl) = self.place(r) {
                let t = self.ty(r);
                uses.push((pl, m != Mode::Read, r.span, self.copy_ty(&t), None));
            }
        }
        for (i, a) in args.iter().enumerate() {
            if let Some(pl) = self.place(&a.expr) {
                let pm = modes.get(i).copied().unwrap_or(Mode::Read);
                let t = self.ty(&a.expr);
                let copy = self.copy_ty(&t);
                let excl = !copy && (pm == Mode::Mut || (pm == Mode::Own && a.mode == Mode::Own));
                let can_copy = pm == Mode::Own && a.mode == Mode::Read && self.auto(&a.expr);
                uses.push((pl, excl || (pm == Mode::Mut), a.expr.span, copy, can_copy.then_some(a.expr.id)));
            }
        }
        for i in 0..uses.len() {
            if !uses[i].1 {
                continue;
            }
            for j in 0..uses.len() {
                if i == j || uses[j].3 {
                    continue;
                }
                if uses[i].0.overlaps(&uses[j].0) && (j > i || !uses[j].1) {
                    if let Some(id) = uses[j].4 {
                        self.copies.insert(id);
                        continue;
                    }
                    let name_i = self.src(uses[i].2);
                    let other = self.src(uses[j].2);
                    self.err(Diag::new("E207", uses[j].2, format!("'{}' is passed as mut or moved and also used in the same call", name_i)).fix(format!("{}.copy()", other), uses[j].2));
                }
            }
        }
        // receiver
        if let Some((r, m)) = recv {
            match m {
                Mode::Read => self.expr(r, Ctx::Read),
                Mode::Mut => match self.place(r) {
                    Some(pl) => {
                        self.place_parts(r);
                        self.mutate_place(&pl, r.span, false);
                    }
                    None => self.expr(r, Ctx::Read),
                },
                Mode::Own => {
                    if spawn && self.place(r).is_some() {
                        let src = self.src(r.span);
                        self.err(Diag::new("E211", r.span, format!("spawn receiver '{}' must be owned", src)).fix(format!("{}.copy()", src), r.span));
                    }
                    self.consume(r, r.span);
                }
            }
        }
        // arguments in order
        for (i, a) in args.iter().enumerate() {
            let pm = modes.get(i).copied().unwrap_or(Mode::Read);
            let site = match a.mode_span {
                Some(ms) => ms.to(a.expr.span),
                None => a.expr.span,
            };
            if spawn {
                if a.mode == Mode::Own || pm == Mode::Own || self.auto(&a.expr) {
                    self.consume_as(&a.expr, site, a.mode == Mode::Own);
                } else {
                    self.expr(&a.expr, Ctx::Read);
                }
                continue;
            }
            match pm {
                Mode::Read => self.expr(&a.expr, Ctx::Read),
                Mode::Mut => match self.place(&a.expr) {
                    Some(pl) => {
                        self.place_parts(&a.expr);
                        self.mutate_place(&pl, a.expr.span, false);
                    }
                    None => self.expr(&a.expr, Ctx::Read),
                },
                Mode::Own => self.consume_as(&a.expr, site, a.mode == Mode::Own),
            }
        }
    }
}

fn collect_binds(p: &Pat, out: &mut Vec<(NodeId, String, Span)>) {
    match &p.kind {
        PatKind::Bind(id) => out.push((p.id, id.name.clone(), id.span)),
        PatKind::Variant { args, .. } => {
            for a in args {
                collect_binds(a, out);
            }
        }
        PatKind::Or(alts) => {
            for a in alts {
                collect_binds(a, out);
            }
        }
        _ => {}
    }
}

/// "'name'" of parameter `i`, or its position when the names are unknown (function values).
fn pdesc(names: &[String], i: usize) -> String {
    match names.get(i) {
        Some(n) => format!("'{}'", n),
        None => format!("{}", i + 1),
    }
}

#[cfg(test)]
mod tests {
    use crate::driver::testutil::*;

    #[test]
    fn moves_are_flow_sensitive() {
        let take = "fn take(own s Str) i64 { s.len() }\n";
        assert_eq!(check_src(&format!("{}fn main() {{\n  s := \"a\".upper()\n  take(own s)\n  print(s)\n}}\n", take)).1, vec!["E204"]);
        // reassignment revives the root
        assert!(check_src(&format!("{}fn main() {{\n  s := \"a\".upper()\n  take(own s)\n  s = \"b\"\n  print(s)\n}}\n", take)).1.is_empty());
        // a move in one branch kills the root after the branch
        assert_eq!(check_src(&format!("{}fn main() {{\n  s := \"a\".upper()\n  if true {{ take(own s) }}\n  print(s)\n}}\n", take)).1, vec!["E204"]);
        // a move in a loop of a root declared outside it
        assert_eq!(check_src(&format!("{}fn main() {{\n  s := \"a\".upper()\n  for i in 0..2 {{ take(own s) }}\n}}\n", take)).1, vec!["E204"]);
    }

    #[test]
    fn copy_types_copy() {
        assert!(check_src("struct P { x i64 }\nfn main() {\n  a := 1\n  b := a\n  print(a + b)\n}\n").1.is_empty());
    }

    #[test]
    fn markers_match_parameter_modes() {
        let f = "fn m(mut v Vec<i64>) +alloc { v.push(1) }\nfn o(own v Vec<i64>) i64 { v.len() }\n";
        assert_eq!(check_src(&format!("{}fn main() {{\n  v := [1]\n  m(v)\n}}\n", f)).1, vec!["E203"]);
        assert_eq!(check_src(&format!("{}fn main() {{\n  v := [1]\n  print(o(v), o(v))\n}}\n", f)).1, Vec::<&str>::new());
        assert_eq!(check_src("fn o(own t Tx<i64>) {}\nfn main() {\n  t := Tx<i64>.new(1)\n  o(t)\n}\n").1, vec!["E206"]);
        assert_eq!(check_src(&format!("{}fn main() {{\n  v := [1]\n  print(o(mut v))\n}}\n", f)).1, vec!["E212"]);
        assert!(check_src(&format!("{}fn main() {{\n  v := [1]\n  m(mut v)\n  print(o(own v))\n}}\n", f)).1.is_empty());
        // temporaries need no marker
        assert!(check_src(&format!("{}fn main() {{ print(o([1, 2])) }}\n", f)).1.is_empty());
    }

    #[test]
    fn exclusivity_of_mut_arguments() {
        let f = "fn ap(mut a Vec<i64>, b Vec<i64>) +alloc { a.extend(b.copy()) }\n";
        assert_eq!(check_src(&format!("{}fn main() {{\n  v := [1]\n  ap(mut v, v)\n}}\n", f)).1, vec!["E207"]);
        assert!(check_src(&format!("{}fn main() {{\n  v := [1]\n  w := v.copy()\n  ap(mut v, w)\n}}\n", f)).1.is_empty());
        // Copy arguments never conflict
        assert!(check_src("fn main() {\n  v := [1]\n  v.push(v[0])\n}\n").1.is_empty());
    }

    #[test]
    fn views_freeze_their_source() {
        assert_eq!(check_src("fn main() {\n  v := [1, 2]\n  view s in v[0..1] {\n    v.push(3)\n  }\n}\n").1, vec!["E208"]);
        assert!(check_src("fn main() {\n  v := [1, 2]\n  view s in v[0..1] {\n    print(s.len())\n  }\n  v.push(3)\n}\n").1.is_empty());
    }

    #[test]
    fn borrowed_values_cannot_move() {
        assert_eq!(check_src("fn keep(own s Str) Str { s }\nfn f(s Str) Str { keep(own s) }\nfn main() { }\n").1, vec!["E201"]);
        assert_eq!(check_src("fn f(s Str) +alloc { s.push(\"x\") }\nfn main() { }\n").1, vec!["E202"]);
    }

    #[test]
    fn spawn_takes_owned_data() {
        let w = "fn work(v Vec<i64>) i64 { v.len() }\n";
        assert_eq!(check_src(&format!("{}fn main() {{\n  v := [1]\n  t := spawn work(v)\n  print(t.join(), v)\n}}\n", w)).1, Vec::<&str>::new());
        assert_eq!(check_src("fn w(t Tx<i64>) {}\nfn main() {\n  t := Tx<i64>.new(1)\n  h := spawn w(t)\n  h.join()\n}\n").1, vec!["E211"]);
        assert!(check_src(&format!("{}fn main() {{\n  v := [1]\n  t := spawn work(v.copy())\n  print(t.join())\n}}\n", w)).1.is_empty());
    }
}
