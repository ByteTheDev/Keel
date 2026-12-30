//! `keel audit`: every place where safety rests on a human promise.
//!
//! Lists, for user code (the standard library is trusted):
//! * every `unsafe { } reason "..."` block, with its reason;
//! * every `extern "c"` declaration (a C function Keel cannot check);
//! * every function that declares `+unsafe`;
//!
//! each with its effect path: the shortest chain of calls from `main` to the function that
//! contains it. Because `+unsafe` must be declared by every caller, the path is also the list
//! of signatures that carry the effect.
use crate::ast::*;
use crate::resolve::Program;
use crate::types::FnId;
use crate::span::{SourceMap, Span};
use crate::typeck::{walk_children, Callee, TypeInfo};
use crate::map::HashMap;
use std::collections::VecDeque;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Block,
    Extern,
    UnsafeFn,
}

#[derive(Clone, Debug)]
pub struct AuditItem {
    pub kind: Kind,
    pub span: Span,
    /// the function the item is in (or that it declares)
    pub func: String,
    pub reason: Option<String>,
    /// call chain from main, or empty if main does not reach it
    pub path: Vec<String>,
}

impl AuditItem {
    fn kind_str(&self) -> &'static str {
        match self.kind {
            Kind::Block => "unsafe",
            Kind::Extern => "extern",
            Kind::UnsafeFn => "+unsafe",
        }
    }
    /// One line: `unsafe src/x.kl:3:5 in f reason "..." | path: main -> g -> f`.
    pub fn render(&self, sm: &SourceMap) -> String {
        let mut s = format!("{} {} {}", self.kind_str(), sm.loc(self.span), self.func);
        if self.kind == Kind::Block {
            match &self.reason {
                Some(r) => s.push_str(&format!(" reason \"{}\"", r)),
                None => s.push_str(" (no reason given)"),
            }
        }
        if self.path.is_empty() {
            s.push_str(" | path: not reached from main");
        } else {
            s.push_str(&format!(" | path: {}", self.path.join(" -> ")));
        }
        s
    }
    pub fn render_json(&self, sm: &SourceMap) -> String {
        let f = sm.file(self.span.file);
        let (line, col) = f.line_col(self.span.lo);
        let path: Vec<String> = self.path.iter().map(|p| jstr(p)).collect();
        format!(
            "{{\"kind\":\"{}\",\"file\":{},\"line\":{},\"col\":{},\"fn\":{},\"reason\":{},\"path\":[{}]}}",
            self.kind_str(),
            jstr(&f.path),
            line,
            col,
            jstr(&self.func),
            self.reason.as_ref().map_or("null".to_string(), |r| jstr(r)),
            path.join(",")
        )
    }
}

fn jstr(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

pub fn audit(p: &Program, info: &TypeInfo) -> Vec<AuditItem> {
    let mut graph: HashMap<FnId, Vec<FnId>> = HashMap::default();
    let mut blocks: Vec<(FnId, Span, Option<String>)> = vec![];
    let mut main = None;
    for (fid, f) in p.fns.iter().enumerate() {
        let fid = fid as FnId;
        if f.is_std {
            continue;
        }
        if f.name == "main" && f.owner.is_none() && f.module == "main" && !f.is_test_file {
            main = Some(fid);
        }
        let Some(loc) = f.loc else { continue };
        let ItemKind::Fn(fd) = &p.item(loc).kind else { continue };
        let mut callees = vec![];
        let body = Expr { id: u32::MAX, kind: ExprKind::Block(fd.body.clone()), span: fd.body.span };
        scan(&body, info, &mut callees, &mut |sp, r| blocks.push((fid, sp, r)));
        callees.sort();
        callees.dedup();
        graph.insert(fid, callees);
    }
    // shortest call chains from main
    let mut prev: HashMap<FnId, FnId> = HashMap::default();
    if let Some(m) = main {
        let mut q = VecDeque::from([m]);
        prev.insert(m, m);
        while let Some(f) = q.pop_front() {
            for &g in graph.get(&f).map(|v| v.as_slice()).unwrap_or(&[]) {
                if let std::collections::hash_map::Entry::Vacant(e) = prev.entry(g) {
                    e.insert(f);
                    q.push_back(g);
                }
            }
        }
    }
    let path_to = |f: FnId| -> Vec<String> {
        if !prev.contains_key(&f) {
            return vec![];
        }
        let mut v = vec![p.func(f).qual_name()];
        let mut cur = f;
        while prev[&cur] != cur {
            cur = prev[&cur];
            v.push(p.func(cur).qual_name());
        }
        v.reverse();
        v
    };
    let mut items = vec![];
    for (fid, span, reason) in blocks {
        items.push(AuditItem { kind: Kind::Block, span, func: p.func(fid).qual_name(), reason, path: path_to(fid) });
    }
    for (fid, f) in p.fns.iter().enumerate() {
        let fid = fid as FnId;
        if f.is_std {
            continue;
        }
        let is_main = Some(fid) == main;
        if f.abi.is_some() {
            items.push(AuditItem { kind: Kind::Extern, span: f.span, func: f.qual_name(), reason: None, path: path_to(fid) });
        } else if !is_main && f.declared_effects.iter().any(|e| e.name == "unsafe") {
            items.push(AuditItem { kind: Kind::UnsafeFn, span: f.span, func: f.qual_name(), reason: None, path: path_to(fid) });
        }
    }
    items.sort_by_key(|i| (i.span.file, i.span.lo));
    items
}

fn scan(e: &Expr, info: &TypeInfo, callees: &mut Vec<FnId>, on_unsafe: &mut dyn FnMut(Span, Option<String>)) {
    match &e.kind {
        ExprKind::Unsafe { reason, .. } => on_unsafe(e.span, reason.clone()),
        ExprKind::Call { .. } | ExprKind::MethodCall { .. } => {
            if let Some(Callee::Fn { fid, .. }) = info.calls.get(&e.id) {
                callees.push(*fid);
            }
        }
        _ => {}
    }
    // a function named as a value may be called later: count it as a call
    if let Some(crate::typeck::ValRef::Fn { fid, .. }) = info.values.get(&e.id) {
        callees.push(*fid);
    }
    walk_children(e, &mut |c| scan(c, info, callees, on_unsafe));
}

#[cfg(test)]
mod tests {
    use crate::driver::{check, Input};

    #[test]
    fn lists_unsafe_blocks_externs_and_paths() {
        let src = "extern \"c\" fn abs(x i32) i32 +unsafe\n\
                   fn wrap(x i32) i32 +unsafe {\n  unsafe { abs(x) } reason \"abs is total\"\n}\n\
                   fn mid(x i32) i32 +unsafe { wrap(x) }\n\
                   fn main() {\n  print(mid(-3))\n}\n";
        let mut d = crate::diag::Diags::default();
        let c = check(&[Input::new("a.kl", src, "main", false)], &mut d);
        assert!(!d.has_errors(), "{:?}", d.list.iter().map(|x| (x.code, x.msg.clone())).collect::<Vec<_>>());
        let items = super::audit(&c.program, &c.info);
        let lines: Vec<String> = items.iter().map(|i| i.render(&c.program.sm)).collect();
        assert_eq!(lines.len(), 4, "{:#?}", lines);
        assert!(lines[0].starts_with("extern a.kl:1:"), "{}", lines[0]);
        assert!(lines[0].ends_with("path: main -> mid -> wrap -> abs"), "{}", lines[0]);
        assert!(lines[1].starts_with("+unsafe a.kl:2:") && lines[1].contains(" wrap "), "{}", lines[1]);
        assert!(lines[2].starts_with("unsafe a.kl:3:3 wrap reason \"abs is total\""), "{}", lines[2]);
        assert!(lines[2].ends_with("path: main -> mid -> wrap"), "{}", lines[2]);
        assert!(lines[3].contains(" mid ") && lines[3].ends_with("path: main -> mid"), "{}", lines[3]);
        let j = items[2].render_json(&c.program.sm);
        assert!(j.contains("\"reason\":\"abs is total\"") && j.contains("\"path\":[\"main\",\"mid\",\"wrap\"]"), "{}", j);
    }
}
