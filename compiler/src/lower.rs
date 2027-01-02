//! Lowering: typed AST -> C-level IR (see `ir.rs`).
//!
//! * **Monomorphization.** Reachable functions are instantiated per type-argument list,
//!   starting from `main` (or the tests). Generic bodies keep `Ty::Param` in the type tables;
//!   every type is substituted here.
//! * **Ownership.** Owned locals and temporaries are registered in a scope stack and dropped at
//!   scope exit (also on `return`, `break`, `continue` and `?`). A move copies the bits and
//!   zeroes the source, so drops need no flags. Reads borrow places in place.
//! * **Places** are C lvalue strings evaluated where they are used; writes go through a separate
//!   path that makes copy-on-write containers and recursive-field boxes unique first.
//! * **Evaluation order.** Expressions are flattened into statements left to right; a Copy value
//!   read from a place is frozen into a temporary when a later operand has side effects.
//! * Each concrete type gets C glue (drop/copy/eq/hash/show/cmp) and a `KType` descriptor for
//!   the generic runtime containers.
use crate::ast::*;
use crate::ir::*;
use crate::resolve::*;
use crate::span::Span;
use crate::typeck::{self, Callee, ForKind, IndexKind, TryKind, TypeInfo, ValRef, ViewKind};
use crate::types::*;
use crate::map::{HashMap, HashSet};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Build the test runner (tests and contracts) instead of `main`.
    pub tests: bool,
    /// Name the Keel source of the C with `#line` directives, for a debugger.
    pub debug: bool,
}

const G_DROP: u8 = 0;
const G_COPY: u8 = 1;
const G_EQ: u8 = 2;
const G_HASH: u8 = 3;
const G_SHOW: u8 = 4;
const G_CMP: u8 = 5;
const G_SAVE: u8 = 6;
const G_LOAD: u8 = 7;

/// One payload slot of a struct-like value.
#[derive(Clone, Debug)]
struct Slot {
    /// C member path from the value: `f_name`, `u.v1._0`, `v`, `u.ok`.
    path: String,
    /// Field name for Show ("" for positional payloads).
    label: String,
    ty: Ty,
    boxed: bool,
}

#[derive(Clone, Debug)]
enum Shape {
    Struct { name: String, slots: Vec<Slot> },
    /// `tag`: the C member holding the variant index (`some` for options).
    Enum { tag: &'static str, variants: Vec<(String, Vec<Slot>)> },
}

impl Shape {
    fn all_slots(&self) -> Vec<&Slot> {
        match self {
            Shape::Struct { slots, .. } => slots.iter().collect(),
            Shape::Enum { variants, .. } => variants.iter().flat_map(|(_, s)| s.iter()).collect(),
        }
    }
}

/// C string literal for `s`.
pub fn c_str_lit(s: &[u8]) -> String {
    let mut o = String::from("\"");
    let mut prev_hex = false;
    for &b in s {
        let esc = match b {
            b'"' => Some("\\\"".to_string()),
            b'\\' => Some("\\\\".to_string()),
            b'\n' => Some("\\n".to_string()),
            b'\t' => Some("\\t".to_string()),
            b'\r' => Some("\\r".to_string()),
            b'?' => Some("\\?".to_string()),
            0x20..=0x7e => None,
            _ => Some(format!("\\{:03o}", b)),
        };
        match esc {
            Some(e) => {
                o.push_str(&e);
                prev_hex = false;
            }
            None => {
                let _ = prev_hex;
                o.push(b as char);
            }
        }
    }
    o.push('"');
    o
}

// ============================================================================ global state

pub struct Lo<'a> {
    p: &'a Program,
    info: &'a TypeInfo,
    opts: Options,
    tids: HashMap<Ty, usize>,
    cnames: HashMap<Ty, String>,
    used: HashSet<String>,
    structs: Vec<Ty>,
    fntys: Vec<String>,
    glue_done: HashSet<(u8, usize)>,
    glue_queue: Vec<(u8, Ty)>,
    glue: Vec<String>,
    protos: Vec<String>,
    descs: HashSet<usize>,
    desc_queue: Vec<Ty>,
    drop_memo: HashMap<Ty, bool>,
    insts: HashMap<(FnId, Vec<Ty>), String>,
    std_wrappers: HashMap<String, String>,
    queue: VecDeque<(FnId, Vec<Ty>, String)>,
    fns: Vec<Func>,
    consts: HashMap<ConstId, String>,
    const_queue: Vec<ConstId>,
    externs: HashMap<FnId, String>,
    extra: Vec<String>,
    nspawn: usize,
    uses_db: bool,
    uses_net: bool,
    uses_axpy: bool,
    links: Vec<String>,
    /// Absolute path of each source file, by file id (debug builds).
    src_files: HashMap<u32, String>,
}

impl<'a> Lo<'a> {
    fn new(p: &'a Program, info: &'a TypeInfo, opts: Options) -> Lo<'a> {
        Lo {
            p,
            info,
            opts,
            tids: HashMap::default(),
            cnames: HashMap::default(),
            used: HashSet::default(),
            structs: vec![],
            fntys: vec![],
            glue_done: HashSet::default(),
            glue_queue: vec![],
            glue: vec![],
            protos: vec![],
            descs: HashSet::default(),
            desc_queue: vec![],
            drop_memo: HashMap::default(),
            insts: HashMap::default(),
            std_wrappers: HashMap::default(),
            queue: VecDeque::new(),
            fns: vec![],
            consts: HashMap::default(),
            const_queue: vec![],
            externs: HashMap::default(),
            extra: vec![],
            nspawn: 0,
            uses_db: false,
            uses_net: false,
            uses_axpy: false,
            links: vec![],
            src_files: HashMap::default(),
        }
    }

    /// The `#line` position of the Keel source at `sp`: `None` outside a debug build and for std.
    fn src_pos(&mut self, sp: Span) -> Option<SrcPos> {
        if !self.opts.debug {
            return None;
        }
        let p = self.p;
        let file = p.sm.files.get(sp.file as usize)?;
        if file.is_std {
            return None;
        }
        let path = self.src_files.entry(sp.file).or_insert_with(|| {
            std::path::absolute(&file.path).unwrap_or_else(|_| file.path.clone().into()).display().to_string()
        });
        Some(SrcPos { file: path.clone(), line: file.line_col(sp.lo).0 })
    }

    /// The `#line` position of a function defined at `sp`. Code without Keel source of its own
    /// (including std) is `<generated>`. `None` outside a debug build.
    fn fn_pos(&mut self, sp: Option<Span>) -> Option<SrcPos> {
        if !self.opts.debug {
            return None;
        }
        Some(sp.and_then(|sp| self.src_pos(sp)).unwrap_or_else(SrcPos::generated))
    }

    // ------------------------------------------------------------------ type names

    fn tid(&mut self, t: &Ty) -> usize {
        if let Some(i) = self.tids.get(t) {
            return *i;
        }
        let i = self.tids.len();
        self.tids.insert(t.clone(), i);
        i
    }

    fn mangle(&self, t: &Ty) -> String {
        match t {
            Ty::Int(k) => k.name().into(),
            Ty::Float(FloatK::F32) => "f32".into(),
            Ty::Float(FloatK::F64) => "f64".into(),
            Ty::Bool => "bool".into(),
            Ty::Str => "Str".into(),
            Ty::Unit | Ty::Never => "Unit".into(),
            Ty::Ptr => "ptr".into(),
            Ty::Vec(a) => format!("Vec_{}", self.mangle(a)),
            Ty::Set(a) => format!("Set_{}", self.mangle(a)),
            Ty::Slice(a) => format!("Slice_{}", self.mangle(a)),
            Ty::Lock(a) => format!("Lock_{}", self.mangle(a)),
            Ty::Chan(a) => format!("Chan_{}", self.mangle(a)),
            Ty::Tx(a) => format!("Tx_{}", self.mangle(a)),
            Ty::Task(a) => format!("Task_{}", self.mangle(a)),
            Ty::Opt(a) => format!("Opt_{}", self.mangle(a)),
            Ty::Map(a, b) => format!("Map_{}_{}", self.mangle(a), self.mangle(b)),
            Ty::Res(a, b) => format!("Res_{}_{}", self.mangle(a), self.mangle(b)),
            Ty::Opaque(o) => o.name().into(),
            Ty::Fn(_) => "Fn".into(),
            Ty::Adt(id, args) => {
                let a = self.p.adt(*id);
                let mut s = if a.module == "main" || a.is_std { a.name.clone() } else { format!("{}_{}", a.module.replace('.', "_"), a.name) };
                for x in args {
                    s.push('_');
                    s.push_str(&self.mangle(x));
                }
                s
            }
            _ => "X".into(),
        }
    }

    fn fresh_global(&mut self, base: &str) -> String {
        let mut b: String = base.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
        if b.len() > 48 {
            b.truncate(48);
        }
        if self.used.insert(b.clone()) {
            return b;
        }
        let mut i = 2;
        loop {
            let n = format!("{}_{}", b, i);
            if self.used.insert(n.clone()) {
                return n;
            }
            i += 1;
        }
    }

    /// The C type of a concrete Keel type.
    fn cty(&mut self, t: &Ty) -> String {
        match t {
            Ty::Int(k) => k.c().into(),
            Ty::Float(FloatK::F32) => "float".into(),
            Ty::Float(FloatK::F64) => "double".into(),
            Ty::Bool => "bool".into(),
            Ty::Unit | Ty::Never | Ty::Err => "KUnit".into(),
            Ty::Ptr => "void*".into(),
            Ty::Str => "KStr".into(),
            Ty::Vec(_) => "KVec".into(),
            Ty::Map(..) | Ty::Set(_) => "KMap".into(),
            Ty::Slice(_) => "KSlice".into(),
            Ty::Lock(_) => "KLock".into(),
            Ty::Chan(_) | Ty::Tx(_) => "KChan".into(),
            Ty::Task(_) => "KTask".into(),
            Ty::Opaque(Opq::Conn | Opq::Listener) => {
                self.uses_net = true;
                if matches!(t, Ty::Opaque(Opq::Conn)) { "KConn".into() } else { "KListener".into() }
            }
            Ty::Opaque(Opq::Db) => {
                self.uses_db = true;
                "KDb".into()
            }
            // A generation-checked id: releasing a stale one is a no-op in the library.
            Ty::Opaque(Opq::Native(..)) => "int64_t".into(),
            Ty::Fn(ft) => {
                if let Some(n) = self.cnames.get(t) {
                    return n.clone();
                }
                let n = self.fresh_global("KFn");
                self.cnames.insert(t.clone(), n.clone());
                let ret = self.ret_cty(&ft.ret);
                let ps: Vec<String> = ft.params.iter().map(|(m, pt)| self.param_cty((*m).into(), pt)).collect();
                let ps = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
                self.fntys.push(format!("typedef {} (*{})({});", ret, n, ps));
                n
            }
            Ty::Opt(_) | Ty::Res(..) | Ty::Adt(..) => {
                if let Some(n) = self.cnames.get(t) {
                    return n.clone();
                }
                let n = self.fresh_global(&format!("T_{}", self.mangle(t)));
                self.cnames.insert(t.clone(), n.clone());
                self.structs.push(t.clone());
                let sh = self.shape(t);
                for s in sh.all_slots() {
                    self.cty(&s.ty);
                }
                n
            }
            Ty::Param(_) | Ty::Var(_) => panic!("internal: lowering a non-concrete type {:?}", t),
        }
    }

    fn ret_cty(&mut self, t: &Ty) -> String {
        match t {
            Ty::Unit | Ty::Never => "void".into(),
            t => self.cty(t),
        }
    }

    fn is_copy(&self, t: &Ty) -> bool {
        matches!(t, Ty::Never | Ty::Err) || typeck::is_copy(self.p, self.info, t)
    }

    /// User calling convention: is a parameter passed by pointer?
    fn by_ptr(&self, m: Mode, t: &Ty) -> bool {
        if matches!(t, Ty::Slice(_)) {
            return false;
        }
        match m {
            Mode::Own => false,
            Mode::Mut => true,
            Mode::Read => !self.is_copy(t),
        }
    }

    fn param_cty(&mut self, m: Mode, t: &Ty) -> String {
        let c = self.cty(t);
        if self.by_ptr(m, t) {
            format!("{}*", c)
        } else {
            c
        }
    }

    fn shape(&self, t: &Ty) -> Shape {
        match t {
            Ty::Opt(a) => Shape::Enum {
                tag: "some",
                variants: vec![("None".into(), vec![]), ("Some".into(), vec![Slot { path: "v".into(), label: String::new(), ty: (**a).clone(), boxed: false }])],
            },
            Ty::Res(a, b) => Shape::Enum {
                tag: "tag",
                variants: vec![
                    ("Ok".into(), vec![Slot { path: "u.ok".into(), label: String::new(), ty: (**a).clone(), boxed: false }]),
                    ("Err".into(), vec![Slot { path: "u.err".into(), label: String::new(), ty: (**b).clone(), boxed: false }]),
                ],
            },
            Ty::Adt(id, args) => {
                let d = self.p.adt(*id);
                let boxed = self.info.boxed.get(*id as usize);
                let is_boxed = |v: usize, j: usize| boxed.and_then(|b| b.get(v)).and_then(|b| b.get(j)).copied().unwrap_or(false);
                match &d.kind {
                    AdtKind::Struct(fs) => Shape::Struct {
                        name: d.name.clone(),
                        slots: fs.iter().enumerate().map(|(j, (n, ft))| Slot { path: format!("f_{}", n), label: n.clone(), ty: subst_list(ft, &d.params, args), boxed: is_boxed(0, j) }).collect(),
                    },
                    AdtKind::Enum(vs) => Shape::Enum {
                        tag: "tag",
                        variants: vs
                            .iter()
                            .enumerate()
                            .map(|(i, (n, ps))| {
                                (n.clone(), ps.iter().enumerate().map(|(j, pt)| Slot { path: format!("u.v{}._{}", i, j), label: String::new(), ty: subst_list(pt, &d.params, args), boxed: is_boxed(i, j) }).collect())
                            })
                            .collect(),
                    },
                }
            }
            _ => panic!("internal: shape of {:?}", t),
        }
    }

    fn needs_drop(&mut self, t: &Ty) -> bool {
        match t {
            Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Unit | Ty::Never | Ty::Ptr | Ty::Fn(_) | Ty::Slice(_) | Ty::Err => false,
            Ty::Str | Ty::Vec(_) | Ty::Map(..) | Ty::Set(_) | Ty::Lock(_) | Ty::Chan(_) | Ty::Tx(_) | Ty::Task(_) | Ty::Opaque(_) => true,
            Ty::Opt(a) => self.needs_drop(a),
            Ty::Res(a, b) => self.needs_drop(a) || self.needs_drop(b),
            Ty::Adt(..) => {
                if let Some(b) = self.drop_memo.get(t) {
                    return *b;
                }
                self.drop_memo.insert(t.clone(), false);
                let sh = self.shape(t);
                let mut r = false;
                for s in sh.all_slots() {
                    if s.boxed || self.needs_drop(&s.ty) {
                        r = true;
                    }
                }
                self.drop_memo.insert(t.clone(), r);
                r
            }
            Ty::Param(_) | Ty::Var(_) => false,
        }
    }

    // ------------------------------------------------------------------ glue

    fn glue_name(&mut self, k: u8, t: &Ty) -> String {
        let id = self.tid(t);
        if self.glue_done.insert((k, id)) {
            self.glue_queue.push((k, t.clone()));
        }
        format!("kg{}_{}", k, id)
    }

    /// `&kt_N`: the runtime type descriptor of `t`.
    fn desc(&mut self, t: &Ty) -> String {
        let t = if *t == Ty::Never { Ty::Unit } else { t.clone() };
        let id = self.tid(&t);
        if self.descs.insert(id) {
            self.cty(&t);
            self.desc_queue.push(t.clone());
        }
        format!("(&kt_{})", id)
    }

    /// Statement dropping the value at lvalue `lv`, if the type owns anything.
    fn drop_lv(&mut self, t: &Ty, lv: &str) -> Option<String> {
        if !self.needs_drop(t) {
            return None;
        }
        Some(match t {
            Ty::Str => format!("k_str_drop({});", lv),
            Ty::Vec(a) => format!("k_vec_drop({}, {});", lv, self.desc(a)),
            Ty::Map(a, b) => format!("k_map_drop({}, {}, {});", lv, self.desc(a), self.desc(b)),
            Ty::Set(a) => format!("k_map_drop({}, {}, &k_type_unit0);", lv, self.desc(a)),
            Ty::Lock(a) => format!("k_lock_drop({}, {});", lv, self.desc(a)),
            Ty::Chan(a) => format!("k_chan_drop({}, {});", lv, self.desc(a)),
            Ty::Tx(a) => format!("k_tx_drop({}, {});", lv, self.desc(a)),
            Ty::Task(a) => format!("k_task_drop({}, {});", lv, self.desc(a)),
            Ty::Opaque(Opq::Conn) => format!("k_conn_drop({});", lv),
            Ty::Opaque(Opq::Listener) => format!("k_listener_drop({});", lv),
            Ty::Opaque(Opq::Db) => format!("k_db_drop({});", lv),
            Ty::Opaque(Opq::Native(_, drop)) => {
                let f = self.native_drop(drop);
                format!("if ({lv}) {{ {f}({lv}); {lv} = 0; }}")
            }
            _ => format!("{}(&{});", self.glue_name(G_DROP, t), lv),
        })
    }

    /// C expression producing an owned copy of the value at `lv`.
    fn copy_lv(&mut self, t: &Ty, lv: &str) -> String {
        if !self.needs_drop(t) {
            return lv.to_string();
        }
        match t {
            Ty::Str => format!("k_str_copy({})", lv),
            Ty::Vec(_) => format!("k_vec_copy({})", lv),
            Ty::Map(..) | Ty::Set(_) => format!("k_map_copy({})", lv),
            Ty::Lock(_) => format!("k_lock_copy({})", lv),
            Ty::Chan(_) => format!("k_chan_copy({})", lv),
            Ty::Tx(_) => format!("k_tx_copy({})", lv),
            Ty::Task(_) | Ty::Opaque(_) => format!("(k_panic(\"internal: a resource was copied\", \"\"), {})", lv),
            _ => {
                self.glue_name(G_COPY, t);
                let id = self.tid(t);
                format!("kcv_{}(&{})", id, lv)
            }
        }
    }

    fn eq_lv(&mut self, t: &Ty, a: &str, b: &str) -> String {
        match t {
            Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Ptr | Ty::Fn(_) => format!("({} == {})", a, b),
            Ty::Unit | Ty::Never => "true".into(),
            Ty::Str => format!("k_str_eq({}, {})", a, b),
            Ty::Vec(e) => format!("k_vec_eq({}, {}, {})", a, b, self.desc(e)),
            Ty::Slice(e) => format!("k_slice_eq({}, {}, {})", a, b, self.desc(e)),
            Ty::Map(k, v) => format!("k_map_eq({}, {}, {}, {})", a, b, self.desc(k), self.desc(v)),
            Ty::Set(k) => format!("k_map_eq({}, {}, {}, &k_type_unit0)", a, b, self.desc(k)),
            _ => format!("{}(&{}, &{})", self.glue_name(G_EQ, t), a, b),
        }
    }

    fn hash_lv(&mut self, t: &Ty, a: &str) -> String {
        match t {
            Ty::Int(IntK::I64) => format!("k_hash_int((uint64_t){})", a),
            Ty::Int(_) | Ty::Bool => format!("k_hash_u64((uint64_t){})", a),
            Ty::Unit | Ty::Never => "0".into(),
            Ty::Str => format!("k_str_hash({})", a),
            Ty::Vec(e) => format!("k_vec_hash({}, {})", a, self.desc(e)),
            Ty::Slice(e) => format!("k_slice_hash({}, {})", a, self.desc(e)),
            Ty::Map(k, v) => format!("k_map_hash({}, {}, {})", a, self.desc(k), self.desc(v)),
            Ty::Set(k) => format!("k_map_hash({}, {}, &k_type_unit0)", a, self.desc(k)),
            Ty::Float(_) => format!("k_hash_u64((uint64_t)({}))", a),
            _ => format!("{}(&{})", self.glue_name(G_HASH, t), a),
        }
    }

    /// Statement appending the Show text of `lv` to `*out`.
    fn show_lv(&mut self, t: &Ty, out: &str, lv: &str, top: &str) -> String {
        match t {
            Ty::Int(k) if k.signed() => format!("k_show_i64({}, (int64_t){});", out, lv),
            Ty::Int(_) => format!("k_show_u64({}, (uint64_t){});", out, lv),
            Ty::Float(_) => format!("k_show_f64({}, (double){});", out, lv),
            Ty::Bool => format!("k_show_bool({}, {});", out, lv),
            Ty::Str => format!("k_show_str({}, {}, {});", out, lv, top),
            Ty::Unit | Ty::Never => format!("k_show_lit({}, \"()\");", out),
            Ty::Vec(e) => format!("k_vec_show({}, {}, {});", out, lv, self.desc(e)),
            Ty::Slice(e) => format!("k_slice_show({}, {}, {});", out, lv, self.desc(e)),
            Ty::Map(k, v) => format!("k_map_show({}, {}, {}, {}, false);", out, lv, self.desc(k), self.desc(v)),
            Ty::Set(k) => format!("k_map_show({}, {}, {}, &k_type_unit0, true);", out, lv, self.desc(k)),
            Ty::Opt(_) | Ty::Res(..) | Ty::Adt(..) => format!("{}({}, &{}, {});", self.glue_name(G_SHOW, t), out, lv, top),
            _ => format!("k_show_lit({}, \"<{}>\");", out, self.p.ty_str(t)),
        }
    }

    fn cmp_lv(&mut self, t: &Ty, a: &str, b: &str) -> String {
        match t {
            Ty::Str => format!("k_str_cmp({}, {})", a, b),
            Ty::Adt(..) => format!("{}(&{}, &{})", self.glue_name(G_CMP, t), a, b),
            _ => format!("(({0}) < ({1}) ? -1 : ({0}) > ({1}))", a, b),
        }
    }

    fn slot_lv(&mut self, base: &str, s: &Slot) -> String {
        if s.boxed {
            let c = self.cty(&s.ty);
            format!("(*({}*)k_box_get({}{}, \"\"))", c, base, s.path)
        } else {
            format!("{}{}", base, s.path)
        }
    }

    fn gen_glue(&mut self, k: u8, t: &Ty) {
        let id = self.tid(t);
        let c = self.cty(t);
        let tn = self.p.ty_str(t);
        let mut b = String::new();
        let structlike = matches!(t, Ty::Opt(_) | Ty::Res(..) | Ty::Adt(..));
        match k {
            G_DROP => {
                self.protos.push(format!("static void kg0_{}(void *p);", id));
                b.push_str(&format!("static void kg0_{}(void *p_) {{\n  {} *p = ({} *)p_;\n", id, c, c));
                if structlike {
                    let sh = self.shape(t);
                    self.for_slots(&sh, "p->", &mut b, &mut |l: &mut Lo, s: &Slot, base: &str| {
                        if s.boxed {
                            let d = l.desc(&s.ty);
                            Some(format!("k_box_drop({}{}, {});", base, s.path, d))
                        } else {
                            l.drop_lv(&s.ty, &format!("{}{}", base, s.path))
                        }
                    });
                } else if let Some(d) = self.drop_lv(t, "(*p)") {
                    b.push_str(&format!("  {}\n", d));
                }
                b.push_str("}\n");
            }
            G_COPY => {
                self.protos.push(format!("static void kg1_{}(void *d, const void *s);", id));
                if structlike {
                    self.protos.push(format!("static {} kcv_{}({} *s);", c, id, c));
                    b.push_str(&format!("static {} kcv_{}({} *s) {{\n  {} d = *s;\n", c, id, c, c));
                    let sh = self.shape(t);
                    self.for_slots(&sh, "s->", &mut b, &mut |l: &mut Lo, s: &Slot, base: &str| {
                        if s.boxed {
                            Some(format!("d.{} = k_box_copy({}{});", s.path, base, s.path))
                        } else if l.needs_drop(&s.ty) {
                            let cp = l.copy_lv(&s.ty, &format!("{}{}", base, s.path));
                            Some(format!("d.{} = {};", s.path, cp))
                        } else {
                            None
                        }
                    });
                    b.push_str("  return d;\n}\n");
                }
                let cp = self.copy_lv(t, &format!("(*({} *)s)", c));
                b.push_str(&format!("static void kg1_{}(void *d, const void *s) {{ *({} *)d = {}; }}\n", id, c, cp));
            }
            G_EQ => {
                self.protos.push(format!("static bool kg2_{}(const void *a, const void *b);", id));
                b.push_str(&format!("static bool kg2_{}(const void *a_, const void *b_) {{\n  {} *a = ({} *)a_;\n  {} *b = ({} *)b_;\n", id, c, c, c, c));
                if structlike {
                    match self.shape(t) {
                        Shape::Struct { slots, .. } => {
                            for s in &slots {
                                let (x, y) = (self.slot_lv("a->", s), self.slot_lv("b->", s));
                                let e = self.eq_lv(&s.ty, &x, &y);
                                b.push_str(&format!("  if (!{}) return false;\n", e));
                            }
                        }
                        Shape::Enum { tag, variants } => {
                            b.push_str(&format!("  if (a->{} != b->{}) return false;\n  switch (a->{}) {{\n", tag, tag, tag));
                            for (i, (_, slots)) in variants.iter().enumerate() {
                                if slots.is_empty() {
                                    continue;
                                }
                                b.push_str(&format!("  case {}:\n", i));
                                for s in slots {
                                    let (x, y) = (self.slot_lv("a->", s), self.slot_lv("b->", s));
                                    let e = self.eq_lv(&s.ty, &x, &y);
                                    b.push_str(&format!("    if (!{}) return false;\n", e));
                                }
                                b.push_str("    break;\n");
                            }
                            b.push_str("  }\n");
                        }
                    }
                    b.push_str("  return true;\n}\n");
                } else {
                    let e = self.eq_lv(t, "(*a)", "(*b)");
                    b.push_str(&format!("  return {};\n}}\n", e));
                }
            }
            G_HASH => {
                self.protos.push(format!("static uint64_t kg3_{}(const void *a);", id));
                b.push_str(&format!("static uint64_t kg3_{}(const void *a_) {{\n  {} *a = ({} *)a_;\n", id, c, c));
                if structlike {
                    match self.shape(t) {
                        Shape::Struct { slots, .. } => {
                            b.push_str("  uint64_t h = 1;\n");
                            for s in &slots {
                                let x = self.slot_lv("a->", s);
                                let e = self.hash_lv(&s.ty, &x);
                                b.push_str(&format!("  h = k_hash_mix(h, {});\n", e));
                            }
                        }
                        Shape::Enum { tag, variants } => {
                            b.push_str(&format!("  uint64_t h = k_hash_u64((uint64_t)a->{} + 1);\n  switch (a->{}) {{\n", tag, tag));
                            for (i, (_, slots)) in variants.iter().enumerate() {
                                if slots.is_empty() {
                                    continue;
                                }
                                b.push_str(&format!("  case {}:\n", i));
                                for s in slots {
                                    let x = self.slot_lv("a->", s);
                                    let e = self.hash_lv(&s.ty, &x);
                                    b.push_str(&format!("    h = k_hash_mix(h, {});\n", e));
                                }
                                b.push_str("    break;\n");
                            }
                            b.push_str("  }\n");
                        }
                    }
                    b.push_str("  return h;\n}\n");
                } else {
                    let e = self.hash_lv(t, "(*a)");
                    b.push_str(&format!("  return {};\n}}\n", e));
                }
            }
            G_SHOW => {
                self.protos.push(format!("static void kg4_{}(KStr *o, const void *a, bool top);", id));
                b.push_str(&format!("static void kg4_{}(KStr *o, const void *a_, bool top) {{\n  {} *a = ({} *)a_;\n  (void)top;\n", id, c, c));
                if structlike {
                    match self.shape(t) {
                        Shape::Struct { name, slots } => {
                            b.push_str(&format!("  k_show_lit(o, {});\n", c_str_lit(format!("{}{{", name).as_bytes())));
                            for (j, s) in slots.iter().enumerate() {
                                let sep = if j == 0 { format!("{}: ", s.label) } else { format!(", {}: ", s.label) };
                                b.push_str(&format!("  k_show_lit(o, {});\n", c_str_lit(sep.as_bytes())));
                                let x = self.slot_lv("a->", s);
                                let e = self.show_lv(&s.ty, "o", &x, "false");
                                b.push_str(&format!("  {}\n", e));
                            }
                            b.push_str("  k_show_lit(o, \"}\");\n");
                        }
                        Shape::Enum { tag, variants } => {
                            b.push_str(&format!("  switch (a->{}) {{\n", tag));
                            for (i, (vn, slots)) in variants.iter().enumerate() {
                                b.push_str(&format!("  case {}:\n", i));
                                if slots.is_empty() {
                                    b.push_str(&format!("    k_show_lit(o, {});\n", c_str_lit(vn.as_bytes())));
                                } else {
                                    b.push_str(&format!("    k_show_lit(o, {});\n", c_str_lit(format!("{}(", vn).as_bytes())));
                                    for (j, s) in slots.iter().enumerate() {
                                        if j > 0 {
                                            b.push_str("    k_show_lit(o, \", \");\n");
                                        }
                                        let x = self.slot_lv("a->", s);
                                        let e = self.show_lv(&s.ty, "o", &x, "false");
                                        b.push_str(&format!("    {}\n", e));
                                    }
                                    b.push_str("    k_show_lit(o, \")\");\n");
                                }
                                b.push_str("    break;\n");
                            }
                            b.push_str("  }\n");
                        }
                    }
                } else {
                    let e = self.show_lv(t, "o", "(*a)", "top");
                    b.push_str(&format!("  {}\n", e));
                }
                b.push_str("}\n");
            }
            G_SAVE => {
                self.protos.push(format!("static void kg6_{}(KStr *o, const void *a);", id));
                b.push_str(&format!("static void kg6_{}(KStr *o, const void *a_) {{\n  {} *a = ({} *)a_;\n  (void)a;\n", id, c, c));
                self.gen_save(t, &mut b);
                b.push_str("}\n");
            }
            G_LOAD => {
                self.protos.push(format!("static bool kg7_{}(KState *s, void *out, bool fresh);", id));
                b.push_str(&format!("static bool kg7_{}(KState *s, void *out, bool fresh) {{\n  {} *a = ({} *)out;\n  (void)a;\n  (void)fresh;\n", id, c, c));
                self.gen_load(t, &mut b);
                b.push_str("}\n");
            }
            _ if matches!(t, Ty::Adt(..)) => {
                self.protos.push(format!("static int kg5_{}(const void *a, const void *b);", id));
                b.push_str(&format!("static int kg5_{}(const void *a_, const void *b_) {{\n  {} *a = ({} *)a_;\n  {} *b = ({} *)b_;\n  int r;\n", id, c, c, c, c));
                if let Shape::Struct { slots, .. } = self.shape(t) {
                    for s in &slots {
                        let (x, y) = (self.slot_lv("a->", s), self.slot_lv("b->", s));
                        let e = self.cmp_lv(&s.ty, &x, &y);
                        b.push_str(&format!("  if ((r = {}) != 0) return r;\n", e));
                    }
                }
                b.push_str("  return 0;\n}\n");
            }
            _ => {
                self.protos.push(format!("static int kg5_{}(const void *a, const void *b);", id));
                let e = self.cmp_lv(t, &format!("(*({} *)a)", c), &format!("(*({} *)b)", c));
                b.push_str(&format!("static int kg5_{}(const void *a, const void *b) {{ return {}; }}\n", id, e));
            }
        }
        let _ = tn;
        self.glue.push(b);
    }

    /// Body of the function writing `*a` as state text to `o`.
    fn gen_save(&mut self, t: &Ty, b: &mut String) {
        let put = |b: &mut String, text: &str| b.push_str(&format!("  k_show_lit(o, {});\n", c_str_lit(text.as_bytes())));
        match t {
            Ty::Int(k) if k.signed() => b.push_str("  k_show_i64(o, (int64_t)*a);\n"),
            Ty::Int(_) => b.push_str("  k_show_u64(o, (uint64_t)*a);\n"),
            Ty::Float(_) => b.push_str("  k_st_put_f64(o, (double)*a);\n"),
            Ty::Bool => b.push_str("  k_show_bool(o, *a);\n"),
            Ty::Str => b.push_str("  k_st_put_str(o, *a);\n"),
            Ty::Vec(e) => {
                let (f, ce) = (self.glue_name(G_SAVE, e), self.cty(e));
                put(b, "[");
                b.push_str(&format!("  for (int64_t i = 0; i < k_vec_len(*a); i++) {{\n    if (i) k_show_lit(o, \",\");\n    {}(o, (const {} *)(*a)->data + i);\n  }}\n", f, ce));
                put(b, "]");
            }
            Ty::Map(k, _) | Ty::Set(k) => {
                let val = if let Ty::Map(_, v) = t { Some((**v).clone()) } else { None };
                let (dk, fk) = (self.desc(k), self.glue_name(G_SAVE, k));
                let dv = val.as_ref().map_or("&k_type_unit0".to_string(), |v| self.desc(v));
                put(b, "[");
                b.push_str(&format!("  for (int64_t i = k_map_next(*a, 0, {dk}, {dv}), n = 0; i >= 0; i = k_map_next(*a, i + 1, {dk}, {dv}), n++) {{\n    if (n) k_show_lit(o, \",\");\n"));
                if let Some(v) = &val {
                    let fv = self.glue_name(G_SAVE, v);
                    b.push_str(&format!("    k_show_lit(o, \"[\");\n    {fk}(o, k_map_key(*a, i, {dk}, {dv}));\n    k_show_lit(o, \",\");\n    {fv}(o, k_map_val(*a, i, {dk}, {dv}));\n    k_show_lit(o, \"]\");\n"));
                } else {
                    b.push_str(&format!("    {fk}(o, k_map_key(*a, i, {dk}, {dv}));\n"));
                }
                b.push_str("  }\n");
                put(b, "]");
            }
            Ty::Opt(_) | Ty::Res(..) | Ty::Adt(..) => match self.shape(t) {
                Shape::Struct { slots, .. } => {
                    put(b, "{");
                    for (j, s) in slots.iter().enumerate() {
                        put(b, &format!("{}\"{}\":", if j == 0 { "" } else { "," }, s.label));
                        let (f, x) = (self.glue_name(G_SAVE, &s.ty), self.slot_lv("a->", s));
                        b.push_str(&format!("  {}(o, &{});\n", f, x));
                    }
                    put(b, "}");
                }
                Shape::Enum { tag, variants } => {
                    b.push_str(&format!("  switch (a->{}) {{\n", tag));
                    for (i, (name, slots)) in variants.iter().enumerate() {
                        b.push_str(&format!("  case {}:\n", i));
                        put(b, &format!("[\"{}\"", name));
                        for s in slots {
                            put(b, ",");
                            let (f, x) = (self.glue_name(G_SAVE, &s.ty), self.slot_lv("a->", s));
                            b.push_str(&format!("  {}(o, &{});\n", f, x));
                        }
                        put(b, "]");
                        b.push_str("    break;\n");
                    }
                    b.push_str("  }\n");
                }
            },
            _ => put(b, "null"),
        }
    }

    /// Body of the function reading state text into `*a`. Unless `fresh`, `*a` holds a value:
    /// struct fields the text lacks or that no longer fit keep it. A `fresh` `*a` is all zero and
    /// must be filled completely. Anything else is replaced whole or left alone.
    fn gen_load(&mut self, t: &Ty, b: &mut String) {
        match t {
            Ty::Int(k) => {
                let (wide, read) = if k.signed() { ("int64_t", "k_st_i64") } else { ("uint64_t", "k_st_u64") };
                let c = self.cty(t);
                b.push_str(&format!("  {wide} v;\n  if (!{read}(s, &v) || ({wide})({c})v != v) return false;\n  *a = ({c})v;\n  return true;\n"));
            }
            Ty::Float(_) => {
                let c = self.cty(t);
                b.push_str(&format!("  double v;\n  if (!k_st_f64(s, &v)) return false;\n  *a = ({c})v;\n  return true;\n"));
            }
            Ty::Bool => b.push_str("  if (k_st_word(s, \"true\")) *a = true;\n  else if (k_st_word(s, \"false\")) *a = false;\n  else return false;\n  return true;\n"),
            Ty::Str => b.push_str("  KStr v = {0};\n  if (!k_st_str(s, &v)) { k_str_drop(v); return false; }\n  k_str_drop(*a);\n  *a = v;\n  return true;\n"),
            Ty::Vec(e) => {
                let (f, ce, de) = (self.glue_name(G_LOAD, e), self.cty(e), self.desc(e));
                let drop_x = self.drop_lv(e, "x").unwrap_or_default();
                b.push_str(&format!("  if (!k_st_eat(s, '[')) return false;\n  KVec v = NULL;\n  while (!k_st_eat(s, ']')) {{\n    {ce} x;\n    memset(&x, 0, sizeof x);\n    if (!{f}(s, &x, true)) {{ {drop_x} k_vec_drop(v, {de}); return false; }}\n    k_vec_push(&v, &x, {de});\n    k_st_eat(s, ',');\n  }}\n  k_vec_drop(*a, {de});\n  *a = v;\n  return true;\n"));
            }
            Ty::Map(k, _) | Ty::Set(k) => {
                let val = if let Ty::Map(_, v) = t { Some((**v).clone()) } else { None };
                let (fk, ck, dk) = (self.glue_name(G_LOAD, k), self.cty(k), self.desc(k));
                let dv = val.as_ref().map_or("&k_type_unit0".to_string(), |v| self.desc(v));
                let drop_k = self.drop_lv(k, "key").unwrap_or_default();
                let fail = format!("{{ {drop_k} k_map_drop(m, {dk}, {dv}); return false; }}");
                b.push_str(&format!("  if (!k_st_eat(s, '[')) return false;\n  KMap m = NULL;\n  while (!k_st_eat(s, ']')) {{\n    {ck} key;\n    memset(&key, 0, sizeof key);\n"));
                if let Some(v) = &val {
                    let (fv, cv) = (self.glue_name(G_LOAD, v), self.cty(v));
                    let drop_v = self.drop_lv(v, "x").unwrap_or_default();
                    let drop_slot = self.drop_lv(v, "(*slot)").unwrap_or_default();
                    b.push_str(&format!("    if (!k_st_eat(s, '[') || !{fk}(s, &key, true) || !k_st_eat(s, ',')) {fail}\n    {cv} x;\n    memset(&x, 0, sizeof x);\n    if (!{fv}(s, &x, true) || !k_st_eat(s, ']')) {{ {drop_v} {drop_k} k_map_drop(m, {dk}, {dv}); return false; }}\n    {cv} *slot = ({cv} *)k_map_entry(&m, &key, {dk}, {dv});\n    {drop_slot}\n    *slot = x;\n"));
                } else {
                    b.push_str(&format!("    if (!{fk}(s, &key, true)) {fail}\n    k_map_entry(&m, &key, {dk}, {dv});\n"));
                }
                b.push_str(&format!("    {drop_k}\n    k_st_eat(s, ',');\n  }}\n  k_map_drop(*a, {dk}, {dv});\n  *a = m;\n  return true;\n"));
            }
            Ty::Opt(_) | Ty::Res(..) | Ty::Adt(..) => match self.shape(t) {
                Shape::Struct { slots, .. } => {
                    b.push_str("  if (!k_st_eat(s, '{')) return false;\n");
                    for j in 0..slots.len() {
                        b.push_str(&format!("  bool got{} = false;\n", j));
                    }
                    b.push_str("  while (!k_st_eat(s, '}')) {\n    KStr name = {0};\n    if (!k_st_str(s, &name) || !k_st_eat(s, ':')) { k_str_drop(name); return false; }\n    KState at = *s;\n    if (!k_st_skip(s)) { k_str_drop(name); return false; }\n");
                    for (j, slot) in slots.iter().enumerate() {
                        let f = self.glue_name(G_LOAD, &slot.ty);
                        let test = format!("k_str_eq_lit(name, {}, {})", c_str_lit(slot.label.as_bytes()), slot.label.len());
                        let load = if slot.boxed {
                            let (cs, d) = (self.cty(&slot.ty), self.desc(&slot.ty));
                            let drop_x = self.drop_lv(&slot.ty, "x").unwrap_or_default();
                            format!("if (a->{p}) got{j} = {f}(&at, k_box_mut(&a->{p}, {d}), fresh);\n      else {{\n        {cs} x;\n        memset(&x, 0, sizeof x);\n        if ({f}(&at, &x, true)) {{ a->{p} = k_box_new(&x, sizeof x); got{j} = true; }} else {{ {drop_x} }}\n      }}", p = slot.path)
                        } else {
                            format!("got{j} = {f}(&at, &a->{}, fresh);", slot.path)
                        };
                        b.push_str(&format!("    if ({test}) {{\n      {load}\n    }}\n"));
                    }
                    b.push_str("    k_str_drop(name);\n    k_st_eat(s, ',');\n  }\n");
                    let all = (0..slots.len()).map(|j| format!(" && got{j}")).collect::<String>();
                    b.push_str(&format!("  return !fresh || (true{all});\n"));
                }
                Shape::Enum { tag, variants } => {
                    let c = self.cty(t);
                    let drop_x = self.drop_lv(t, "x").unwrap_or_default();
                    b.push_str(&format!("  KStr name = {{0}};\n  if (!k_st_eat(s, '[') || !k_st_str(s, &name)) {{ k_str_drop(name); return false; }}\n  {c} x;\n  memset(&x, 0, sizeof x);\n  bool ok = false;\n"));
                    for (i, (vn, slots)) in variants.iter().enumerate() {
                        b.push_str(&format!("  if (k_str_eq_lit(name, {}, {})) {{\n    x.{tag} = {i};\n    ok = true;\n", c_str_lit(vn.as_bytes()), vn.len()));
                        for slot in slots {
                            let f = self.glue_name(G_LOAD, &slot.ty);
                            if slot.boxed {
                                let cs = self.cty(&slot.ty);
                                let drop_y = self.drop_lv(&slot.ty, "y").unwrap_or_default();
                                b.push_str(&format!("    if (ok) {{\n      {cs} y;\n      memset(&y, 0, sizeof y);\n      ok = k_st_eat(s, ',') && {f}(s, &y, true);\n      if (ok) x.{} = k_box_new(&y, sizeof y);\n      else {{ {drop_y} }}\n    }}\n", slot.path));
                            } else {
                                b.push_str(&format!("    ok = ok && k_st_eat(s, ',') && {f}(s, &x.{}, true);\n", slot.path));
                            }
                        }
                        b.push_str("  }\n");
                    }
                    let drop_a = self.drop_lv(t, "(*a)").unwrap_or_default();
                    b.push_str(&format!("  k_str_drop(name);\n  if (!ok || !k_st_eat(s, ']')) {{ {drop_x} return false; }}\n  {drop_a}\n  *a = x;\n  return true;\n"));
                }
            },
            _ => b.push_str("  return k_st_word(s, \"null\");\n"),
        }
    }

    /// Emits per-slot statements (switching on the tag for enums).
    fn for_slots(&mut self, sh: &Shape, base: &str, b: &mut String, f: &mut dyn FnMut(&mut Lo<'a>, &Slot, &str) -> Option<String>) {
        match sh {
            Shape::Struct { slots, .. } => {
                for s in slots {
                    if let Some(x) = f(self, s, base) {
                        b.push_str(&format!("  {}\n", x));
                    }
                }
            }
            Shape::Enum { tag, variants } => {
                let mut cases = String::new();
                for (i, (_, slots)) in variants.iter().enumerate() {
                    let mut body = String::new();
                    for s in slots {
                        if let Some(x) = f(self, s, base) {
                            body.push_str(&format!("    {}\n", x));
                        }
                    }
                    if !body.is_empty() {
                        cases.push_str(&format!("  case {}:\n{}    break;\n", i, body));
                    }
                }
                if !cases.is_empty() {
                    b.push_str(&format!("  switch ({}{}) {{\n{}  default: break;\n  }}\n", base, tag, cases));
                }
            }
        }
    }

    fn gen_desc(&mut self, t: &Ty) {
        let id = self.tid(t);
        let c = self.cty(t);
        let nd = self.needs_drop(t);
        let drop = match t {
            Ty::Str => "k_str_drop_elem".into(),
            _ if nd => self.glue_name(G_DROP, t),
            _ => "NULL".into(),
        };
        let copy = if nd { self.glue_name(G_COPY, t) } else { "NULL".into() };
        let eq = if typeck::is_eq(self.p, self.info, t) && !matches!(t, Ty::Unit | Ty::Never) { self.glue_name(G_EQ, t) } else { "NULL".into() };
        let hash = if typeck::is_hash(self.p, self.info, t) && !matches!(t, Ty::Unit | Ty::Never) { self.glue_name(G_HASH, t) } else { "NULL".into() };
        let show = if typeck::is_show(self.p, self.info, t) { self.glue_name(G_SHOW, t) } else { "NULL".into() };
        let cmp = if typeck::is_ord(self.p, t) { self.glue_name(G_CMP, t) } else { "NULL".into() };
        self.protos.push(format!("static const KType kt_{};", id));
        let name = c_str_lit(self.p.ty_str(t).as_bytes());
        self.glue.push(format!("static const KType kt_{} = {{(int64_t)sizeof({}), (int64_t)_Alignof({}), {}, {}, {}, {}, {}, {}, {}}};\n", id, c, c, drop, copy, eq, hash, show, cmp, name));
    }

    fn struct_def(&mut self, t: &Ty) -> String {
        let n = self.cnames[t].clone();
        let mut s = format!("struct {} {{", n);
        match t {
            Ty::Opt(a) => {
                let c = self.cty(a);
                s.push_str(&format!(" bool some; {} v;", c));
            }
            Ty::Res(a, b) => {
                let (ca, cb) = (self.cty(a), self.cty(b));
                s.push_str(&format!(" uint8_t tag; union {{ {} ok; {} err; }} u;", ca, cb));
            }
            _ => match self.shape(t) {
                Shape::Struct { slots, .. } => {
                    for sl in &slots {
                        let c = if sl.boxed { "KBox*".to_string() } else { self.cty(&sl.ty) };
                        s.push_str(&format!(" {} {};", c, sl.path));
                    }
                    if slots.is_empty() {
                        s.push_str(" KUnit empty_;");
                    }
                }
                Shape::Enum { variants, .. } => {
                    s.push_str(" uint32_t tag;");
                    let mut u = String::new();
                    for (i, (_, slots)) in variants.iter().enumerate() {
                        if slots.is_empty() {
                            continue;
                        }
                        u.push_str(" struct {");
                        for (j, sl) in slots.iter().enumerate() {
                            let c = if sl.boxed { "KBox*".to_string() } else { self.cty(&sl.ty) };
                            u.push_str(&format!(" {} _{};", c, j));
                        }
                        u.push_str(&format!(" }} v{};", i));
                    }
                    if !u.is_empty() {
                        s.push_str(&format!(" union {{{} }} u;", u));
                    }
                }
            },
        }
        s.push_str(" };");
        s
    }

    /// Struct-like types a definition needs complete (held by value).
    fn struct_deps(&self, t: &Ty) -> Vec<Ty> {
        let sh = self.shape(t);
        sh.all_slots().into_iter().filter(|s| !s.boxed && matches!(s.ty, Ty::Opt(_) | Ty::Res(..) | Ty::Adt(..))).map(|s| s.ty.clone()).collect()
    }

    // ------------------------------------------------------------------ functions

    fn rt_name(&self, fd: &FnDef) -> String {
        match &fd.owner_name {
            Some(o) => format!("rt_{}_{}", o, fd.name),
            None if fd.module == PRELUDE => format!("rt_{}", fd.name),
            None => format!("rt_{}_{}", fd.module.replace('.', "_"), fd.name),
        }
    }

    /// C name of a function instance (queues it for lowering).
    fn inst(&mut self, fid: FnId, targs: Vec<Ty>) -> String {
        let fd = self.p.func(fid);
        match fd.abi.as_deref() {
            Some("rt") => {
                let n = self.rt_name(fd);
                if n.starts_with("rt_db_") || n.starts_with("rt_Db_") {
                    self.uses_db = true;
                }
                if fd.module == "tcp" {
                    self.uses_net = true;
                }
                return n;
            }
            Some(_) => return self.extern_c(fid),
            None => {}
        }
        if let Some(n) = self.insts.get(&(fid, targs.clone())) {
            return n.clone();
        }
        let mut base = String::from("f_");
        if fd.module != "main" {
            base.push_str(&fd.module.replace('.', "_"));
            base.push('_');
        }
        if let Some(o) = &fd.owner_name {
            base.push_str(o);
            base.push('_');
        }
        base.push_str(&fd.name);
        let n = self.fresh_global(&base);
        self.insts.insert((fid, targs.clone()), n.clone());
        self.queue.push_back((fid, targs, n.clone()));
        n
    }

    /// C name of the function that releases a native resource handle.
    fn native_drop(&mut self, symbol: &'static str) -> String {
        let name = format!("kxd_{symbol}");
        let proto = format!("extern void {name}(int64_t) K_SYM({});", c_str_lit(symbol.as_bytes()));
        if !self.protos.contains(&proto) {
            self.protos.push(proto);
        }
        name
    }

    fn extern_c(&mut self, fid: FnId) -> String {
        if let Some(n) = self.externs.get(&fid) {
            return n.clone();
        }
        let fd = self.p.func(fid).clone();
        if let Some(lib) = fd.abi.as_deref().and_then(|a| a.strip_prefix("c:")) {
            if !self.links.iter().any(|l| l == lib) {
                self.links.push(lib.to_string());
            }
        }
        let n = self.fresh_global(&format!("kx_{}", fd.name));
        let ret = match &fd.ret {
            Ty::Str | Ty::Opt(_) => "const char*".to_string(),
            t => self.ret_cty(t),
        };
        let ps: Vec<String> = fd
            .params
            .iter()
            .map(|pd| match &pd.ty {
                Ty::Str => "const char*".to_string(),
                Ty::Slice(e) => format!("{}{}*", if pd.mode == Mode::Mut { "" } else { "const " }, self.cty(e)),
                t => self.cty(t),
            })
            .collect();
        let ps = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
        self.protos.push(format!("extern {} {}({}) K_SYM({});", ret, n, ps, c_str_lit(fd.name.as_bytes())));
        self.externs.insert(fid, n.clone());
        n
    }

    fn const_fn(&mut self, c: ConstId) -> String {
        if let Some(n) = self.consts.get(&c) {
            return n.clone();
        }
        let d = &self.p.consts[c as usize];
        let n = self.fresh_global(&format!("kc_{}_{}", d.module.replace('.', "_"), d.name));
        self.consts.insert(c, n.clone());
        self.const_queue.push(c);
        n
    }

    /// Wrapper without the hidden location parameter, for std functions used as values.
    fn std_value(&mut self, name: &str, fid: FnId, targs: &[Ty]) -> String {
        if let Some(n) = self.std_wrappers.get(name) {
            return n.clone();
        }
        let fd = self.p.func(fid).clone();
        let w = self.fresh_global(&format!("{}_v", name));
        let mut params = vec![];
        let mut args = vec![];
        let mut all: Vec<(Mode, Ty)> = vec![];
        if let (Some(m), Some((_, oty))) = (fd.self_mode, &fd.owner) {
            all.push((m, subst_list(oty, &fd.tparams, targs)));
        }
        for pd in &fd.params {
            all.push((pd.mode, subst_list(&pd.ty, &fd.tparams, targs)));
        }
        for (i, (m, t)) in all.iter().enumerate() {
            let c = self.param_cty(*m, t);
            params.push((c, format!("a{}", i)));
            args.push(format!("a{}", i));
        }
        args.push("\"<std>\"".into());
        let rt = subst_list(&fd.full_ret(), &fd.tparams, targs);
        let ret = self.ret_cty(&rt);
        let call = format!("{}({})", name, args.join(", "));
        let body = if ret == "void" { vec![St::Do(format!("{};", call))] } else { vec![St::Return(Some(call))] };
        let pos = self.fn_pos(Some(fd.span));
        self.fns.push(Func { name: w.clone(), ret, params, body, noreturn: false, origin: format!("{} as a value", fd.qual_name()), module: fd.module.clone(), pos });
        self.std_wrappers.insert(name.to_string(), w.clone());
        w
    }

    fn lower_fn(&mut self, fid: FnId, targs: Vec<Ty>, name: String) {
        let fd = self.p.func(fid).clone();
        let Some(loc) = fd.loc else { return };
        let ItemKind::Fn(decl) = &self.p.item(loc).kind else { return };
        let sub: HashMap<ParamId, Ty> = fd.tparams.iter().cloned().zip(targs.iter().cloned()).collect();
        let contracts: Vec<ContractRef> = if self.opts.tests { self.p.contracts.iter().filter(|c| c.func == Some(fid)).cloned().collect() } else { vec![] };
        let impl_name = if contracts.is_empty() { name.clone() } else { format!("{}__impl", name) };
        let f = {
            let mut fx = Fx::new(self, sub.clone(), fd.is_std);
            fx.function(&fd, &decl.body, &impl_name)
        };
        self.fns.push(f);
        if !contracts.is_empty() {
            let mut fx = Fx::new(self, sub, fd.is_std);
            let w = fx.contract_wrapper(&fd, &name, &impl_name, &contracts);
            self.fns.push(w);
        }
    }

    fn lower_const(&mut self, c: ConstId) {
        let d = self.p.consts[c as usize].clone();
        let name = self.consts[&c].clone();
        let ItemKind::Const(cd) = &self.p.item(d.loc).kind else { return };
        let ty = self.info.const_ty.get(&c).cloned().unwrap_or(Ty::Unit);
        let mut fx = Fx::new(self, HashMap::default(), true);
        let mut f = fx.const_body(&cd.value, &ty, &name, &d.name);
        f.module = d.module;
        self.fns.push(f);
    }

    fn lower_test(&mut self, t: &TestRef, name: &str) {
        let ItemKind::Test(td) = &self.p.item(t.loc).kind else { return };
        let mut fx = Fx::new(self, HashMap::default(), false);
        let mut f = fx.test_body(&td.body, name, &t.name);
        f.module = format!("{}.test", t.module);
        self.fns.push(f);
    }
}

// ============================================================================ per-function state

#[derive(Clone, Debug)]
struct Local {
    c: String,
    /// The C variable holds a pointer to the value.
    ptr: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum SK {
    Block,
    Loop,
    Func,
    Stmt,
}

struct Scope {
    items: Vec<(u32, String)>,
    kind: SK,
}

/// A lowered value.
#[derive(Clone, Debug)]
enum V {
    /// A borrowed C lvalue, evaluated where it is used.
    P(String),
    /// A value expression over temporaries and literals. A nonzero id is the cleanup entry of
    /// an owned temporary (consumers that take ownership remove it).
    R(String, u32),
    /// No value (unit or never).
    U,
}

#[derive(Clone, Debug)]
enum Mo {
    /// An owned value of this type (coerced).
    Own(Ty),
    /// A borrow (or a temporary living until the end of the statement).
    Ref,
}

#[derive(Clone, Debug)]
enum Dest {
    None,
    /// Store an owned value of `ty` into `lv`. `copy_places`: place results are copied, not
    /// moved (a control-flow expression in a borrowing position).
    Var { lv: String, ty: Ty, copy_places: bool },
}

struct Fx<'l, 'a> {
    l: &'l mut Lo<'a>,
    p: &'a Program,
    info: &'a TypeInfo,
    sub: HashMap<ParamId, Ty>,
    in_std: bool,
    code: Vec<St>,
    scopes: Vec<Scope>,
    locals: HashMap<NodeId, Local>,
    names: HashMap<String, u32>,
    loops: Vec<usize>,
    indexed: Option<(NodeId, NodeId)>,
    loop_slices: Option<Vec<(NodeId, String)>>,
    read_strings: Vec<(NodeId, Option<String>)>,
    next_id: u32,
    ret_ty: Ty,
    ret_lv: Option<String>,
    self_id: Option<NodeId>,
}

fn is_ctrl(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Block(_) | ExprKind::Unsafe { .. } | ExprKind::View { .. })
}

impl<'l, 'a> Fx<'l, 'a> {
    fn new(l: &'l mut Lo<'a>, sub: HashMap<ParamId, Ty>, in_std: bool) -> Fx<'l, 'a> {
        let (p, info) = (l.p, l.info);
        Fx { l, p, info, sub, in_std, code: vec![], scopes: vec![], locals: HashMap::default(), names: HashMap::default(), loops: vec![], indexed: None, loop_slices: None, read_strings: vec![], next_id: 1, ret_ty: Ty::Unit, ret_lv: None, self_id: None }
    }

    // ------------------------------------------------------------------ small helpers

    fn subst(&self, t: &Ty) -> Ty {
        let s = &self.sub;
        let r = t.subst(&|p| s.get(&p).cloned());
        if r.has_params() {
            // a parameter of an enclosing scope that is not instantiated: erase to unit
            r.subst(&|_| Some(Ty::Unit))
        } else {
            r
        }
    }

    fn ty(&self, e: &Expr) -> Ty {
        match self.info.ty.get(&e.id) {
            Some(t) => self.subst(t),
            None => Ty::Unit,
        }
    }

    fn local_ty(&self, id: NodeId) -> Ty {
        self.subst(self.info.locals.get(&id).unwrap_or(&Ty::Unit))
    }

    fn is_copy(&self, t: &Ty) -> bool {
        self.l.is_copy(t)
    }

    fn cty(&mut self, t: &Ty) -> String {
        self.l.cty(t)
    }

    fn desc(&mut self, t: &Ty) -> String {
        self.l.desc(t)
    }

    fn loc(&self, sp: Span) -> String {
        if self.in_std {
            "_loc".into()
        } else {
            c_str_lit(self.p.sm.loc(sp).as_bytes())
        }
    }

    /// In a debug build, marks the C that follows as coming from the Keel source at `sp`.
    fn line(&mut self, sp: Span) {
        if let Some(pos) = self.l.src_pos(sp) {
            self.emit(St::Line(pos));
        }
    }

    fn fresh(&mut self, base: &str) -> String {
        let n = self.names.entry(base.to_string()).or_insert(0);
        *n += 1;
        format!("{}{}", base, n)
    }

    fn emit(&mut self, s: St) {
        self.code.push(s);
    }

    fn emit_do(&mut self, s: String) {
        self.code.push(St::Do(s));
    }

    fn decl(&mut self, ty: &str, name: &str, init: String) {
        self.code.push(St::Decl { ty: ty.to_string(), name: name.to_string(), init });
    }

    /// Declares a temporary holding `init` (Copy or not registered).
    fn tmp(&mut self, t: &Ty, init: String) -> String {
        let c = self.cty(t);
        let n = self.fresh("t");
        self.decl(&c, &n, init);
        n
    }

    /// Declares an owned temporary and registers its cleanup.
    fn tmp_owned(&mut self, t: &Ty, init: String) -> V {
        let n = self.tmp(t, init);
        let id = self.reg_drop(t, &n);
        V::R(n, id)
    }

    fn reg(&mut self, stmt: String) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.scopes.last_mut().unwrap().items.push((id, stmt));
        id
    }

    fn reg_drop(&mut self, t: &Ty, lv: &str) -> u32 {
        match self.l.drop_lv(t, lv) {
            Some(d) => self.reg(d),
            None => 0,
        }
    }

    fn take(&mut self, id: u32) {
        if id == 0 {
            return;
        }
        for s in self.scopes.iter_mut().rev() {
            if let Some(i) = s.items.iter().position(|(x, _)| *x == id) {
                s.items.remove(i);
                return;
            }
        }
    }

    fn consumed(&mut self, v: &V) {
        if let V::R(_, id) = v {
            self.take(*id);
        }
    }

    fn push_scope(&mut self, kind: SK) {
        self.scopes.push(Scope { items: vec![], kind });
    }

    fn pop_scope(&mut self) {
        let s = self.scopes.pop().unwrap();
        for (_, st) in s.items.into_iter().rev() {
            self.code.push(St::Do(st));
        }
    }

    /// Emits the cleanups of scopes `from..` (innermost first) without popping them.
    fn unwind(&mut self, from: usize) {
        let mut out = vec![];
        for s in self.scopes[from..].iter().rev() {
            for (_, st) in s.items.iter().rev() {
                out.push(St::Do(st.clone()));
            }
        }
        self.code.extend(out);
    }

    fn sub_code(&mut self) -> Vec<St> {
        std::mem::take(&mut self.code)
    }

    fn restore(&mut self, saved: Vec<St>) -> Vec<St> {
        std::mem::replace(&mut self.code, saved)
    }

    fn val(&self, v: &V) -> String {
        match v {
            V::P(s) | V::R(s, _) => s.clone(),
            V::U => "0".into(),
        }
    }

    /// Freezes a borrowed Copy value into a temporary.
    fn freeze(&mut self, v: V, t: &Ty) -> V {
        match v {
            V::P(s) if self.is_copy(t) => {
                let n = self.tmp(t, s);
                V::R(n, 0)
            }
            v => v,
        }
    }

    /// Appends `code` (an operand's statements) after freezing earlier Copy operands.
    fn seq(&mut self, done: &mut [(V, Ty)], code: Vec<St>) {
        self.seq_pin(done, &[], code)
    }

    /// Like `seq`, but entries with `pin[i]` set (places passed as `mut`) are never frozen: the
    /// callee must see the place itself.
    fn seq_pin(&mut self, done: &mut [(V, Ty)], pin: &[bool], code: Vec<St>) {
        if code.is_empty() {
            return;
        }
        for (i, (v, t)) in done.iter_mut().enumerate() {
            if pin.get(i).copied().unwrap_or(false) {
                continue;
            }
            if let V::P(_) = v {
                if self.is_copy(t) {
                    let x = std::mem::replace(v, V::U);
                    *v = self.freeze(x, t);
                }
            }
        }
        self.code.extend(code);
    }

    fn local_lv(&self, id: NodeId) -> String {
        match self.locals.get(&id) {
            Some(l) if l.ptr => format!("(*{})", l.c),
            Some(l) => l.c.clone(),
            None => panic!("internal: unknown local {}", id),
        }
    }

    /// Declares a Keel local bound to `init`.
    fn bind(&mut self, id: NodeId, name: &str, t: &Ty, init: String, ptr: bool, owned: bool) {
        let c = self.cty(t);
        let n = self.fresh(&format!("{}_", name));
        let cty = if ptr { format!("{}*", c) } else { c };
        self.decl(&cty, &n, init);
        self.locals.insert(id, Local { c: n.clone(), ptr });
        if owned && !ptr {
            self.reg_drop(t, &n);
        }
    }

    fn zero(&mut self, t: &Ty) -> String {
        let c = self.cty(t);
        match t {
            Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Unit | Ty::Never | Ty::Err => "0".into(),
            Ty::Ptr | Ty::Fn(_) | Ty::Vec(_) | Ty::Map(..) | Ty::Set(_) | Ty::Lock(_) | Ty::Chan(_) | Ty::Tx(_) | Ty::Task(_) | Ty::Opaque(Opq::Db | Opq::Native(..)) => format!("({})0", c),
            _ => format!("({}){{0}}", c),
        }
    }

    /// Moves the value out of a place: copy the bits and zero the source.
    fn move_out(&mut self, t: &Ty, lv: &str) -> V {
        if !self.l.needs_drop(t) {
            let n = self.tmp(t, lv.to_string());
            return V::R(n, 0);
        }
        let n = self.tmp(t, lv.to_string());
        let z = self.zero(t);
        self.emit_do(format!("{} = {};", lv, z));
        let id = self.reg_drop(t, &n);
        V::R(n, id)
    }

    // ------------------------------------------------------------------ entry points

    fn declare_params(&mut self, fd: &FnDef, params: &mut Vec<(String, String)>) {
        if let (Some(m), Some(sid), Some((_, oty))) = (fd.self_mode, fd.self_id, &fd.owner) {
            let t = self.subst(oty);
            let ptr = self.l.by_ptr(m, &t);
            let c = self.l.param_cty(m, &t);
            params.push((c, "self_".into()));
            self.locals.insert(sid, Local { c: "self_".into(), ptr });
            if m == Mode::Own {
                self.reg_drop(&t, "self_");
            }
            self.self_id = Some(sid);
        }
        for pd in &fd.params {
            let t = self.subst(&pd.ty);
            let ptr = self.l.by_ptr(pd.mode, &t);
            let c = self.l.param_cty(pd.mode, &t);
            let n = self.fresh(&format!("{}_", pd.name));
            params.push((c, n.clone()));
            self.locals.insert(pd.id, Local { c: n.clone(), ptr });
            if pd.mode == Mode::Own {
                self.reg_drop(&t, &n);
            }
        }
        if fd.is_std {
            params.push(("KLoc".into(), "_loc".into()));
        }
    }

    fn function(&mut self, fd: &FnDef, body: &Block, name: &str) -> Func {
        let ret = self.subst(&fd.full_ret());
        self.ret_ty = ret.clone();
        let cret = self.l.ret_cty(&ret);
        let mut params = vec![];
        self.push_scope(SK::Func);
        self.declare_params(fd, &mut params);
        // A read parameter is borrowed in place for the entire call. For ones
        // that are indexed, resolve inline vs external storage once on entry.
        for pd in &fd.params {
            if pd.mode == Mode::Read && self.subst(&pd.ty) == Ty::Str {
                self.read_strings.push((pd.id, None));
            }
        }
        let has_ret = cret != "void";
        if has_ret {
            self.ret_lv = Some("ret".into());
        }
        let saved = self.sub_code();
        let dest = if has_ret { Dest::Var { lv: "ret".into(), ty: ret.clone(), copy_places: false } } else { Dest::None };
        self.block_body(body, &dest);
        self.pop_scope();
        let inner = self.restore(saved);
        let mut out = vec![];
        if has_ret {
            let z = self.zero(&ret);
            out.push(St::Decl { ty: cret.clone(), name: "ret".into(), init: z });
        }
        for (id, view) in &self.read_strings {
            if let Some(name) = view {
                out.push(St::Decl { ty: "KStrView".into(), name: name.clone(), init: format!("k_str_bytes(&{})", self.local_lv(*id)) });
            }
        }
        out.push(St::Block(inner));
        if has_ret {
            out.push(St::Return(Some("ret".into())));
        }
        Func { name: name.to_string(), ret: cret, params, body: out, noreturn: ret == Ty::Never, origin: fd.qual_name(), module: fd.module.clone(), pos: self.l.fn_pos(Some(fd.span)) }
    }

    fn contract_wrapper(&mut self, fd: &FnDef, name: &str, impl_name: &str, contracts: &[ContractRef]) -> Func {
        let ret = self.subst(&fd.full_ret());
        let cret = self.l.ret_cty(&ret);
        let mut params = vec![];
        self.push_scope(SK::Func);
        self.declare_params(fd, &mut params);
        // own parameters are released by the implementation
        self.scopes.last_mut().unwrap().items.clear();
        for c in contracts.iter().filter(|c| !c.ensures) {
            self.check_contract(c, fd);
        }
        let args: Vec<String> = params.iter().map(|(_, n)| n.clone()).collect();
        let call = format!("{}({})", impl_name, args.join(", "));
        if cret == "void" {
            self.emit_do(format!("{};", call));
        } else {
            self.decl(&cret, "ret", call);
        }
        let ens: Vec<&ContractRef> = contracts.iter().filter(|c| c.ensures).collect();
        if !ens.is_empty() && cret != "void" {
            let ok_t = self.subst(&fd.ret);
            let (cond, lv) = match &fd.err {
                Some(_) => ("ret.tag == 0".to_string(), "ret.u.ok".to_string()),
                None => ("1".to_string(), "ret".to_string()),
            };
            let saved = self.sub_code();
            for c in &ens {
                let ptr = !self.is_copy(&ok_t);
                let init = if ptr { format!("&{}", lv) } else { lv.clone() };
                self.bind(c.result_id, "result", &ok_t, init, ptr, false);
                self.check_contract(c, fd);
            }
            let inner = self.restore(saved);
            self.emit(St::If(cond, inner, vec![]));
        } else if !ens.is_empty() {
            for c in &ens {
                self.check_contract(c, fd);
            }
        }
        self.scopes.pop();
        if cret != "void" {
            self.emit(St::Return(Some("ret".into())));
        }
        let body = std::mem::take(&mut self.code);
        Func { name: name.to_string(), ret: cret, params, body, noreturn: false, origin: format!("{} (contracts)", fd.qual_name()), module: fd.module.clone(), pos: self.l.fn_pos(Some(fd.span)) }
    }

    fn check_contract(&mut self, c: &ContractRef, fd: &FnDef) {
        let ItemKind::Contract(cd) = &self.p.item(c.loc).kind else { return };
        let src = self.p.sm.text(cd.cond.span).to_string();
        let span = self.p.item(c.loc).span;
        self.push_scope(SK::Stmt);
        let v = self.ex(&cd.cond, &Mo::Ref);
        let b = self.val(&v);
        let n = self.tmp(&Ty::Bool, b);
        self.pop_scope();
        let msg = format!("contract violated: {} {} {}", fd.qual_name(), if c.ensures { "ensures" } else { "requires" }, src);
        let loc = c_str_lit(self.p.sm.loc(span).as_bytes());
        self.emit(St::If(format!("!{}", n), vec![St::Do(format!("k_panic({}, {});", c_str_lit(msg.as_bytes()), loc))], vec![]));
    }

    fn const_body(&mut self, value: &Expr, ty: &Ty, name: &str, kname: &str) -> Func {
        self.in_std = false;
        let cret = self.l.ret_cty(ty);
        self.push_scope(SK::Func);
        let saved = self.sub_code();
        let dest = if cret == "void" { Dest::None } else { Dest::Var { lv: "ret".into(), ty: ty.clone(), copy_places: false } };
        self.into_dest(value, &dest);
        self.pop_scope();
        let inner = self.restore(saved);
        let mut out = vec![];
        if cret != "void" {
            let z = self.zero(ty);
            out.push(St::Decl { ty: cret.clone(), name: "ret".into(), init: z });
        }
        out.push(St::Block(inner));
        if cret != "void" {
            out.push(St::Return(Some("ret".into())));
        }
        Func { name: name.to_string(), ret: cret, params: vec![], body: out, noreturn: false, origin: format!("const {}", kname), module: String::new(), pos: self.l.fn_pos(Some(value.span)) }
    }

    fn test_body(&mut self, body: &Block, name: &str, tname: &str) -> Func {
        self.push_scope(SK::Func);
        let saved = self.sub_code();
        self.block_body(body, &Dest::None);
        self.pop_scope();
        let inner = self.restore(saved);
        Func { name: name.to_string(), ret: "void".into(), params: vec![], body: vec![St::Block(inner)], noreturn: false, origin: format!("test {:?}", tname), module: String::new(), pos: self.l.fn_pos(Some(body.span)) }
    }

    // ------------------------------------------------------------------ blocks and statements

    /// Lowers a block's statements into the current code (the caller provides the C block).
    fn block_body(&mut self, b: &Block, dest: &Dest) {
        for s in &b.stmts {
            self.stmt(s);
        }
        match &b.tail {
            Some(t) => self.into_dest(t, dest),
            None => self.unit_into(dest),
        }
    }

    /// Lowers a block as a nested C block with its own scope.
    fn block(&mut self, b: &Block, dest: &Dest, kind: SK) {
        let saved = self.sub_code();
        self.push_scope(kind);
        self.block_body(b, dest);
        self.pop_scope();
        let inner = self.restore(saved);
        self.emit(St::Block(inner));
    }

    fn unit_into(&mut self, dest: &Dest) {
        if let Dest::Var { lv, ty, .. } = dest {
            match ty {
                Ty::Res(a, _) if **a == Ty::Unit => {
                    let z = self.zero(ty);
                    self.emit_do(format!("{} = {};", lv, z));
                }
                Ty::Opt(a) if **a == Ty::Unit => {
                    let c = self.cty(ty);
                    self.emit_do(format!("{} = ({}){{.some = true}};", lv, c));
                }
                _ => {}
            }
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        self.line(s.span);
        match &s.kind {
            StmtKind::Let { bind, init } => {
                let t = self.local_ty(bind.id);
                self.push_scope(SK::Stmt);
                let v = self.ex(init, &Mo::Own(t.clone()));
                self.pop_scope_keep(&v);
                let init = self.val(&v);
                self.consumed(&v);
                let init = if matches!(v, V::U) { self.zero(&t) } else { init };
                self.bind(bind.id, &bind.name.name, &t, init, false, true);
            }
            StmtKind::Assign { op, target, value } => {
                self.push_scope(SK::Stmt);
                self.assign(*op, target, value);
                self.pop_scope();
            }
            StmtKind::While { cond, body } => self.while_loop(cond, body),
            StmtKind::For { a, b, own, iter, body } => self.for_loop(a, b.as_ref(), *own, iter, body),
            StmtKind::Assert { cond, src } => {
                if let ExprKind::Binary(op, a, b) = &cond.kind {
                    let (at, bt) = (self.ty(a), self.ty(b));
                    if op.is_cmp() && at == bt && !is_none_path(a) && !is_none_path(b) && typeck::is_show(self.l.p, self.l.info, &at) {
                        self.assert_cmp(*op, a, b, &at, src, s.span);
                        return;
                    }
                }
                self.push_scope(SK::Stmt);
                let v = self.ex(cond, &Mo::Ref);
                let c = self.val(&v);
                let n = self.tmp(&Ty::Bool, c);
                self.pop_scope();
                let msg = format!("assertion failed: {}", src);
                let loc = self.loc(s.span);
                self.emit(St::If(format!("!{}", n), vec![St::Do(format!("k_panic({}, {});", c_str_lit(msg.as_bytes()), loc))], vec![]));
            }
            StmtKind::Expr(e) => {
                if is_ctrl(e) {
                    self.into_dest(e, &Dest::None);
                } else {
                    self.push_scope(SK::Stmt);
                    self.discard(e);
                    self.pop_scope();
                }
            }
        }
    }

    /// Pops a statement scope whose result `v` (an owned temp in that scope) must survive:
    /// its entry moves to the enclosing scope.
    fn pop_scope_keep(&mut self, v: &V) {
        let keep = match v {
            V::R(_, id) if *id != 0 => Some(*id),
            _ => None,
        };
        let mut s = self.scopes.pop().unwrap();
        if let Some(id) = keep {
            if let Some(i) = s.items.iter().position(|(x, _)| *x == id) {
                let it = s.items.remove(i);
                self.scopes.last_mut().unwrap().items.push(it);
            }
        }
        for (_, st) in s.items.into_iter().rev() {
            self.code.push(St::Do(st));
        }
    }

    fn discard(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::AssignExpr { op, target, value } => self.assign(*op, target, value),
            _ if is_ctrl(e) => self.into_dest(e, &Dest::None),
            _ => {
                if self.is_place(e) {
                    return;
                }
                self.ex(e, &Mo::Ref);
            }
        }
    }

    #[allow(clippy::wrong_self_convention)] // "lower e into dest", not a conversion
    fn into_dest(&mut self, e: &Expr, dest: &Dest) {
        self.line(e.span);
        match &e.kind {
            ExprKind::If { cond, then, els } => return self.if_into(cond, then, els.as_deref(), dest),
            ExprKind::Match { own, mutable, scrut, arms } => return self.match_into(*own, *mutable, scrut, arms, dest),
            ExprKind::Block(b) | ExprKind::Unsafe { body: b, .. } => return self.block(b, dest, SK::Block),
            ExprKind::View { mutable, bind, src, body } => return self.view_into(*mutable, bind, src, body, dest),
            _ => {}
        }
        match dest {
            Dest::None => {
                self.push_scope(SK::Stmt);
                self.discard(e);
                self.pop_scope();
            }
            Dest::Var { lv, ty, copy_places } => {
                self.push_scope(SK::Stmt);
                let et = self.ty(e);
                let v = if *copy_places && self.is_place(e) && !self.is_copy(&et) && !typeck::is_resource(&et) {
                    let pl = self.read_lv(e);
                    let c = self.l.copy_lv(&et, &pl);
                    let v = self.tmp_owned(&et, c);
                    self.coerce(v, &et, ty)
                } else {
                    self.ex(e, &Mo::Own(ty.clone()))
                };
                if !matches!(v, V::U) && !matches!(ty, Ty::Unit | Ty::Never) {
                    let s = self.val(&v);
                    self.emit_do(format!("{} = {};", lv, s));
                }
                self.consumed(&v);
                self.pop_scope();
            }
        }
    }

    fn cond_bool(&mut self, cond: &Expr) -> String {
        self.push_scope(SK::Stmt);
        let v = self.ex(cond, &Mo::Ref);
        let c = self.val(&v);
        let n = self.tmp(&Ty::Bool, c);
        self.pop_scope();
        n
    }

    fn if_into(&mut self, cond: &Expr, then: &Block, els: Option<&Expr>, dest: &Dest) {
        let c = self.cond_bool(cond);
        let saved = self.sub_code();
        self.block(then, dest, SK::Block);
        let a = self.restore(saved);
        let saved = self.sub_code();
        match els {
            Some(e) => match &e.kind {
                ExprKind::Block(b) => self.block(b, dest, SK::Block),
                _ => self.into_dest(e, dest),
            },
            None => self.unit_into(dest),
        }
        let b = self.restore(saved);
        self.emit(St::If(c, a, b));
    }

    fn while_loop(&mut self, cond: &Expr, body: &Block) {
        let saved = self.sub_code();
        let infinite = matches!(cond.kind, ExprKind::Bool(true));
        if !infinite {
            // The condition runs on every iteration, inside the loop
            self.line(cond.span);
            let c = self.cond_bool(cond);
            self.emit(St::If(format!("!{}", c), vec![St::Break], vec![]));
        }
        self.loops.push(self.scopes.len());
        self.block(body, &Dest::None, SK::Loop);
        self.loops.pop();
        let inner = self.restore(saved);
        self.emit(St::Loop(inner));
    }

    // Only fuse calls resolved to the standard Str methods. A user type can have
    // methods with these names and arbitrary side effects.
    fn str_parts<'e>(&self, e: &'e Expr) -> Option<(&'e Expr, &'static str)> {
        let ExprKind::MethodCall { recv, .. } = &e.kind else { return None };
        let Callee::Fn { fid, .. } = self.info.calls.get(&e.id)? else { return None };
        let fd = self.p.func(*fid);
        if !fd.is_std || fd.owner_name.as_deref() != Some("Str") {
            return None;
        }
        match fd.name.as_str() {
            "words" => Some((recv, "word")),
            "lines" => Some((recv, "line")),
            "bytes" => Some((recv, "byte")),
            _ => None,
        }
    }

    // Only scalar operations can appear in a proven loop. In particular no calls,
    // moves, copies of the container, resizing, or assignments to its index.
    fn scalar_expr(&self, e: &Expr) -> bool {
        if !matches!(self.ty(e), Ty::Int(_) | Ty::Float(_) | Ty::Bool) {
            return false;
        }
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Byte(_) | ExprKind::Bool(_) => true,
            ExprKind::Ident(_) => self.local_of(e).is_some(),
            ExprKind::Unary(_, x) => self.scalar_expr(x),
            ExprKind::Binary(_, x, y) => self.scalar_expr(x) && self.scalar_expr(y),
            ExprKind::Index(b, i) => self.local_of(b).is_some()
                && matches!(self.ty(b), Ty::Vec(_) | Ty::Slice(_) | Ty::Str) && self.scalar_expr(i),
            _ => false,
        }
    }

    /// Prove that 0..xs.len stays in bounds, and whether the loop writes xs[i].
    fn indexed_loop(&self, index: NodeId, lo: &Expr, hi: &Expr, body: &Block) -> Option<(NodeId, bool)> {
        if !matches!(lo.kind, ExprKind::Int(0)) || body.tail.is_some() { return None; }
        let ExprKind::MethodCall { recv, .. } = &hi.kind else { return None };
        let Callee::Fn { fid, .. } = self.info.calls.get(&hi.id)? else { return None };
        let fd = self.p.func(*fid);
        if !fd.is_std || fd.name != "len" || !matches!(fd.owner_name.as_deref(), Some("Slice" | "Str")) {
            return None;
        }
        let base = self.local_of(recv)?;
        if !matches!(self.local_ty(base), Ty::Vec(_) | Ty::Slice(_) | Ty::Str) { return None; }
        let mut writes = false;
        for stmt in &body.stmts {
            match &stmt.kind {
                StmtKind::Let { init, .. } if self.scalar_expr(init) => {}
                StmtKind::Assign { target, value, .. } if self.scalar_expr(value) && self.scalar_expr(target) => {
                    if let ExprKind::Index(b, i) = &target.kind {
                        if self.local_of(b)? != base || self.local_of(i)? != index { return None; }
                        writes = true;
                    } else if self.local_of(target)? == index {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        Some((base, writes))
    }

    // A single scalar store cannot share, move or resize its destination.
    // Hoist only the uniqueness check. Computed indices still require bounds checks.
    fn scalar_store(&self, body: &Block) -> Option<NodeId> {
        if body.tail.is_some() || body.stmts.len() != 1 { return None; }
        let StmtKind::Assign { target, value, .. } = &body.stmts[0].kind else { return None };
        let ExprKind::Index(base, _) = &target.kind else { return None };
        if !matches!(self.ty(base), Ty::Vec(_)) || !self.scalar_expr(target) || !self.scalar_expr(value) {
            return None;
        }
        self.local_of(base)
    }

    // Lazily register vector snapshots while lowering a scalar-only loop.
    // Their declarations go after detaching the destination and before the loop.
    fn loop_slice(&mut self, base: &Expr) -> Option<String> {
        let slices = self.loop_slices.as_ref()?;
        let id = self.local_of(base)?;
        if let Some((_, name)) = slices.iter().find(|(b, _)| *b == id) {
            return Some(name.clone());
        }
        let name = self.fresh("view");
        self.loop_slices.as_mut()?.push((id, name.clone()));
        Some(name)
    }

    /// Recognize a contiguous scaled vector addition. The existing scalar
    /// store proof excludes calls and changes to the vectors or loop bounds.
    fn scaled_add(&self, body: &Block, index: NodeId, hi: &str) -> Option<String> {
        let slices = self.loop_slices.as_ref()?;
        let StmtKind::Assign { op: AssignOp::Add, target, value } = &body.stmts.first()?.kind else { return None };
        let ExprKind::Binary(BinOp::Mul, a, b) = &value.kind else { return None };
        let scalar = |x: &Expr| -> Option<String> {
            if self.ty(x) != I64 { return None; }
            match x.kind {
                ExprKind::Int(n) if n <= i64::MAX as u128 => Some(format!("INT64_C({n})")),
                _ => self.local_of(x).filter(|id| *id != index).map(|id| self.local_lv(id)),
            }
        };
        let span = |x: &Expr| -> Option<String> {
            let ExprKind::Index(base, at) = &x.kind else { return None };
            if self.ty(base) != Ty::Vec(Box::new(I64)) || self.ty(at) != I64 { return None; }
            let id = self.local_of(base)?;
            let (_, view) = slices.iter().find(|(b, _)| *b == id)?;
            let offset = if self.local_of(at) == Some(index) {
                "0".into()
            } else {
                let ExprKind::Binary(BinOp::Add, off, i) = &at.kind else { return None };
                if self.local_of(i) != Some(index) { return None; }
                if let ExprKind::Binary(BinOp::Mul, l, r) = &off.kind {
                    format!("k_try_offset({}, {})", scalar(l)?, scalar(r)?)
                } else {
                    scalar(off)?
                }
            };
            Some(format!("{view}, {offset}"))
        };
        let (factor, src) = if let Some(k) = scalar(a) { (k, span(b)?) } else { (scalar(b)?, span(a)?) };
        Some(format!("k_axpy_prefix({}, {src}, {factor}, {hi})", span(target)?))
    }

    fn proven_index(&self, base: &Expr, index: &Expr) -> bool {
        self.indexed.is_some_and(|(b, i)| self.local_of(base) == Some(b) && self.local_of(index) == Some(i))
    }

    fn for_loop(&mut self, a: &Binder, b: Option<&Binder>, own: bool, iter: &Expr, body: &Block) {
        let kind = self.info.fors.get(&a.id).copied().unwrap_or(ForKind::Range);
        let saved = self.sub_code();
        self.push_scope(SK::Block);
        let parts = if own { None } else { self.str_parts(iter) };
        match (kind, parts) {
            (ForKind::Range, _) => {
                let ExprKind::Range(Some(lo), Some(hi)) = &iter.kind else { panic!("internal: range loop") };
                let t = self.local_ty(a.id);
                let mut done = vec![];
                let lv = self.ex(lo, &Mo::Own(t.clone()));
                let lv = self.freeze(lv, &t);
                done.push((lv, t.clone()));
                let saved2 = self.sub_code();
                let hv = self.ex(hi, &Mo::Own(t.clone()));
                let code = self.restore(saved2);
                self.seq(&mut done, code);
                let hv = self.freeze(hv, &t);
                let lo_s = self.val(&done[0].0);
                let hi_s = self.val(&hv);
                let hi_n = self.tmp(&t, hi_s);
                let c = self.cty(&t);
                let i = self.fresh(&format!("{}_", a.name.name));
                self.locals.insert(a.id, Local { c: i.clone(), ptr: false });
                let saved_index = self.indexed;
                let saved_slices = self.loop_slices.take();
                if let Some((base, writes)) = self.indexed_loop(a.id, lo, hi, body) {
                    if writes {
                        if let Ty::Vec(elem) = self.local_ty(base) {
                            let desc = self.desc(&elem);
                            let lv = self.local_lv(base);
                            let unique = St::Do(format!("k_vec_unique(&{}, {});", lv, desc));
                            self.emit(St::If(format!("{} > 0", hi_n), vec![unique], vec![]));
                        }
                    }
                    self.indexed = Some((base, a.id));
                } else if let Some(base) = self.scalar_store(body) {
                    if let Ty::Vec(elem) = self.local_ty(base) {
                        let desc = self.desc(&elem);
                        let unique = St::Do(format!("k_vec_unique(&{}, {});", self.local_lv(base), desc));
                        self.emit(St::If(format!("{} < {}", lo_s, hi_n), vec![unique], vec![]));
                        self.loop_slices = Some(vec![]);
                    }
                }
                let body_code = self.loop_body(body, &[]);
                self.indexed = saved_index;
                let lo_s = if t == I64 && matches!(lo.kind, ExprKind::Int(0)) {
                    let prefix = self.scaled_add(body, a.id, &hi_n);
                    self.l.uses_axpy |= prefix.is_some();
                    prefix.unwrap_or(lo_s)
                } else { lo_s };
                if let Some(slices) = self.loop_slices.take() {
                    for (id, name) in slices {
                        self.decl("KSlice", &name, format!("k_vec_as_slice({})", self.local_lv(id)));
                    }
                }
                self.loop_slices = saved_slices;
                self.emit(St::For { init: format!("{} {} = {}", c, i, lo_s), cond: format!("{} < {}", i, hi_n), step: format!("{}++", i), body: body_code });
            }
            (ForKind::Vec, Some((src, part))) => {
                // The body can replace or mutate the original string. Hold a snapshot
                // for the whole loop and borrow each part from that snapshot.
                let v = self.ex(src, &Mo::Ref);
                let snapshot = self.tmp_owned(&Ty::Str, format!("k_str_copy({})", self.val(&v)));
                let s = self.val(&snapshot);
                let i = self.fresh("i");
                let mut pre = vec![];
                if b.is_some() {
                    pre.push((a.id, a.name.name.clone(), I64, i.clone(), false, false));
                }
                let el = b.unwrap_or(a);
                let cond = if part == "byte" {
                    pre.push((el.id, el.name.name.clone(), U8, format!("k_str_data(&{})[{}]", s, i), false, false));
                    format!("{} < {}.n", i, s)
                } else {
                    let pos = self.tmp(&I64, "0".into());
                    let item = self.tmp(&Ty::Str, "{0}".into());
                    pre.push((el.id, el.name.name.clone(), Ty::Str, format!("&{}", item), true, false));
                    format!("k_next_{}({}, &{}, &{})", part, s, pos, item)
                };
                let body = self.loop_body(body, &pre);
                self.emit(St::For { init: format!("int64_t {} = 0", i), cond, step: format!("{}++", i), body });
            }
            (ForKind::Vec | ForKind::Slice, _) => {
                let elem = match self.ty(iter) {
                    Ty::Vec(e) | Ty::Slice(e) => *e,
                    _ => Ty::Unit,
                };
                let ce = self.cty(&elem);
                let (it, owned) = if own {
                    // consume: take a unique buffer and move elements out
                    let d = self.desc(&elem);
                    let src = if self.is_place(iter) {
                        let w = self.write_lv(iter);
                        format!("k_vec_take(&{}, {})", w, d)
                    } else {
                        let v = self.ex(iter, &Mo::Own(Ty::Vec(Box::new(elem.clone()))));
                        let s = self.val(&v);
                        self.consumed(&v);
                        let n = self.tmp(&Ty::Vec(Box::new(elem.clone())), s);
                        format!("k_vec_take(&{}, {})", n, d)
                    };
                    let n = self.fresh("it");
                    self.decl("KVec", &n, src);
                    self.reg(format!("k_vec_drop({}, {});", n, d));
                    (format!("k_vec_as_slice({})", n), true)
                } else {
                    let v = self.ex(iter, &Mo::Ref);
                    let s = self.val(&v);
                    let sl = if kind == ForKind::Vec { format!("k_vec_as_slice({})", s) } else { s };
                    (sl, false)
                };
                let sn = self.fresh("it");
                self.decl("KSlice", &sn, it);
                let i = self.fresh("i");
                let elv = format!("(({} *){}.p)[{}]", ce, sn, i);
                let mut pre = vec![];
                let (ebind, ibind) = match b {
                    Some(b2) => (b2, Some(a)),
                    None => (a, None),
                };
                if let Some(ib) = ibind {
                    pre.push((ib.id, ib.name.name.clone(), I64, i.clone(), false, false));
                }
                if owned {
                    pre.push((ebind.id, ebind.name.name.clone(), elem.clone(), elv.clone(), false, true));
                } else if self.is_copy(&elem) {
                    pre.push((ebind.id, ebind.name.name.clone(), elem.clone(), elv.clone(), false, false));
                } else {
                    pre.push((ebind.id, ebind.name.name.clone(), elem.clone(), format!("&{}", elv), true, false));
                }
                let zero_after = if owned && self.l.needs_drop(&elem) { Some(format!("memset(&{}, 0, sizeof({}));", elv, ce)) } else { None };
                let body_code = self.loop_body_with(body, &pre, zero_after);
                self.emit(St::For { init: format!("int64_t {} = 0", i), cond: format!("{} < {}.n", i, sn), step: format!("{}++", i), body: body_code });
            }
            (ForKind::Map | ForKind::Set, _) => {
                let (kt, vt) = match self.ty(iter) {
                    Ty::Map(k, v) => (*k, Some(*v)),
                    Ty::Set(k) => (*k, None),
                    _ => (Ty::Unit, None),
                };
                let v = self.ex(iter, &Mo::Ref);
                let s = self.val(&v);
                let m = self.fresh("it");
                self.decl("KMap", &m, s);
                let dk = self.desc(&kt);
                let dv = match &vt {
                    Some(v) => self.desc(v),
                    None => "&k_type_unit0".into(),
                };
                let i = self.fresh("i");
                let ck = self.cty(&kt);
                let mut pre = vec![];
                let klv = format!("(*({} *)k_map_key({}, {}, {}, {}))", ck, m, i, dk, dv);
                if self.is_copy(&kt) {
                    pre.push((a.id, a.name.name.clone(), kt.clone(), klv, false, false));
                } else {
                    pre.push((a.id, a.name.name.clone(), kt.clone(), format!("&{}", klv), true, false));
                }
                if let (Some(b2), Some(vt)) = (b, &vt) {
                    let cv = self.cty(vt);
                    let vlv = format!("(*({} *)k_map_val({}, {}, {}, {}))", cv, m, i, dk, dv);
                    if self.is_copy(vt) {
                        pre.push((b2.id, b2.name.name.clone(), vt.clone(), vlv, false, false));
                    } else {
                        pre.push((b2.id, b2.name.name.clone(), vt.clone(), format!("&{}", vlv), true, false));
                    }
                }
                let body_code = self.loop_body_with(body, &pre, None);
                self.emit(St::For {
                    init: format!("int64_t {} = k_map_next({}, 0, {}, {})", i, m, dk, dv),
                    cond: format!("{} >= 0", i),
                    step: format!("{} = k_map_next({}, {} + 1, {}, {})", i, m, i, dk, dv),
                    body: body_code,
                });
            }
            (ForKind::Chan, _) => {
                let et = match self.ty(iter) {
                    Ty::Chan(e) => *e,
                    _ => Ty::Unit,
                };
                let v = self.ex(iter, &Mo::Ref);
                let s = self.val(&v);
                let ch = self.fresh("it");
                self.decl("KChan", &ch, s);
                let ot = Ty::Opt(Box::new(et.clone()));
                let co = self.cty(&ot);
                let d = self.desc(&et);
                let o = self.fresh("o");
                let loc = self.loc(iter.span);
                let mut head = vec![
                    St::Decl { ty: co, name: o.clone(), init: "{0}".into() },
                    St::Do(format!("rt_Chan_recv(&{}, {}, {}, {});", o, ch, d, loc)),
                    St::If(format!("!{}.some", o), vec![St::Break], vec![]),
                ];
                let pre = vec![(a.id, a.name.name.clone(), et.clone(), format!("{}.v", o), false, true)];
                let body_code = self.loop_body_with(body, &pre, None);
                head.extend(body_code);
                self.emit(St::Loop(head));
            }
        }
        self.pop_scope();
        let inner = self.restore(saved);
        self.emit(St::Block(inner));
    }

    fn loop_body(&mut self, body: &Block, pre: &[(NodeId, String, Ty, String, bool, bool)]) -> Vec<St> {
        self.loop_body_with(body, pre, None)
    }

    /// Lowers a loop body: bindings `(id, name, type, init, by-pointer, owned)` are declared in
    /// the loop scope (so `continue` releases them).
    fn loop_body_with(&mut self, body: &Block, pre: &[(NodeId, String, Ty, String, bool, bool)], after_bind: Option<String>) -> Vec<St> {
        let saved = self.sub_code();
        self.loops.push(self.scopes.len());
        self.push_scope(SK::Loop);
        for (id, name, t, init, ptr, owned) in pre {
            self.bind(*id, name, t, init.clone(), *ptr, *owned);
        }
        if let Some(z) = after_bind {
            self.emit_do(z);
        }
        self.block_body(body, &Dest::None);
        self.pop_scope();
        self.loops.pop();
        self.restore(saved)
    }

    // ------------------------------------------------------------------ assignment

    fn assign(&mut self, op: AssignOp, target: &Expr, value: &Expr) {
        let tt = self.ty(target);
        match op.bin() {
            None => {
                let v = self.ex(value, &Mo::Own(tt.clone()));
                if matches!(v, V::U) && !matches!(tt, Ty::Unit) {
                    return;
                }
                let lv = self.target_lv(target, true);
                let c = self.cty(&tt);
                let p = self.fresh("p");
                self.decl(&format!("{}*", c), &p, format!("&{}", lv));
                if let Some(d) = self.l.drop_lv(&tt, &format!("(*{})", p)) {
                    self.emit_do(d);
                }
                let s = self.val(&v);
                self.emit_do(format!("*{} = {};", p, s));
                self.consumed(&v);
            }
            Some(bop) => {
                if tt == Ty::Str && bop == BinOp::Add {
                    // Format a single interpolated integer directly into the destination.
                    // Snapshot the RHS first: indexing the target can run user code.
                    if let ExprKind::Str(parts) = &value.kind {
                        let mut parts = parts.iter().filter(|p| !matches!(p, StrPart::Lit(s) if s.is_empty()));
                        if let (Some(StrPart::Expr(x)), None) = (parts.next(), parts.next()) {
                            let ty = self.ty(x);
                            if matches!(ty, Ty::Int(_)) {
                                let v = self.ex(x, &Mo::Ref);
                                let number = self.tmp(&ty, self.val(&v));
                                let lv = self.target_lv(target, true);
                                let show = self.l.show_lv(&ty, &format!("&{}", lv), &number, "true");
                                self.emit_do(show);
                                return;
                            }
                        }
                    }
                    let v = self.ex(value, &Mo::Ref);
                    let s = self.val(&v);
                    // `m[k] += s` on a missing key starts from ""
                    let lv = self.target_lv(target, true);
                    let loc = self.loc(value.span);
                    self.emit_do(format!("rt_Str_push(&{}, {}, {});", lv, s, loc));
                    return;
                }
                let v = self.ex(value, &Mo::Own(tt.clone()));
                let v = self.freeze(v, &tt);
                let s = self.val(&v);
                // `m[k] += n` on a missing key starts from 0
                let lv = self.target_lv(target, matches!(tt, Ty::Int(_) | Ty::Float(_)));
                let c = self.cty(&tt);
                let p = self.fresh("p");
                self.decl(&format!("{}*", c), &p, format!("&{}", lv));
                let r = self.arith(bop, &tt, &format!("*{}", p), &s, target.span.to(value.span));
                self.emit_do(format!("*{} = {};", p, r));
            }
        }
    }

    /// Write place of an assignment target (`insert`: a map index inserts a missing key).
    fn target_lv(&mut self, e: &Expr, insert: bool) -> String {
        if let ExprKind::Index(b, k) = &e.kind {
            if self.info.index.get(&e.id) == Some(&IndexKind::Map) && insert {
                let (kt, vt) = match self.ty(b) {
                    Ty::Map(k, v) => (*k, *v),
                    _ => (Ty::Unit, Ty::Unit),
                };
                let key = self.key_lv(k, &kt);
                let base = self.write_lv(b);
                let (dk, dv) = (self.desc(&kt), self.desc(&vt));
                let cv = self.cty(&vt);
                if kt == I64 && vt == I64 {
                    return format!("(*k_map_i64_entry(&{}, {}, {}))", base, key, dk);
                }
                return format!("(*({} *)k_map_entry(&{}, &{}, {}, {}))", cv, base, key, dk, dv);
            }
        }
        self.write_lv(e)
    }

    // ------------------------------------------------------------------ places

    fn is_place(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Ident(_) => matches!(self.p.res.get(&e.id), Some(Res::Local(_))),
            ExprKind::SelfVal => true,
            ExprKind::Field(b, _) => !self.info.values.contains_key(&e.id) && self.info.fields.contains_key(&e.id) && self.is_place(b),
            ExprKind::Index(b, i) => !matches!(i.kind, ExprKind::Range(..)) && matches!(self.info.index.get(&e.id), Some(IndexKind::Vec) | Some(IndexKind::Slice) | Some(IndexKind::Map)) && self.is_place(b),
            _ => false,
        }
    }

    /// Is `e` a projection (field or element) that can be borrowed in place, possibly from a
    /// temporary?
    fn is_projection(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Field(_, _) => !self.info.values.contains_key(&e.id) && self.info.fields.contains_key(&e.id),
            ExprKind::Index(_, i) => !matches!(i.kind, ExprKind::Range(..)) && matches!(self.info.index.get(&e.id), Some(IndexKind::Vec) | Some(IndexKind::Slice) | Some(IndexKind::Map)),
            _ => false,
        }
    }

    fn local_of(&self, e: &Expr) -> Option<NodeId> {
        match &e.kind {
            ExprKind::Ident(_) => match self.p.res.get(&e.id) {
                Some(Res::Local(id)) => Some(*id),
                _ => None,
            },
            ExprKind::SelfVal => self.self_id,
            _ => None,
        }
    }

    /// A stable index temporary.
    fn index_val(&mut self, i: &Expr) -> String {
        let v = self.ex(i, &Mo::Own(I64));
        let v = self.freeze(v, &I64);
        match v {
            V::R(s, _) if s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => s,
            v => {
                let s = self.val(&v);
                self.tmp(&I64, s)
            }
        }
    }

    /// An lvalue holding a map key (borrowed place or temporary).
    fn key_lv(&mut self, k: &Expr, kt: &Ty) -> String {
        let v = self.ex(k, &Mo::Ref);
        match v {
            V::P(s) if !self.is_copy(kt) => s,
            v => {
                let s = self.val(&v);
                if matches!(&v, V::R(n, id) if *id != 0 && !n.contains(['(', ' '])) {
                    return s;
                }
                if self.is_copy(kt) {
                    self.tmp(kt, s)
                } else {
                    match v {
                        V::R(_, id) if id != 0 => s,
                        _ => {
                            
                            self.tmp(kt, s)
                        }
                    }
                }
            }
        }
    }

    fn field_lv(&mut self, base: &str, bt: &Ty, fidx: usize, write: bool, sp: Span) -> String {
        let sh = self.l.shape(bt);
        let Shape::Struct { slots, .. } = sh else { panic!("internal: field of non-struct") };
        let s = &slots[fidx];
        if s.boxed {
            let c = self.cty(&s.ty);
            if write {
                let d = self.desc(&s.ty);
                format!("(*({} *)k_box_mut(&{}.{}, {}))", c, base, s.path, d)
            } else {
                let loc = self.loc(sp);
                format!("(*({} *)k_box_get({}.{}, {}))", c, base, s.path, loc)
            }
        } else {
            format!("{}.{}", base, s.path)
        }
    }

    /// Read place of a place-like expression (borrowed; temporaries for non-place bases).
    fn read_lv(&mut self, e: &Expr) -> String {
        if let Some(id) = self.local_of(e) {
            return self.local_lv(id);
        }
        match &e.kind {
            ExprKind::Field(b, _) if self.is_projection(e) => {
                let bt = self.ty(b);
                let base = self.read_lv(b);
                let fi = self.info.fields[&e.id];
                self.field_lv(&base, &bt, fi, false, e.span)
            }
            ExprKind::Index(b, i) if self.is_projection(e) => {
                let bt = self.ty(b);
                let base = self.read_lv(b);
                let loc = self.loc(e.span);
                match bt {
                    Ty::Vec(et) => {
                        let ix = self.index_val(i);
                        let c = self.cty(&et);
                        if self.proven_index(b, i) {
                            return format!("(({} *)({})->data)[{}]", c, base, ix);
                        }
                        if let Some(slice) = self.loop_slice(b) {
                            return format!("(*({} *)k_slice_at({}, {}, sizeof({}), {}))", c, slice, ix, c, loc);
                        }
                        format!("(*({} *)k_vec_at({}, {}, sizeof({}), {}))", c, base, ix, c, loc)
                    }
                    Ty::Slice(et) => {
                        let ix = self.index_val(i);
                        let c = self.cty(&et);
                        if self.proven_index(b, i) {
                            return format!("(({} *)({}).p)[{}]", c, base, ix);
                        }
                        format!("(*({} *)k_slice_at({}, {}, sizeof({}), {}))", c, base, ix, c, loc)
                    }
                    Ty::Map(kt, vt) => {
                        let key = self.key_lv(i, &kt);
                        let (dk, dv) = (self.desc(&kt), self.desc(&vt));
                        let c = self.cty(&vt);
                        format!("(*({} *)k_map_at({}, &{}, {}, {}, {}))", c, base, key, dk, dv, loc)
                    }
                    _ => panic!("internal: index of {:?}", bt),
                }
            }
            _ => {
                // a value: materialize it
                let v = self.ex(e, &Mo::Ref);
                match v {
                    V::P(s) => s,
                    V::R(s, id) => {
                        if id != 0 || is_c_var(&s) {
                            s
                        } else {
                            let t = self.ty(e);
                            self.tmp(&t, s)
                        }
                    }
                    V::U => {
                        let t = self.ty(e);
                        let z = self.zero(&t);
                        self.tmp(&t, z)
                    }
                }
            }
        }
    }

    /// Write place: makes copy-on-write containers and boxes on the path unique.
    fn write_lv(&mut self, e: &Expr) -> String {
        if let Some(id) = self.local_of(e) {
            return self.local_lv(id);
        }
        match &e.kind {
            ExprKind::Field(b, _) if self.is_projection(e) => {
                let bt = self.ty(b);
                let base = self.write_lv(b);
                let fi = self.info.fields[&e.id];
                self.field_lv(&base, &bt, fi, true, e.span)
            }
            ExprKind::Index(b, i) if self.is_projection(e) => {
                let bt = self.ty(b);
                let loc = self.loc(e.span);
                match bt {
                    Ty::Vec(et) => {
                        let ix = self.index_val(i);
                        let base = self.write_lv(b);
                        let c = self.cty(&et);
                        let d = self.desc(&et);
                        if self.proven_index(b, i) {
                            return format!("(({} *)({})->data)[{}]", c, base, ix);
                        }
                        if let Some(slice) = self.loop_slice(b) {
                            return format!("(*({} *)k_slice_at({}, {}, sizeof({}), {}))", c, slice, ix, c, loc);
                        }
                        format!("(*({} *)k_vec_at_mut(&{}, {}, {}, {}))", c, base, ix, d, loc)
                    }
                    Ty::Slice(et) => {
                        let ix = self.index_val(i);
                        let base = self.read_lv(b);
                        let c = self.cty(&et);
                        if self.proven_index(b, i) {
                            return format!("(({} *)({}).p)[{}]", c, base, ix);
                        }
                        format!("(*({} *)k_slice_at({}, {}, sizeof({}), {}))", c, base, ix, c, loc)
                    }
                    Ty::Map(kt, vt) => {
                        let key = self.key_lv(i, &kt);
                        let base = self.write_lv(b);
                        let (dk, dv) = (self.desc(&kt), self.desc(&vt));
                        let c = self.cty(&vt);
                        format!("(*({} *)k_map_at_mut(&{}, &{}, {}, {}, {}))", c, base, key, dk, dv, loc)
                    }
                    _ => panic!("internal: index of {:?}", bt),
                }
            }
            _ => self.read_lv(e),
        }
    }

    // ------------------------------------------------------------------ expressions

    fn ex(&mut self, e: &Expr, m: &Mo) -> V {
        match m {
            Mo::Own(to) => self.ex_own(e, to),
            Mo::Ref => self.ex_ref(e),
        }
    }

    fn ex_ref(&mut self, e: &Expr) -> V {
        let t = self.ty(e);
        if self.is_place(e) || self.is_projection(e) {
            return V::P(self.read_lv(e));
        }
        if is_ctrl(e) {
            if self.is_copy(&t) || typeck::is_resource(&t) {
                return self.ex_own(e, &t);
            }
            return self.ctrl_holder(e, &t, true);
        }
        self.ex_val(e)
    }

    fn ex_own(&mut self, e: &Expr, to: &Ty) -> V {
        let t = self.ty(e);
        if self.is_place(e) {
            let pl = self.read_lv(e);
            let v = if self.is_copy(&t) {
                V::P(pl)
            } else if self.info.autocopies.contains(&e.id) {
                let c = self.l.copy_lv(&t, &pl);
                self.tmp_owned(&t, c)
            } else {
                self.move_out(&t, &pl)
            };
            return self.coerce(v, &t, to);
        }
        if self.is_projection(e) {
            // projection of a temporary: copy it out
            let pl = self.read_lv(e);
            let v = if self.is_copy(&t) {
                V::P(pl)
            } else {
                let c = self.l.copy_lv(&t, &pl);
                self.tmp_owned(&t, c)
            };
            return self.coerce(v, &t, to);
        }
        if is_ctrl(e) {
            if matches!(to, Ty::Unit | Ty::Never) {
                self.into_dest(e, &Dest::None);
                return V::U;
            }
            return self.ctrl_holder(e, to, false);
        }
        let v = self.ex_val(e);
        self.coerce(v, &t, to)
    }

    /// Evaluates a control-flow expression into a fresh owned variable.
    fn ctrl_holder(&mut self, e: &Expr, to: &Ty, copy_places: bool) -> V {
        let z = self.zero(to);
        let n = self.tmp(to, z);
        let id = self.reg_drop(to, &n);
        self.into_dest(e, &Dest::Var { lv: n.clone(), ty: to.clone(), copy_places });
        V::R(n, id)
    }

    /// Converts an owned value of type `from` to `to` (T -> ?T, T -> T !E, never).
    fn coerce(&mut self, v: V, from: &Ty, to: &Ty) -> V {
        if from == to || matches!(to, Ty::Err) || matches!(from, Ty::Err) {
            return v;
        }
        if matches!(from, Ty::Never) || matches!(v, V::U) && matches!(from, Ty::Never) {
            return V::U;
        }
        match to {
            Ty::Unit | Ty::Never => V::U,
            Ty::Opt(inner) if **inner == *from || from.has_vars() => {
                let c = self.cty(to);
                let s = self.val(&v);
                let id = if let V::R(_, id) = v { id } else { 0 };
                V::R(format!("(({}){{.some = true, .v = {}}})", c, s), id)
            }
            Ty::Res(ok, _) if **ok == *from => {
                let c = self.cty(to);
                if **ok == Ty::Unit {
                    return V::R(format!("(({}){{0}})", c), 0);
                }
                let s = self.val(&v);
                let id = if let V::R(_, id) = v { id } else { 0 };
                V::R(format!("(({}){{.tag = 0, .u.ok = {}}})", c, s), id)
            }
            Ty::Res(_, err) if **err == *from => {
                let c = self.cty(to);
                let s = self.val(&v);
                let id = if let V::R(_, id) = v { id } else { 0 };
                V::R(format!("(({}){{.tag = 1, .u.err = {}}})", c, s), id)
            }
            Ty::Slice(_) => match from {
                Ty::Vec(_) => {
                    let s = self.val(&v);
                    V::R(format!("k_vec_as_slice({})", s), 0)
                }
                _ => v,
            },
            _ => v,
        }
    }

    /// Lowers a non-place, non-control-flow expression to an owned value of its own type.
    fn ex_val(&mut self, e: &Expr) -> V {
        let t = self.ty(e);
        match &e.kind {
            ExprKind::Int(n) => V::R(self.int_lit(*n, &t, false), 0),
            ExprKind::Float(f) => V::R(float_lit(*f, &t), 0),
            ExprKind::Byte(b) => V::R(match &t {
                Ty::Int(k) => format!("(({}){})", k.c(), b),
                _ => format!("((uint8_t){})", b),
            }, 0),
            ExprKind::Bool(b) => V::R(if *b { "true".into() } else { "false".into() }, 0),
            ExprKind::Str(parts) => self.string(parts),
            ExprKind::Ident(_) | ExprKind::TypePath { .. } | ExprKind::Field(..) => self.value_ref(e, &t),
            ExprKind::SelfVal => V::P(self.read_lv(e)),
            ExprKind::StructLit { fields, .. } => self.struct_lit(e, &t, fields),
            ExprKind::Call { callee, args } => self.call(e, Some(callee), None, args),
            ExprKind::MethodCall { recv, args, .. } => self.call(e, None, Some(recv), args),
            ExprKind::Index(b, i) => self.index_val_expr(e, b, i, &t),
            ExprKind::Range(..) => V::U,
            ExprKind::Unary(op, x) => self.unary(*op, x, &t, e.span),
            ExprKind::Binary(op, a, b) => self.binary(*op, a, b, &t, e.span),
            ExprKind::Try(x) => self.try_expr(e, x),
            ExprKind::Spawn(x) => self.spawn(x),
            ExprKind::Return(v) => {
                self.ret(v.as_deref());
                V::U
            }
            ExprKind::Break => {
                let to = *self.loops.last().expect("break outside loop");
                debug_assert!(self.scopes[to].kind == SK::Loop, "break unwinds to a non-loop scope");
                self.unwind(to);
                self.emit(St::Break);
                V::U
            }
            ExprKind::Continue => {
                let to = *self.loops.last().expect("continue outside loop");
                debug_assert!(self.scopes[to].kind == SK::Loop, "continue unwinds to a non-loop scope");
                self.unwind(to);
                self.emit(St::Continue);
                V::U
            }
            ExprKind::VecLit(es) => self.vec_lit(es, &t),
            ExprKind::AssignExpr { op, target, value } => {
                self.assign(*op, target, value);
                V::U
            }
            ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Block(_) | ExprKind::Unsafe { .. } | ExprKind::View { .. } => self.ex_own(e, &t),
            ExprKind::Err => V::U,
        }
    }

    fn int_lit(&self, n: u128, t: &Ty, neg: bool) -> String {
        match t {
            Ty::Float(_) => {
                let f = if neg { -(n as f64) } else { n as f64 };
                float_lit(f, t)
            }
            Ty::Int(k) => {
                let s = if neg { format!("-{}", n) } else { n.to_string() };
                match k {
                    IntK::I64 => {
                        if neg && n == 1u128 << 63 {
                            "INT64_MIN".into()
                        } else {
                            format!("INT64_C({})", s)
                        }
                    }
                    IntK::U64 => format!("UINT64_C({})", s),
                    k => format!("(({}){})", k.c(), s),
                }
            }
            _ => {
                if neg {
                    format!("(-{})", n)
                } else {
                    n.to_string()
                }
            }
        }
    }

    fn ret(&mut self, v: Option<&Expr>) {
        let rt = self.ret_ty.clone();
        match (v, self.ret_lv.clone()) {
            (Some(v), Some(lv)) => {
                self.into_dest(v, &Dest::Var { lv: lv.clone(), ty: rt, copy_places: false });
                self.unwind(0);
                self.emit(St::Return(Some(lv)));
            }
            (Some(v), None) => {
                self.into_dest(v, &Dest::None);
                self.unwind(0);
                self.emit(St::Return(None));
            }
            (None, Some(lv)) => {
                self.unit_into(&Dest::Var { lv: lv.clone(), ty: rt, copy_places: false });
                self.unwind(0);
                self.emit(St::Return(Some(lv)));
            }
            (None, None) => {
                self.unwind(0);
                self.emit(St::Return(None));
            }
        }
    }

    /// Identifiers and paths that are not places: functions, constants, unit variants.
    fn value_ref(&mut self, e: &Expr, t: &Ty) -> V {
        if self.is_place(e) || self.is_projection(e) {
            return V::P(self.read_lv(e));
        }
        match self.info.values.get(&e.id).cloned() {
            Some(ValRef::Local(id)) => V::P(self.local_lv(id)),
            Some(ValRef::Fn { fid, targs }) => {
                let targs: Vec<Ty> = targs.iter().map(|x| self.subst(x)).collect();
                let n = self.l.inst(fid, targs.clone());
                let fd = self.p.func(fid);
                if fd.is_std && fd.abi.is_none() {
                    V::R(self.l.std_value(&n, fid, &targs), 0)
                } else {
                    V::R(n, 0)
                }
            }
            Some(ValRef::Const(c)) => {
                let n = self.l.const_fn(c);
                let ct = self.subst(self.info.const_ty.get(&c).unwrap_or(t));
                if self.l.needs_drop(&ct) {
                    self.tmp_owned(&ct, format!("{}()", n))
                } else {
                    let n2 = self.tmp(&ct, format!("{}()", n));
                    V::R(n2, 0)
                }
            }
            Some(ValRef::Variant { ty, idx }) => {
                let vt = self.subst(&ty);
                let vt = if vt.has_vars() || matches!(vt, Ty::Err) { t.clone() } else { vt };
                self.variant(&vt, idx, vec![])
            }
            None => match self.p.res.get(&e.id) {
                Some(Res::Local(id)) => V::P(self.local_lv(*id)),
                _ => V::U,
            },
        }
    }

    // ------------------------------------------------------------------ strings

    fn string(&mut self, parts: &[StrPart]) -> V {
        if parts.iter().all(|p| matches!(p, StrPart::Lit(_))) {
            let s: String = parts.iter().map(|p| if let StrPart::Lit(s) = p { s.as_str() } else { "" }).collect();
            return V::R(format!("K_STR({}, {})", c_str_lit(s.as_bytes()), s.len()), 0);
        }
        let n = self.fresh("s");
        self.decl("KStr", &n, "{0}".into());
        let id = self.reg(format!("k_str_drop({});", n));
        for part in parts {
            match part {
                StrPart::Lit(s) => {
                    if !s.is_empty() {
                        self.emit_do(format!("k_str_append(&{}, {}, {});", n, c_str_lit(s.as_bytes()), s.len()));
                    }
                }
                StrPart::Expr(x) => {
                    let xt = self.ty(x);
                    let v = self.ex(x, &Mo::Ref);
                    let s = self.val(&v);
                    let st = match &xt {
                        Ty::Str => format!("k_str_append_str(&{}, {});", n, s),
                        _ => self.l.show_lv(&xt, &format!("&{}", n), &s, "true"),
                    };
                    self.emit_do(st);
                }
            }
        }
        V::R(n, id)
    }

    // ------------------------------------------------------------------ construction

    /// An empty variant has no owned fields. Store one immutable box per type
    /// and tag, and let the normal copy-on-write path detach it on mutation.
    fn box_value(&mut self, ty: &Ty, value: String) -> String {
        let n = self.tmp(ty, value);
        let c = self.cty(ty);
        let mut expr = format!("k_box_new(&{}, sizeof({}))", n, c);
        if let Ty::Adt(id, _) = ty {
            if let AdtKind::Enum(variants) = &self.p.adt(*id).kind {
                for (tag, (_, fields)) in variants.iter().enumerate() {
                    if !fields.is_empty() { continue; }
                    let leaf = format!("k_leaf_{}_{}", self.l.tid(ty), tag);
                    if self.l.used.insert(leaf.clone()) {
                        self.l.extra.push(format!(
                            "static const struct {{ KBox header; {c} value; }} {leaf} = {{.header = {{.rc = -1}}, .value = {{.tag = {tag}}}}};"
                        ));
                    }
                    expr = format!("({n}.tag == {tag} ? (KBox *)&{leaf}.header : {expr})");
                }
            }
        }
        expr
    }

    fn struct_lit(&mut self, e: &Expr, t: &Ty, fields: &[(Ident, Expr)]) -> V {
        let sh = self.l.shape(t);
        let Shape::Struct { slots, .. } = sh else { return V::U };
        let mut done: Vec<(V, Ty)> = vec![];
        let mut order = vec![];
        for (name, fe) in fields {
            let Some(j) = slots.iter().position(|s| s.label == name.name) else { continue };
            let st = slots[j].ty.clone();
            let saved = self.sub_code();
            let v = self.ex(fe, &Mo::Own(st.clone()));
            let code = self.restore(saved);
            self.seq(&mut done, code);
            done.push((v, st));
            order.push(j);
        }
        let mut inits = vec![];
        for (k, j) in order.iter().enumerate() {
            let s = &slots[*j];
            let v = done[k].0.clone();
            let mut val = self.val(&v);
            if matches!(v, V::U) {
                val = self.zero(&s.ty);
            }
            if s.boxed {
                val = self.box_value(&s.ty, val);
            }
            inits.push(format!(".{} = {}", s.path, val));
        }
        let c = self.cty(t);
        let init = if inits.is_empty() { "{0}".to_string() } else { format!("{{{}}}", inits.join(", ")) };
        let n = self.fresh("t");
        self.decl(&c, &n, init);
        for (v, _) in &done {
            self.consumed(v);
        }
        let _ = e;
        let id = self.reg_drop(t, &n);
        V::R(n, id)
    }

    /// Builds variant `idx` of enum-like type `t` from owned payload values.
    fn variant(&mut self, t: &Ty, idx: usize, payload: Vec<V>) -> V {
        let c = self.cty(t);
        let sh = self.l.shape(t);
        let Shape::Enum { tag, variants } = sh else { return V::U };
        let slots = variants.get(idx).map(|v| v.1.clone()).unwrap_or_default();
        let mut inits = vec![];
        if tag == "some" {
            inits.push(format!(".some = {}", if idx == 1 { "true" } else { "false" }));
        } else {
            inits.push(format!(".tag = {}", idx));
        }
        for (j, s) in slots.iter().enumerate() {
            let v = payload.get(j).cloned().unwrap_or(V::U);
            let mut val = if matches!(v, V::U) { self.zero(&s.ty) } else { self.val(&v) };
            if s.boxed {
                val = self.box_value(&s.ty, val);
            }
            inits.push(format!(".{} = {}", s.path, val));
        }
        let n = self.fresh("t");
        self.decl(&c, &n, format!("{{{}}}", inits.join(", ")));
        for v in &payload {
            self.consumed(v);
        }
        let id = self.reg_drop(t, &n);
        V::R(n, id)
    }

    fn vec_lit(&mut self, es: &[Expr], t: &Ty) -> V {
        let et = match t {
            Ty::Vec(e) => (**e).clone(),
            _ => Ty::Unit,
        };
        if es.is_empty() {
            return V::R("(KVec)0".into(), 0);
        }
        let d = self.desc(&et);
        let n = self.fresh("v");
        self.decl("KVec", &n, format!("k_vec_new({}, {})", es.len(), d));
        let id = self.reg(format!("k_vec_drop({}, {});", n, d));
        for x in es {
            let v = self.ex(x, &Mo::Own(et.clone()));
            let s = if matches!(v, V::U) { self.zero(&et) } else { self.val(&v) };
            let tmp = self.tmp(&et, s);
            self.emit_do(format!("k_vec_push(&{}, &{}, {});", n, tmp, d));
            self.consumed(&v);
        }
        V::R(n, id)
    }

    // ------------------------------------------------------------------ operators

    fn unary(&mut self, op: UnOp, x: &Expr, t: &Ty, sp: Span) -> V {
        if op == UnOp::Neg {
            if let ExprKind::Int(n) = x.kind {
                return V::R(self.int_lit(n, t, true), 0);
            }
            if let ExprKind::Float(f) = x.kind {
                return V::R(float_lit(-f, t), 0);
            }
        }
        let v = self.ex(x, &Mo::Ref);
        let s = self.val(&v);
        let r = match (op, t) {
            (UnOp::Neg, Ty::Int(k)) => format!("k_neg_{}({}, {})", k.name(), s, self.loc(sp)),
            (UnOp::Neg, _) => format!("(-{})", s),
            (UnOp::Not, Ty::Int(k)) => format!("(({})~{})", k.c(), s),
            (UnOp::Not, _) => format!("(!{})", s),
        };
        let n = self.tmp(t, r);
        V::R(n, 0)
    }

    /// Checked arithmetic on two C operands of type `t`.
    fn arith(&mut self, op: BinOp, t: &Ty, a: &str, b: &str, sp: Span) -> String {
        let loc = self.loc(sp);
        match t {
            Ty::Int(k) => {
                let f = match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    BinOp::Mul => "mul",
                    BinOp::Div => "div",
                    BinOp::Rem => "rem",
                    BinOp::Shl => "shl",
                    BinOp::Shr => "shr",
                    BinOp::BitAnd => return format!("(({})({} & {}))", k.c(), a, b),
                    BinOp::BitOr => return format!("(({})({} | {}))", k.c(), a, b),
                    BinOp::BitXor => return format!("(({})({} ^ {}))", k.c(), a, b),
                    _ => "add",
                };
                format!("k_{}_{}({}, {}, {})", f, k.name(), a, b, loc)
            }
            Ty::Float(_) => match op {
                BinOp::Rem => format!("fmod({}, {})", a, b),
                _ => format!("({} {} {})", a, op.text(), b),
            },
            Ty::Str => format!("k_str_concat({}, {})", a, b),
            _ => format!("({} {} {})", a, op.text(), b),
        }
    }

    fn binary(&mut self, op: BinOp, a: &Expr, b: &Expr, t: &Ty, sp: Span) -> V {
        if matches!(op, BinOp::And | BinOp::Or) {
            let av = self.ex(a, &Mo::Ref);
            let s = self.val(&av);
            let n = self.tmp(&Ty::Bool, s);
            let saved = self.sub_code();
            self.push_scope(SK::Stmt);
            let bv = self.ex(b, &Mo::Ref);
            let bs = self.val(&bv);
            self.emit_do(format!("{} = {};", n, bs));
            self.pop_scope();
            let inner = self.restore(saved);
            let c = if op == BinOp::And { n.clone() } else { format!("!{}", n) };
            self.emit(St::If(c, inner, vec![]));
            return V::R(n, 0);
        }
        // `x == None`
        if matches!(op, BinOp::Eq | BinOp::Ne) {
            let none_a = is_none_path(a);
            let none_b = is_none_path(b);
            if none_a || none_b {
                let other = if none_a { b } else { a };
                let v = self.ex(other, &Mo::Ref);
                let s = self.val(&v);
                let r = if op == BinOp::Eq { format!("(!({}).some)", s) } else { format!("(({}).some)", s) };
                let n = self.tmp(&Ty::Bool, r);
                return V::R(n, 0);
            }
        }
        let at = self.ty(a);
        let bt = self.ty(b);
        let mut done: Vec<(V, Ty)> = vec![];
        let av = self.ex(a, &Mo::Ref);
        done.push((av, at.clone()));
        let saved = self.sub_code();
        let bv = self.ex(b, &Mo::Ref);
        let code = self.restore(saved);
        self.seq(&mut done, code);
        let (x, y) = (self.val(&done[0].0), self.val(&bv));
        let r = match op {
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => self.compare(op, &at, &x, &y),
            _ => {
                let _ = bt;
                let r = self.arith(op, t, &x, &y, sp);
                if *t == Ty::Str {
                    return self.tmp_owned(t, r);
                }
                r
            }
        };
        let rt = if op.is_cmp() { Ty::Bool } else { t.clone() };
        let n = self.tmp(&rt, r);
        V::R(n, 0)
    }

    /// C expression comparing the values `x` and `y` of type `t`.
    fn compare(&mut self, op: BinOp, t: &Ty, x: &str, y: &str) -> String {
        match op {
            BinOp::Eq => self.l.eq_lv(t, x, y),
            BinOp::Ne => format!("(!{})", self.l.eq_lv(t, x, y)),
            _ => match t {
                Ty::Str => format!("(k_str_cmp({}, {}) {} 0)", x, y, op.text()),
                Ty::Adt(..) => format!("({} {} 0)", self.l.cmp_lv(t, x, y), op.text()),
                _ => format!("({} {} {})", x, op.text(), y),
            },
        }
    }

    /// `assert a OP b`: evaluates each side once and reports both values on failure.
    fn assert_cmp(&mut self, op: BinOp, a: &Expr, b: &Expr, t: &Ty, src: &str, sp: Span) {
        self.push_scope(SK::Stmt);
        let mut done: Vec<(V, Ty)> = vec![];
        let av = self.ex(a, &Mo::Ref);
        done.push((av, t.clone()));
        let saved = self.sub_code();
        let bv = self.ex(b, &Mo::Ref);
        let code = self.restore(saved);
        self.seq(&mut done, code);
        let (x, y) = (self.val(&done[0].0), self.val(&bv));
        let r = self.compare(op, t, &x, &y);
        let n = self.tmp(&Ty::Bool, r);
        let m = self.fresh("m");
        let loc = self.loc(sp);
        let head = format!("assertion failed: {} (left: ", src);
        let fail = vec![
            St::Decl { ty: "KStr".into(), name: m.clone(), init: "{0}".into() },
            St::Do(format!("k_show_lit(&{}, {});", m, c_str_lit(head.as_bytes()))),
            St::Do(self.l.show_lv(t, &format!("&{}", m), &x, "false")),
            St::Do(format!("k_show_lit(&{}, \", right: \");", m)),
            St::Do(self.l.show_lv(t, &format!("&{}", m), &y, "false")),
            St::Do(format!("k_show_lit(&{}, \")\");", m)),
            St::Do(format!("rt_panic({}, {});", m, loc)),
        ];
        self.emit(St::If(format!("!{}", n), fail, vec![]));
        self.pop_scope();
    }

    // ------------------------------------------------------------------ indexing

    fn index_val_expr(&mut self, e: &Expr, b: &Expr, i: &Expr, t: &Ty) -> V {
        let kind = self.info.index.get(&e.id).copied();
        let loc = self.loc(e.span);
        match kind {
            Some(IndexKind::Str) => {
                let bv = self.ex(b, &Mo::Ref);
                let ix = self.index_val(i);
                let s = self.val(&bv);
                let local = self.local_of(b);
                let view = match self.read_strings.iter_mut().find(|(id, _)| Some(*id) == local) {
                    Some((id, name)) => name.get_or_insert_with(|| format!("strview{}", id)).clone(),
                    None => format!("k_str_bytes(&{})", s),
                };
                let access = if self.proven_index(b, i) {
                    format!("{}.data[{}]", view, ix)
                } else {
                    format!("k_str_at({}, {}, {})", view, ix, loc)
                };
                let n = self.tmp(&U8, access);
                V::R(n, 0)
            }
            Some(IndexKind::StrRange) | Some(IndexKind::VecRange) | Some(IndexKind::SliceRange) => {
                let bv = self.ex(b, &Mo::Ref);
                let base = self.val(&bv);
                let (lo, hi) = match &i.kind {
                    ExprKind::Range(lo, hi) => (lo.clone(), hi.clone()),
                    _ => (None, None),
                };
                let lo_s = match lo {
                    Some(x) => self.index_val(&x),
                    None => "0".into(),
                };
                let len = match kind {
                    Some(IndexKind::StrRange) => format!("{}.n", base),
                    Some(IndexKind::VecRange) => format!("k_vec_len({})", base),
                    _ => format!("{}.n", base),
                };
                let hi_s = match hi {
                    Some(x) => self.index_val(&x),
                    None => self.tmp(&I64, len),
                };
                match kind {
                    Some(IndexKind::StrRange) => self.tmp_owned(&Ty::Str, format!("k_str_slice({}, {}, {}, {})", base, lo_s, hi_s, loc)),
                    Some(IndexKind::VecRange) => {
                        let et = match self.ty(b) {
                            Ty::Vec(x) => *x,
                            _ => Ty::Unit,
                        };
                        let c = self.cty(&et);
                        let n = self.tmp(t, format!("k_vec_slice({}, {}, {}, sizeof({}), {})", base, lo_s, hi_s, c, loc));
                        V::R(n, 0)
                    }
                    _ => {
                        let et = match self.ty(b) {
                            Ty::Slice(x) => *x,
                            _ => Ty::Unit,
                        };
                        let c = self.cty(&et);
                        let n = self.tmp(t, format!("k_slice_range({}, {}, {}, sizeof({}), {})", base, lo_s, hi_s, c, loc));
                        V::R(n, 0)
                    }
                }
            }
            _ => V::P(self.read_lv(e)),
        }
    }

    // ------------------------------------------------------------------ `?`

    fn try_expr(&mut self, e: &Expr, x: &Expr) -> V {
        let xt = self.ty(x);
        let kind = self.info.tries.get(&e.id).cloned().unwrap_or(TryKind::Opt);
        let v = self.ex(x, &Mo::Own(xt.clone()));
        let s = self.val(&v);
        self.consumed(&v);
        let o = self.tmp(&xt, s);
        let rt = self.ret_ty.clone();
        let saved = self.sub_code();
        let (cond, val_lv, inner_t) = match (&kind, &xt) {
            (TryKind::Opt, Ty::Opt(inner)) => {
                if let Some(lv) = self.ret_lv.clone() {
                    let z = self.zero(&rt);
                    self.emit_do(format!("{} = {};", lv, z));
                }
                (format!("!{}.some", o), format!("{}.v", o), (**inner).clone())
            }
            (TryKind::Res { lift }, Ty::Res(ok, err)) => {
                let et = (**err).clone();
                if let (Some(lv), Ty::Res(_, re)) = (self.ret_lv.clone(), &rt) {
                    let ev = V::R(format!("{}.u.err", o), 0);
                    let ev = match lift {
                        Some((adt, vi)) => {
                            let re2 = (**re).clone();
                            let _ = adt;
                            self.variant(&re2, *vi, vec![ev])
                        }
                        None => ev,
                    };
                    let es = self.val(&ev);
                    self.consumed(&ev);
                    let c = self.cty(&rt);
                    self.emit_do(format!("{} = ({}){{.tag = 1, .u.err = {}}};", lv, c, es));
                } else {
                    let d = self.l.drop_lv(&et, &format!("{}.u.err", o));
                    if let Some(d) = d {
                        self.emit_do(d);
                    }
                }
                (format!("{}.tag == 1", o), format!("{}.u.ok", o), (**ok).clone())
            }
            _ => ("0".into(), o.clone(), xt.clone()),
        };
        self.unwind(0);
        self.emit(St::Return(self.ret_lv.clone()));
        let inner = self.restore(saved);
        self.emit(St::If(cond, inner, vec![]));
        if matches!(inner_t, Ty::Unit | Ty::Never) {
            return V::U;
        }
        let n = self.tmp(&inner_t, val_lv);
        let id = self.reg_drop(&inner_t, &n);
        V::R(n, id)
    }

    // ------------------------------------------------------------------ calls

    fn call(&mut self, e: &Expr, callee: Option<&Expr>, recv: Option<&Expr>, args: &[Arg]) -> V {
        let t = self.ty(e);
        let Some(c) = self.info.calls.get(&e.id).cloned() else { return V::U };
        match c {
            Callee::Fn { fid, targs, .. } => {
                let targs: Vec<Ty> = targs.iter().map(|x| self.subst(x)).collect();
                self.call_fn(e, fid, targs, recv, args)
            }
            Callee::Trait { name } => {
                let r = recv.expect("trait call without receiver");
                let rt = self.ty(r);
                let Some((fid, targs)) = self.find_method(&rt, &name) else { panic!("internal: no method {} for {:?}", name, rt) };
                self.call_fn(e, fid, targs, recv, args)
            }
            Callee::Variant { ty, idx } => {
                let vt = self.subst(&ty);
                let vt = if vt.has_vars() || matches!(vt, Ty::Err) { t.clone() } else { vt };
                let sh = self.l.shape(&vt);
                let slots = match &sh {
                    Shape::Enum { variants, .. } => variants.get(idx).map(|v| v.1.clone()).unwrap_or_default(),
                    _ => vec![],
                };
                let mut done: Vec<(V, Ty)> = vec![];
                for (j, a) in args.iter().enumerate() {
                    let st = slots.get(j).map(|s| s.ty.clone()).unwrap_or(Ty::Unit);
                    let saved = self.sub_code();
                    let v = self.ex(&a.expr, &Mo::Own(st.clone()));
                    let code = self.restore(saved);
                    self.seq(&mut done, code);
                    done.push((v, st));
                }
                let mut vals = vec![];
                for (v, st) in done {
                    vals.push(self.freeze(v, &st));
                }
                self.variant(&vt, idx, vals)
            }
            Callee::Conv(to) => {
                let to = self.subst(&to);
                let a = &args[0].expr;
                let from = self.ty(a);
                let v = self.ex(a, &Mo::Ref);
                let s = self.val(&v);
                let r = self.convert(&s, &from, &to, e.span);
                let n = self.tmp(&to, r);
                V::R(n, 0)
            }
            Callee::Indirect => {
                let f = callee.expect("indirect call without callee");
                let ft = match self.ty(f) {
                    Ty::Fn(ft) => *ft,
                    _ => return V::U,
                };
                let fv = self.ex(f, &Mo::Ref);
                let fv = self.freeze(fv, &Ty::Fn(Box::new(ft.clone())));
                let fs = self.val(&fv);
                let params: Vec<(Mode, Ty)> = ft.params.iter().map(|(m, t)| ((*m).into(), t.clone())).collect();
                let (cargs, owned) = self.user_args(&params, None, args);
                let call = format!("{}({})", fs, cargs.join(", "));
                self.finish_call(call, &ft.ret, owned)
            }
            Callee::ToState => {
                let r = recv.expect("to_state without receiver");
                let rt = self.ty(r);
                let v = self.ex(r, &Mo::Ref);
                let x = self.val(&v);
                let x = self.tmp(&rt, x);
                let f = self.l.glue_name(G_SAVE, &rt);
                let out = self.tmp_owned(&Ty::Str, "(KStr){0}".into());
                let o = self.val(&out);
                self.emit(St::Do(format!("{}(&{}, &{});", f, o, x)));
                out
            }
            Callee::Restored => {
                let r = recv.expect("restored without receiver");
                let rt = self.ty(r);
                let v = self.ex(r, &Mo::Ref);
                let cur = self.val(&v);
                let cur = if self.is_copy(&rt) { cur } else { self.l.copy_lv(&rt, &cur) };
                let out = self.tmp_owned(&rt, cur);
                let o = self.val(&out);
                let tv = self.ex(&args[0].expr, &Mo::Ref);
                let text = self.val(&tv);
                let text = self.tmp(&Ty::Str, text);
                let f = self.l.glue_name(G_LOAD, &rt);
                self.emit(St::Do(format!("{{ KState ks = {{k_str_data(&{text}), k_str_data(&{text}) + {text}.n, 0}}; (void){f}(&ks, &{o}, false); }}")));
                out
            }
            Callee::Copy => {
                let r = recv.expect("copy without receiver");
                let rt = self.ty(r);
                match &rt {
                    Ty::Slice(et) => {
                        let v = self.ex(r, &Mo::Ref);
                        let s = self.val(&v);
                        let d = self.desc(et);
                        self.tmp_owned(&t, format!("k_slice_to_vec({}, {})", s, d))
                    }
                    _ if !self.is_place(r) && !self.is_projection(r) => self.ex(r, &Mo::Own(rt.clone())),
                    _ => {
                        let pl = self.read_lv(r);
                        if self.is_copy(&rt) {
                            let n = self.tmp(&rt, pl);
                            V::R(n, 0)
                        } else {
                            let c = self.l.copy_lv(&rt, &pl);
                            self.tmp_owned(&rt, c)
                        }
                    }
                }
            }
            Callee::Num(op) => {
                let r = recv.expect("numeric method without receiver");
                let rt = self.ty(r);
                let mut done: Vec<(V, Ty)> = vec![];
                let v = self.ex(r, &Mo::Ref);
                done.push((v, rt.clone()));
                let arg = if let Some(a) = args.first() {
                    let at = if op == "pow" { I64 } else { rt.clone() };
                    let saved = self.sub_code();
                    let v = self.ex(&a.expr, &Mo::Own(at.clone()));
                    let code = self.restore(saved);
                    self.seq(&mut done, code);
                    Some(self.val(&v))
                } else {
                    None
                };
                let x = self.val(&done[0].0);
                let loc = self.loc(e.span);
                let r = match (op, &rt) {
                    ("abs", Ty::Int(k)) => format!("k_abs_{}({}, {})", k.name(), x, loc),
                    ("abs", _) => format!("fabs({})", x),
                    ("min", _) => format!("({0} < {1} ? {0} : {1})", x, arg.unwrap_or_default()),
                    ("max", _) => format!("({0} > {1} ? {0} : {1})", x, arg.unwrap_or_default()),
                    ("pow", Ty::Int(k)) => format!("k_pow_{}({}, {}, {})", k.name(), x, arg.unwrap_or_default(), loc),
                    ("wrap_add" | "wrap_sub" | "wrap_mul", _) => {
                        let c = self.l.cty(&rt);
                        let o = match op {
                            "wrap_add" => "+",
                            "wrap_sub" => "-",
                            _ => "*",
                        };
                        format!("(({c})((uint64_t)({x}) {o} (uint64_t)({y})))", c = c, x = x, o = o, y = arg.unwrap_or_default())
                    }
                    _ => format!("pow({}, (double){})", x, arg.unwrap_or_default()),
                };
                let n = self.tmp(&rt, r);
                V::R(n, 0)
            }
        }
    }

    /// Finds the method `name` for a concrete receiver type (trait calls in generic code).
    fn find_method(&self, rt: &Ty, name: &str) -> Option<(FnId, Vec<Ty>)> {
        let key = rt.key()?;
        for fid in self.p.methods_for(key, name) {
            let fd = self.p.func(*fid);
            if fd.self_mode.is_none() {
                continue;
            }
            let (_, oty) = fd.owner.clone()?;
            let mut m = HashMap::default();
            if match_ty(&oty, rt, &mut m) {
                let targs = fd.tparams.iter().map(|p| m.get(p).cloned().unwrap_or(Ty::Unit)).collect();
                return Some((*fid, targs));
            }
        }
        None
    }

    fn convert(&mut self, s: &str, from: &Ty, to: &Ty, sp: Span) -> String {
        let loc = self.loc(sp);
        match (from, to) {
            (Ty::Int(a), Ty::Int(b)) => {
                if a == b || (IntK::min(*b) <= IntK::min(*a) && IntK::max(*b) >= IntK::max(*a)) {
                    format!("(({}){})", b.c(), s)
                } else {
                    format!("(({})k_conv_chk((__int128){}, (__int128){}, (__int128){}, {}))", b.c(), s, int_min_c(*b), int_max_c(*b), loc)
                }
            }
            (Ty::Float(_), Ty::Int(b)) => {
                let (lo, hi) = float_bounds(*b);
                format!("(({})k_f2i_chk((double){}, {}, {}, {}))", b.c(), s, lo, hi, loc)
            }
            (_, Ty::Float(FloatK::F32)) => format!("((float){})", s),
            (_, Ty::Float(FloatK::F64)) => format!("((double){})", s),
            (_, t) => {
                let c = self.cty(t);
                format!("(({}){})", c, s)
            }
        }
    }

    fn finish_call(&mut self, call: String, ret: &Ty, owned: Vec<u32>) -> V {
        let v = match ret {
            Ty::Unit | Ty::Never => {
                self.emit_do(format!("{};", call));
                V::U
            }
            t => {
                if self.l.needs_drop(t) {
                    self.tmp_owned(t, call)
                } else {
                    let n = self.tmp(t, call);
                    V::R(n, 0)
                }
            }
        };
        for id in owned {
            self.take(id);
        }
        v
    }

    /// Arguments in the user calling convention. Returns the C arguments and the owned
    /// temporaries that the call consumes.
    fn user_args(&mut self, params: &[(Mode, Ty)], recv: Option<&Expr>, args: &[Arg]) -> (Vec<String>, Vec<u32>) {
        let mut exprs: Vec<&Expr> = vec![];
        if let Some(r) = recv {
            exprs.push(r);
        }
        for a in args {
            exprs.push(&a.expr);
        }
        let mut done: Vec<(V, Ty)> = vec![];
        let mut pin: Vec<bool> = vec![];
        let mut kinds: Vec<(Mode, Ty)> = vec![];
        for (i, x) in exprs.iter().enumerate() {
            let (m, pt) = params.get(i).cloned().unwrap_or((Mode::Read, Ty::Unit));
            let saved = self.sub_code();
            let v = self.arg_value(x, m, &pt, false);
            let code = self.restore(saved);
            self.seq_pin(&mut done, &pin, code);
            done.push((v, pt.clone()));
            pin.push(m == Mode::Mut);
            kinds.push((m, pt));
        }
        let mut out = vec![];
        let mut owned = vec![];
        for (i, (v, _)) in done.iter().enumerate() {
            let (m, pt) = &kinds[i];
            let s = self.val(v);
            let by_ptr = self.l.by_ptr(*m, pt);
            if by_ptr {
                out.push(format!("&{}", s));
            } else {
                out.push(if matches!(v, V::U) { self.zero(pt) } else { s });
            }
            if *m == Mode::Own {
                if let V::R(_, id) = v {
                    owned.push(*id);
                }
            }
        }
        (out, owned)
    }

    /// Evaluates one argument for a parameter of mode `m` and type `pt`. For pointer-passed
    /// parameters the result is an lvalue; otherwise a value. `rt`: runtime ABI.
    fn arg_value(&mut self, x: &Expr, m: Mode, pt: &Ty, rt: bool) -> V {
        let xt = self.ty(x);
        match m {
            Mode::Own => self.ex(x, &Mo::Own(pt.clone())),
            Mode::Mut => {
                if let Ty::Slice(et) = pt {
                    return self.slice_arg(x, &xt, et, true);
                }
                if self.is_place(x) || self.is_projection(x) {
                    V::P(self.write_lv(x))
                } else {
                    // not a place (E215): use a temporary
                    let v = self.ex(x, &Mo::Own(pt.clone()));
                    let s = self.val(&v);
                    let n = self.tmp(pt, s);
                    self.consumed(&v);
                    let id = self.reg_drop(pt, &n);
                    V::R(n, id)
                }
            }
            Mode::Read => {
                if let Ty::Slice(et) = pt {
                    return self.slice_arg(x, &xt, et, false);
                }
                if self.is_copy(pt) {
                    let v = self.ex(x, &Mo::Own(pt.clone()));
                    return v;
                }
                let v = self.ex(x, &Mo::Ref);
                if xt == *pt || matches!(xt, Ty::Never | Ty::Err) {
                    if rt {
                        return v;
                    }
                    // an lvalue is needed for pointer passing
                    return match v {
                        V::R(s, id) if !is_c_var(&s) => {
                            let n = self.tmp(pt, s);
                            V::R(n, id)
                        }
                        v => v,
                    };
                }
                // borrowed coercion (T -> ?T, T -> T !E): wrap the bits without ownership
                let s = self.val(&v);
                let c = self.cty(pt);
                let w = match pt {
                    Ty::Opt(_) => format!("(({}){{.some = true, .v = {}}})", c, s),
                    Ty::Res(..) => format!("(({}){{.tag = 0, .u.ok = {}}})", c, s),
                    _ => s,
                };
                let n = self.tmp(pt, w);
                V::R(n, 0)
            }
        }
    }

    /// A `[]T` argument from a Vec, a slice or a range index.
    fn slice_arg(&mut self, x: &Expr, xt: &Ty, et: &Ty, mutable: bool) -> V {
        let c = self.cty(et);
        let loc = self.loc(x.span);
        if let ExprKind::Index(b, r) = &x.kind {
            if let ExprKind::Range(lo, hi) = &r.kind {
                let bt = self.ty(b);
                let lo_s = match lo {
                    Some(l) => self.index_val(l),
                    None => "0".into(),
                };
                let base = if mutable && matches!(bt, Ty::Vec(_)) { self.write_lv(b) } else { self.read_lv(b) };
                let hi_s = match hi {
                    Some(h) => self.index_val(h),
                    None => {
                        let len = if matches!(bt, Ty::Vec(_)) { format!("k_vec_len({})", base) } else { format!("{}.n", base) };
                        self.tmp(&I64, len)
                    }
                };
                let s = match (&bt, mutable) {
                    (Ty::Vec(_), true) => {
                        let d = self.desc(et);
                        format!("k_vec_slice_mut(&{}, {}, {}, {}, {})", base, lo_s, hi_s, d, loc)
                    }
                    (Ty::Vec(_), false) => format!("k_vec_slice({}, {}, {}, sizeof({}), {})", base, lo_s, hi_s, c, loc),
                    _ => format!("k_slice_range({}, {}, {}, sizeof({}), {})", base, lo_s, hi_s, c, loc),
                };
                let n = self.tmp(&Ty::Slice(Box::new(et.clone())), s);
                return V::R(n, 0);
            }
        }
        match xt {
            Ty::Vec(_) => {
                if mutable {
                    let w = self.write_lv(x);
                    let d = self.desc(et);
                    let n = self.tmp(&Ty::Slice(Box::new(et.clone())), format!("k_vec_as_slice_mut(&{}, {})", w, d));
                    V::R(n, 0)
                } else {
                    let v = self.ex(x, &Mo::Ref);
                    let s = self.val(&v);
                    V::R(format!("k_vec_as_slice({})", s), 0)
                }
            }
            _ => self.ex(x, &Mo::Ref),
        }
    }

    fn call_fn(&mut self, e: &Expr, fid: FnId, targs: Vec<Ty>, recv: Option<&Expr>, args: &[Arg]) -> V {
        let fd = self.p.func(fid);
        let recv = if fd.self_mode.is_some() { recv } else { None };
        if fd.is_std && fd.module == PRELUDE && fd.owner.is_none() && targs == [Ty::Str] && matches!(fd.name.as_str(), "print" | "log") {
            let stream = if fd.name == "log" { 2 } else { 1 };
            let v = self.ex(&args[0].expr, &Mo::Ref);
            self.emit_do(format!("k_print_str({}, {});", stream, self.val(&v)));
            return V::U;
        }
        if fd.is_std && fd.owner_name.as_deref() == Some("Slice") && fd.name == "len" {
            if let Some((src, part)) = recv.and_then(|r| self.str_parts(r)) {
                let v = self.ex(src, &Mo::Ref);
                let s = self.val(&v);
                let count = if part == "byte" { format!("({}).n", s) } else { format!("k_count_{}s({})", part, s) };
                return V::R(self.tmp(&I64, count), 0);
            }
        }
        let mut params: Vec<(Mode, Ty)> = vec![];
        let mut decl: Vec<Ty> = vec![];
        if let (Some(m), Some((_, oty))) = (fd.self_mode, &fd.owner) {
            params.push((m, subst_list(oty, &fd.tparams, &targs)));
            decl.push(oty.clone());
        }
        for pd in &fd.params {
            params.push((pd.mode, subst_list(&pd.ty, &fd.tparams, &targs)));
            decl.push(pd.ty.clone());
        }
        let ret = subst_list(&fd.full_ret(), &fd.tparams, &targs);
        if fd.is_std && fd.owner_name.as_deref() == Some("Slice") && fd.name == "sort" && targs == [I64] {
            let (cargs, owned) = self.user_args(&params, recv, args);
            return self.finish_call(format!("k_sort_i64({})", cargs[0]), &ret, owned);
        }
        let name = self.l.inst(fid, targs.clone());
        let loc = self.loc(e.span);
        match fd.abi.as_deref() {
            Some("rt") => self.call_rt(fd, &name, &params, &decl, &targs, recv, args, &ret, &loc),
            Some(_) => self.call_c(&name, &params, args, &ret),
            None => {
                let (mut cargs, owned) = self.user_args(&params, recv, args);
                if fd.is_std {
                    cargs.push(loc);
                }
                let call = format!("{}({})", name, cargs.join(", "));
                self.finish_call(call, &ret, owned)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn call_rt(&mut self, fd: &FnDef, name: &str, params: &[(Mode, Ty)], decl: &[Ty], targs: &[Ty], recv: Option<&Expr>, args: &[Arg], ret: &Ty, loc: &str) -> V {
        let mut exprs: Vec<&Expr> = vec![];
        if let Some(r) = recv {
            exprs.push(r);
        }
        for a in args {
            exprs.push(&a.expr);
        }
        let mut pin: Vec<bool> = vec![];
        let mut done: Vec<(V, Ty)> = vec![];
        for (i, x) in exprs.iter().enumerate() {
            let (m, pt) = params.get(i).cloned().unwrap_or((Mode::Read, Ty::Unit));
            let saved = self.sub_code();
            let v = self.arg_value(x, m, &pt, true);
            let code = self.restore(saved);
            self.seq_pin(&mut done, &pin, code);
            done.push((v, pt));
            pin.push(m == Mode::Mut);
        }
        let mut cargs = vec![];
        let mut owned = vec![];
        for (i, (v, pt)) in done.iter().enumerate() {
            let (m, _) = params[i];
            let erased = layout_erased(&decl[i]);
            let s = self.val(v);
            let slice = matches!(pt, Ty::Slice(_));
            let a = match m {
                Mode::Read if erased => {
                    let lv = match v {
                        V::P(p) => p.clone(),
                        _ => {
                            if is_c_var(&s) {
                                s.clone()
                            } else {
                                self.tmp(pt, s.clone())
                            }
                        }
                    };
                    format!("&{}", lv)
                }
                Mode::Read => s,
                Mode::Mut if slice => s,
                Mode::Mut => format!("&{}", s),
                Mode::Own if erased => {
                    let n = if is_c_var(&s) && !matches!(v, V::P(_)) { s.clone() } else { self.tmp(pt, s.clone()) };
                    format!("&{}", n)
                }
                Mode::Own => s,
            };
            cargs.push(a);
            if m == Mode::Own {
                if let V::R(_, id) = v {
                    owned.push(*id);
                }
            }
        }
        for t in targs {
            cargs.push(self.desc(t));
        }
        cargs.push(loc.to_string());
        let ret_erased = layout_erased(&fd.full_ret());
        if ret_erased && matches!(ret, Ty::Unit | Ty::Never) {
            // the ABI follows the declaration: the out pointer is passed even for a unit result
            let n = self.fresh("t");
            self.decl("KUnit", &n, "0".into());
            let mut all = vec![format!("&{}", n)];
            all.extend(cargs);
            self.emit_do(format!("{}({});", name, all.join(", ")));
            for id in owned {
                self.take(id);
            }
            return V::U;
        }
        if ret_erased {
            let z = self.zero(ret);
            let n = self.tmp(ret, z);
            let mut all = vec![format!("&{}", n)];
            all.extend(cargs);
            self.emit_do(format!("{}({});", name, all.join(", ")));
            for id in owned {
                self.take(id);
            }
            let id = self.reg_drop(ret, &n);
            return V::R(n, id);
        }
        let call = format!("{}({})", name, cargs.join(", "));
        self.finish_call(call, ret, owned)
    }

    fn call_c(&mut self, name: &str, params: &[(Mode, Ty)], args: &[Arg], ret: &Ty) -> V {
        let mut done: Vec<(V, Ty)> = vec![];
        for (i, a) in args.iter().enumerate() {
            let (pm, pt) = params.get(i).cloned().unwrap_or((Mode::Read, Ty::Unit));
            let saved = self.sub_code();
            let v = match &pt {
                // Vec or slice -> a view of its elements; `mut` makes the buffer unique first
                Ty::Slice(e) => {
                    let xt = self.ty(&a.expr);
                    self.slice_arg(&a.expr, &xt, e, pm == Mode::Mut)
                }
                _ => self.ex(&a.expr, &Mo::Ref),
            };
            let code = self.restore(saved);
            self.seq(&mut done, code);
            done.push((v, pt));
        }
        let mut cargs = vec![];
        let mut frees = vec![];
        for (v, pt) in &done {
            let s = self.val(v);
            if *pt == Ty::Str {
                let n = self.fresh("cs");
                self.decl("char*", &n, format!("k_cstr({})", s));
                frees.push(format!("free({});", n));
                cargs.push(n);
            } else if let Ty::Slice(e) = pt {
                let c = self.cty(e);
                cargs.push(format!("({} *)({}).p", c, s));
            } else {
                cargs.push(s);
            }
        }
        let call = format!("{}({})", name, cargs.join(", "));
        let v = match ret {
            Ty::Unit | Ty::Never => {
                self.emit_do(format!("{};", call));
                V::U
            }
            Ty::Str => {
                let n = self.tmp(&Ty::Str, format!("k_str_from_c0({})", call));
                let id = self.reg_drop(&Ty::Str, &n);
                V::R(n, id)
            }
            Ty::Opt(_) => {
                // ?Str: NULL is None, anything else a copy
                let cp = self.fresh("cr");
                self.decl("const char*", &cp, call);
                let oc = self.cty(ret);
                let n = self.tmp(ret, format!("({}){{.some = {} != NULL, .v = {} ? k_str_from_c({}) : (KStr){{0}}}}", oc, cp, cp, cp));
                let id = self.reg_drop(ret, &n);
                V::R(n, id)
            }
            t => {
                let n = self.tmp(t, call);
                V::R(n, 0)
            }
        };
        for f in frees {
            self.emit_do(f);
        }
        v
    }

    // ------------------------------------------------------------------ spawn

    fn spawn(&mut self, x: &Expr) -> V {
        let (recv, args): (Option<&Expr>, &[Arg]) = match &x.kind {
            ExprKind::Call { args, .. } => (None, args),
            ExprKind::MethodCall { recv, args, .. } => (Some(&**recv), args),
            _ => return V::U,
        };
        let Some(Callee::Fn { fid, targs, .. }) = self.info.calls.get(&x.id).cloned() else { return V::U };
        let targs: Vec<Ty> = targs.iter().map(|t| self.subst(t)).collect();
        let fd = self.p.func(fid).clone();
        let recv = if fd.self_mode.is_some() { recv } else { None };
        let mut params: Vec<(Mode, Ty)> = vec![];
        if let (Some(m), Some((_, oty))) = (fd.self_mode, &fd.owner) {
            params.push((m, subst_list(oty, &fd.tparams, &targs)));
        }
        for pd in &fd.params {
            params.push((pd.mode, subst_list(&pd.ty, &fd.tparams, &targs)));
        }
        let ret = subst_list(&fd.full_ret(), &fd.tparams, &targs);
        let fname = self.l.inst(fid, targs);
        let k = self.l.nspawn;
        self.l.nspawn += 1;
        let sname = format!("KSp{}", k);
        // argument values (all owned)
        let mut exprs: Vec<&Expr> = vec![];
        if let Some(r) = recv {
            exprs.push(r);
        }
        for a in args {
            exprs.push(&a.expr);
        }
        let mut done: Vec<(V, Ty)> = vec![];
        for (i, xe) in exprs.iter().enumerate() {
            let pt = params.get(i).map(|p| p.1.clone()).unwrap_or(Ty::Unit);
            let saved = self.sub_code();
            let v = self.ex(xe, &Mo::Own(pt.clone()));
            let code = self.restore(saved);
            self.seq(&mut done, code);
            done.push((v, pt));
        }
        let mut fields = String::new();
        for (i, (_, pt)) in done.iter().enumerate() {
            let c = self.cty(pt);
            fields.push_str(&format!(" {} a{};", c, i));
        }
        if done.is_empty() {
            fields.push_str(" KUnit a_;");
        }
        self.l.extra.push(format!("struct {} {{{} }};", sname, fields));
        let sa = self.fresh("sa");
        self.decl(&format!("struct {}*", sname), &sa, format!("k_alloc(sizeof(struct {}))", sname));
        for (i, (v, pt)) in done.iter().enumerate() {
            let s = if matches!(v, V::U) { self.zero(pt) } else { self.val(v) };
            self.emit_do(format!("{}->a{} = {};", sa, i, s));
        }
        for (v, _) in &done {
            self.consumed(v);
        }
        let rd = self.desc(&ret);
        let tt = Ty::Task(Box::new(ret.clone()));
        let task = self.tmp_owned(&tt, format!("k_spawn(ksp_{}, {}, {})", k, sa, rd));
        // trampoline
        let mut body = vec![St::Decl { ty: format!("struct {}*", sname), name: "a".into(), init: format!("(struct {} *)arg", sname) }];
        let mut cargs = vec![];
        let mut drops = vec![];
        for (i, (m, pt)) in params.iter().enumerate() {
            let f = format!("a->a{}", i);
            if self.l.by_ptr(*m, pt) {
                cargs.push(format!("&{}", f));
            } else {
                cargs.push(f.clone());
            }
            if *m != Mode::Own {
                if let Some(d) = self.l.drop_lv(pt, &f) {
                    drops.push(St::Do(d));
                }
            }
        }
        if fd.is_std {
            cargs.push(self.loc(x.span).replace("_loc", "\"<spawn>\""));
        }
        let call = format!("{}({})", fname, cargs.join(", "));
        let rc = self.l.ret_cty(&ret);
        if rc == "void" {
            body.push(St::Do(format!("{};", call)));
        } else {
            body.push(St::Do(format!("*({} *)out = {};", rc, call)));
        }
        body.push(St::Do("(void)out;".into()));
        body.extend(drops);
        body.push(St::Do("free(a);".into()));
        let pos = self.l.fn_pos(None);
        self.l.fns.push(Func { name: format!("ksp_{}", k), ret: "void".into(), params: vec![("void*".into(), "arg".into()), ("void*".into(), "out".into())], body, noreturn: false, origin: format!("spawn {}", fd.qual_name()), module: fd.module.clone(), pos });
        task
    }

    // ------------------------------------------------------------------ views

    fn view_into(&mut self, mutable: bool, bind: &Binder, src: &Expr, body: &Block, dest: &Dest) {
        let kind = self.info.views.get(&bind.id).copied().unwrap_or(ViewKind::Place);
        let bt = self.local_ty(bind.id);
        let saved = self.sub_code();
        self.push_scope(SK::Block);
        let loc = self.loc(src.span);
        match kind {
            ViewKind::Lock => {
                let v = self.ex(src, &Mo::Ref);
                let s = self.val(&v);
                let d = self.desc(&bt);
                let lk = self.fresh("lk");
                self.decl("KLock", &lk, format!("k_lock_copy({})", s));
                let c = self.cty(&bt);
                let n = self.fresh(&format!("{}_", bind.name.name));
                self.decl(&format!("{}*", c), &n, format!("({} *)k_lock_acquire({}, {})", c, lk, loc));
                self.reg(format!("k_lock_release({}); k_lock_drop({}, {});", lk, lk, d));
                self.locals.insert(bind.id, Local { c: n, ptr: true });
            }
            ViewKind::Slice { .. } => {
                let et = match &bt {
                    Ty::Slice(e) => (**e).clone(),
                    _ => Ty::Unit,
                };
                let st = self.ty(src);
                let v = self.slice_arg(src, &st, &et, mutable);
                let s = self.val(&v);
                let n = self.fresh(&format!("{}_", bind.name.name));
                self.decl("KSlice", &n, s);
                self.locals.insert(bind.id, Local { c: n, ptr: false });
            }
            ViewKind::Place => {
                let n = self.fresh(&format!("{}_", bind.name.name));
                let c = self.cty(&bt);
                if self.is_place(src) || self.is_projection(src) {
                    let pl = if mutable { self.write_lv(src) } else { self.read_lv(src) };
                    if !mutable && self.is_copy(&bt) {
                        self.decl(&c, &n, pl);
                        self.locals.insert(bind.id, Local { c: n, ptr: false });
                    } else {
                        self.decl(&format!("{}*", c), &n, format!("&{}", pl));
                        self.locals.insert(bind.id, Local { c: n, ptr: true });
                    }
                } else {
                    let v = self.ex(src, &Mo::Own(bt.clone()));
                    let s = self.val(&v);
                    self.consumed(&v);
                    self.decl(&c, &n, s);
                    self.reg_drop(&bt, &n);
                    self.locals.insert(bind.id, Local { c: n, ptr: false });
                }
            }
        }
        self.block_body(body, dest);
        self.pop_scope();
        let inner = self.restore(saved);
        self.emit(St::Block(inner));
    }

    // ------------------------------------------------------------------ match

    fn match_into(&mut self, own: bool, mutable: bool, scrut: &Expr, arms: &[Arm], dest: &Dest) {
        let st = self.ty(scrut);
        let saved = self.sub_code();
        self.push_scope(SK::Block);
        // binding mode: 0 read, 1 mut, 2 owned
        let has_guard = arms.iter().any(|a| a.guard.is_some());
        let (place, mode): (String, u8) = if own || (!self.is_place(scrut) && !self.is_projection(scrut)) || (!self.is_place(scrut) && mutable) {
            if self.is_place(scrut) && own {
                (self.write_lv(scrut), 2)
            } else {
                let v = self.ex(scrut, &Mo::Own(st.clone()));
                let s = if matches!(v, V::U) { self.zero(&st) } else { self.val(&v) };
                self.consumed(&v);
                let n = self.tmp(&st, s);
                self.reg_drop(&st, &n);
                (n, 2)
            }
        } else if mutable {
            let w = self.write_lv(scrut);
            let c = self.cty(&st);
            let n = self.fresh("sp");
            self.decl(&format!("{}*", c), &n, format!("&{}", w));
            (format!("(*{})", n), 1)
        } else {
            let r = self.read_lv(scrut);
            if has_guard || self.is_copy(&st) {
                (r, 0)
            } else {
                let c = self.cty(&st);
                let n = self.fresh("sp");
                self.decl(&format!("{}*", c), &n, format!("&{}", r));
                (format!("(*{})", n), 0)
            }
        };
        let flag = self.fresh("m");
        self.decl("bool", &flag, "false".into());
        for arm in arms {
            let alts: Vec<&Pat> = if pat_has_binds(&arm.pat) { flatten_or(&arm.pat) } else { vec![&arm.pat] };
            for alt in alts {
                let cond = self.pat_cond(alt, &place, &st, mode == 1);
                let saved2 = self.sub_code();
                self.push_scope(SK::Block);
                let mut binds = vec![];
                self.pat_binds(alt, &place, &st, mode == 1, &mut binds);
                // guards see the bindings by reference; owned bindings move after the guard
                let guard_code = if let Some(g) = &arm.guard {
                    for (id, lv, t) in &binds {
                        let name = self.binder_name(*id);
                        if self.is_copy(t) && mode != 1 {
                            self.bind(*id, &name, t, lv.clone(), false, false);
                        } else {
                            self.bind(*id, &name, t, format!("&{}", lv), true, false);
                        }
                    }
                    let gb = self.cond_bool(g);
                    Some(gb)
                } else {
                    None
                };
                let saved3 = self.sub_code();
                self.emit_do(format!("{} = true;", flag));
                for (id, lv, t) in &binds {
                    let name = self.binder_name(*id);
                    match mode {
                        2 => {
                            if self.is_copy(t) {
                                self.bind(*id, &name, t, lv.clone(), false, false);
                            } else if let Some(bx) = lv.strip_prefix("@box:") {
                                // payload in a recursive-field box
                                let c = self.cty(t);
                                let d = self.desc(t);
                                let n = self.fresh(&format!("{}_", name));
                                self.decl(&c, &n, "{0}".into());
                                self.emit_do(format!("k_box_take(&{}, &{}, {});", bx, n, d));
                                self.locals.insert(*id, Local { c: n.clone(), ptr: false });
                                self.reg_drop(t, &n);
                            } else {
                                let c = self.cty(t);
                                let n = self.fresh(&format!("{}_", name));
                                self.decl(&c, &n, lv.clone());
                                let z = self.zero(t);
                                if self.l.needs_drop(t) {
                                    self.emit_do(format!("{} = {};", lv, z));
                                }
                                self.locals.insert(*id, Local { c: n.clone(), ptr: false });
                                self.reg_drop(t, &n);
                            }
                        }
                        1 => {
                            let lv = lv.strip_prefix("@box:").map(|b| {
                                let c = self.cty(t);
                                let d = self.desc(t);
                                format!("(*({} *)k_box_mut(&{}, {}))", c, b, d)
                            });
                            let lv = lv.unwrap_or_else(|| binds.iter().find(|b| b.0 == *id).unwrap().1.clone());
                            self.bind(*id, &name, t, format!("&{}", lv), true, false);
                        }
                        _ => {
                            let lv = match lv.strip_prefix("@box:") {
                                Some(b) => {
                                    let c = self.cty(t);
                                    format!("(*({} *)k_box_get({}, \"\"))", c, b)
                                }
                                None => lv.clone(),
                            };
                            if self.is_copy(t) {
                                self.bind(*id, &name, t, lv, false, false);
                            } else {
                                self.bind(*id, &name, t, format!("&{}", lv), true, false);
                            }
                        }
                    }
                }
                self.into_dest(&arm.body, dest);
                let body = self.restore(saved3);
                match guard_code {
                    Some(g) => self.emit(St::If(g, body, vec![])),
                    None => self.code.extend(body),
                }
                self.pop_scope();
                let arm_code = self.restore(saved2);
                let full = if cond == "1" { format!("!{}", flag) } else { format!("!{} && {}", flag, cond) };
                self.emit(St::If(full, arm_code, vec![]));
            }
        }
        self.pop_scope();
        let inner = self.restore(saved);
        self.emit(St::Block(inner));
    }

    fn binder_name(&self, id: NodeId) -> String {
        let _ = id;
        "b".into()
    }

    /// C condition testing pattern `p` against the value at `lv`.
    #[allow(clippy::only_used_in_recursion)] // `write` is kept for symmetry with pat_bind
    fn pat_cond(&mut self, p: &Pat, lv: &str, t: &Ty, write: bool) -> String {
        match &p.kind {
            PatKind::Wild | PatKind::Bind(_) => "1".into(),
            PatKind::Int(n) => {
                let lit = match t {
                    Ty::Int(k) if *n < 0 => {
                        if *n == IntK::min(*k) && *k == IntK::I64 {
                            "INT64_MIN".to_string()
                        } else {
                            format!("(({}){})", k.c(), n)
                        }
                    }
                    Ty::Int(IntK::U64) => format!("UINT64_C({})", n),
                    Ty::Int(IntK::I64) => format!("INT64_C({})", n),
                    Ty::Int(k) => format!("(({}){})", k.c(), n),
                    _ => n.to_string(),
                };
                format!("({} == {})", lv, lit)
            }
            PatKind::Byte(b) => format!("({} == {})", lv, b),
            PatKind::Bool(b) => {
                if *b {
                    format!("({})", lv)
                } else {
                    format!("(!{})", lv)
                }
            }
            PatKind::Str(s) => format!("k_str_eq_lit({}, {}, {})", lv, c_str_lit(s.as_bytes()), s.len()),
            PatKind::Or(alts) => {
                let cs: Vec<String> = alts.iter().map(|a| self.pat_cond(a, lv, t, write)).collect();
                format!("({})", cs.join(" || "))
            }
            PatKind::Variant { args, .. } => {
                let idx = self.info.pat_variant.get(&p.id).copied().unwrap_or(0);
                let sh = self.l.shape(t);
                let Shape::Enum { tag, variants } = sh else { return "1".into() };
                let mut parts = vec![if tag == "some" { if idx == 1 { format!("{}.some", lv) } else { format!("!{}.some", lv) } } else { format!("{}.tag == {}", lv, idx) }];
                let slots = variants.get(idx).map(|v| v.1.clone()).unwrap_or_default();
                for (j, a) in args.iter().enumerate() {
                    let Some(s) = slots.get(j) else { continue };
                    if matches!(a.kind, PatKind::Wild | PatKind::Bind(_)) {
                        continue;
                    }
                    let sub = if s.boxed {
                        let c = self.cty(&s.ty);
                        format!("(*({} *)k_box_get({}.{}, \"\"))", c, lv, s.path)
                    } else {
                        format!("{}.{}", lv, s.path)
                    };
                    parts.push(self.pat_cond(a, &sub, &s.ty, write));
                }
                format!("({})", parts.join(" && "))
            }
        }
    }

    /// Bindings of a pattern: (binder id, lvalue, type). Bindings inside a recursive-field box
    /// directly are reported as `@box:<lvalue of the KBox*>`.
    fn pat_binds(&mut self, p: &Pat, lv: &str, t: &Ty, write: bool, out: &mut Vec<(NodeId, String, Ty)>) {
        match &p.kind {
            PatKind::Bind(_) => out.push((p.id, lv.to_string(), t.clone())),
            PatKind::Or(alts) => {
                if let Some(a) = alts.first() {
                    self.pat_binds(a, lv, t, write, out)
                }
            }
            PatKind::Variant { args, .. } => {
                let idx = self.info.pat_variant.get(&p.id).copied().unwrap_or(0);
                let sh = self.l.shape(t);
                let Shape::Enum { variants, .. } = sh else { return };
                let slots = variants.get(idx).map(|v| v.1.clone()).unwrap_or_default();
                for (j, a) in args.iter().enumerate() {
                    let Some(s) = slots.get(j) else { continue };
                    if s.boxed {
                        if let PatKind::Bind(_) = a.kind {
                            out.push((a.id, format!("@box:{}.{}", lv, s.path), s.ty.clone()));
                            continue;
                        }
                        let c = self.cty(&s.ty);
                        let sub = if write {
                            let d = self.desc(&s.ty);
                            format!("(*({} *)k_box_mut(&{}.{}, {}))", c, lv, s.path, d)
                        } else {
                            format!("(*({} *)k_box_get({}.{}, \"\"))", c, lv, s.path)
                        };
                        self.pat_binds(a, &sub, &s.ty, write, out);
                    } else {
                        self.pat_binds(a, &format!("{}.{}", lv, s.path), &s.ty, write, out);
                    }
                }
            }
            _ => {}
        }
    }
}

// ============================================================================ helpers

fn float_lit(f: f64, t: &Ty) -> String {
    let mut s = format!("{:?}", f);
    if !s.contains(['.', 'e', 'E', 'n', 'i']) {
        s.push_str(".0");
    }
    if s == "inf" {
        s = "INFINITY".into();
    } else if s == "-inf" {
        s = "(-INFINITY)".into();
    } else if s == "NaN" {
        s = "NAN".into();
    }
    match t {
        Ty::Float(FloatK::F32) => format!("{}f", s),
        _ => format!("({})", s),
    }
}

fn int_min_c(k: IntK) -> &'static str {
    match k {
        IntK::I8 => "INT8_MIN",
        IntK::I16 => "INT16_MIN",
        IntK::I32 => "INT32_MIN",
        IntK::I64 => "INT64_MIN",
        _ => "0",
    }
}

fn int_max_c(k: IntK) -> &'static str {
    match k {
        IntK::I8 => "INT8_MAX",
        IntK::I16 => "INT16_MAX",
        IntK::I32 => "INT32_MAX",
        IntK::I64 => "INT64_MAX",
        IntK::U8 => "UINT8_MAX",
        IntK::U16 => "UINT16_MAX",
        IntK::U32 => "UINT32_MAX",
        IntK::U64 => "UINT64_MAX",
    }
}

/// Inclusive bounds a float must lie in to convert to `k`, as C double literals.
fn float_bounds(k: IntK) -> (String, String) {
    match k {
        IntK::I64 => ("-9223372036854775808.0".into(), "9223372036854774784.0".into()),
        IntK::U64 => ("0.0".into(), "18446744073709549568.0".into()),
        k => (format!("{}.0", k.min()), format!("{}.0", k.max())),
    }
}

fn is_none_path(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Ident(n) => n == "None",
        ExprKind::TypePath { name, variant, .. } => (variant.is_none() && name.name == "None") || variant.as_ref().is_some_and(|v| v.name == "None"),
        _ => false,
    }
}

fn pat_has_binds(p: &Pat) -> bool {
    match &p.kind {
        PatKind::Bind(_) => true,
        PatKind::Or(a) => a.iter().any(pat_has_binds),
        PatKind::Variant { args, .. } => args.iter().any(pat_has_binds),
        _ => false,
    }
}

/// Top-level alternatives of an or-pattern (nested or-patterns with bindings use their first
/// alternative's layout, which typeck guarantees is the same).
fn flatten_or(p: &Pat) -> Vec<&Pat> {
    match &p.kind {
        PatKind::Or(a) => a.iter().flat_map(flatten_or).collect(),
        _ => vec![p],
    }
}

/// Does a declared (generic) parameter type's layout depend on a type parameter?
fn layout_erased(t: &Ty) -> bool {
    match t {
        Ty::Param(_) => true,
        Ty::Opt(_) | Ty::Res(..) | Ty::Adt(..) => t.has_params(),
        _ => false,
    }
}

/// Matches a method owner pattern against a concrete type, binding type parameters.
fn match_ty(pat: &Ty, t: &Ty, m: &mut HashMap<ParamId, Ty>) -> bool {
    match (pat, t) {
        (Ty::Param(p), t) => {
            if let Some(x) = m.get(p) {
                return x == t;
            }
            m.insert(*p, t.clone());
            true
        }
        (Ty::Adt(a, xs), Ty::Adt(b, ys)) => a == b && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| match_ty(x, y, m)),
        (Ty::Vec(a), Ty::Vec(b)) | (Ty::Set(a), Ty::Set(b)) | (Ty::Opt(a), Ty::Opt(b)) | (Ty::Slice(a), Ty::Slice(b)) | (Ty::Lock(a), Ty::Lock(b)) | (Ty::Chan(a), Ty::Chan(b)) | (Ty::Tx(a), Ty::Tx(b)) | (Ty::Task(a), Ty::Task(b)) => match_ty(a, b, m),
        (Ty::Map(a, b), Ty::Map(c, d)) | (Ty::Res(a, b), Ty::Res(c, d)) => match_ty(a, c, m) && match_ty(b, d, m),
        (a, b) => a == b,
    }
}

// ============================================================================ entry

/// Lowers a checked program. `main` must exist unless building tests.
pub fn lower(p: &Program, info: &TypeInfo, opts: Options) -> Module {
    lower_entry(p, info, opts, "main")
}

pub(crate) fn lower_entry(p: &Program, info: &TypeInfo, opts: Options, entry: &str) -> Module {
    let mut l = Lo::new(p, info, opts);
    let mut module = Module { debug: opts.debug, ..Default::default() };
    if opts.tests {
        for (i, t) in p.tests.iter().enumerate() {
            let f = p.sm.file(p.files[t.loc.0].file);
            if f.is_std {
                continue;
            }
            let name = format!("ktest_{}", i);
            l.lower_test(t, &name);
            module.tests.push((t.name.clone(), name));
        }
    } else if let Some(ValDef::Fn(fid)) = p.modules.get("main").and_then(|s| s.values.get(entry)).copied() {
        let fd = p.func(fid);
        let name = l.inst(fid, vec![]);
        module.main = Some(match &fd.err {
            Some(e) => {
                let show = l.show_lv(e, "&s", "r.u.err", "true");
                let rt = fd.full_ret();
                let cty = l.cty(&rt);
                let drop = l.drop_lv(&rt, "r").unwrap_or_default();
                MainKind::Result { func: name, cty, show, drop }
            }
            None => MainKind::Plain(name),
        });
    }
    loop {
        if let Some((fid, targs, name)) = l.queue.pop_front() {
            l.lower_fn(fid, targs, name);
            continue;
        }
        if let Some(c) = l.const_queue.pop() {
            l.lower_const(c);
            continue;
        }
        if let Some(t) = l.desc_queue.pop() {
            l.gen_desc(&t);
            continue;
        }
        if let Some((k, t)) = l.glue_queue.pop() {
            l.gen_glue(k, &t);
            continue;
        }
        break;
    }
    // types: forward declarations, function pointer types, then definitions in dependency order
    let structs = std::mem::take(&mut l.structs);
    for t in &structs {
        let n = &l.cnames[t];
        module.types.push(format!("typedef struct {} {};", n, n));
    }
    module.types.append(&mut l.fntys);
    let mut done: HashSet<Ty> = HashSet::default();
    let mut defs = vec![];
    fn visit(l: &mut Lo, t: &Ty, done: &mut HashSet<Ty>, defs: &mut Vec<String>) {
        if !done.insert(t.clone()) {
            return;
        }
        for d in l.struct_deps(t) {
            visit(l, &d, done, defs);
        }
        defs.push(l.struct_def(t));
    }
    for t in &structs {
        visit(&mut l, t, &mut done, &mut defs);
    }
    module.types.extend(defs);
    module.protos = l.protos;
    module.glue = l.glue;
    module.fns = l.fns;
    module.extra = l.extra;
    module.uses_db = l.uses_db;
    module.uses_net = l.uses_net;
    module.uses_axpy = l.uses_axpy;
    module.links = l.links;
    module
}

/// True if `s` is a plain C variable name, so `&s` is a valid address. Literals such as
/// `false`, `true` or `5` are not: they need a temporary first.
fn is_c_var(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !matches!(s, "true" | "false" | "NULL" | "INT8_MIN" | "INT16_MIN" | "INT32_MIN" | "INT64_MIN")
}

#[cfg(test)]
mod tests {
    use crate::driver::testutil::c_of;

    /// The body of the C function `fname` (its definition, not its prototype).
    fn body_of<'a>(c: &'a str, fname: &str) -> &'a str {
        let mut off = 0;
        for line in c.split_inclusive('\n') {
            if line.starts_with("static ") && line.contains(&format!(" {}(", fname)) && line.trim_end().ends_with(") {") {
                let rest = &c[off..];
                return &rest[..rest.find("\n}\n").unwrap()];
            }
            off += line.len();
        }
        panic!("no definition of {} in\n{}", fname, c)
    }

    #[test]
    fn direct_string_iteration_and_counts_skip_vectors() {
        let c = c_of(r#"
fn main() {
  s := input()
  print(s.words.len, s.lines.len, s.bytes.len)
  for word in s.words { print(word) }
  for line in s.lines { print(line) }
  for byte in s.bytes { print(byte) }
}
"#, None);
        let b = body_of(&c, "f_main");
        for call in ["rt_Str_words(", "rt_Str_lines(", "rt_Str_bytes("] {
            assert!(!b.contains(call), "{}", b);
        }
    }

    #[test]
    fn arithmetic_is_checked() {
        let c = c_of("fn f(a i64, b i64) i64 { a * b + a / b }\nfn main() { print(f(1, 2)) }\n", None);
        let b = body_of(&c, "f_f");
        assert!(b.contains("k_mul_i64") && b.contains("k_add_i64") && b.contains("k_div_i64"), "{}", b);
    }

    #[test]
    fn mut_arguments_are_passed_by_address() {
        // a later argument with an effect (checked add) must not freeze `i` into a copy
        let src = "fn g(mut i i64, d i64) { i += d }\nfn f(mut i i64, d i64) { g(mut i, d + 1) }\nfn main() {\n  n := 0\n  f(mut n, 1)\n  print(n)\n}\n";
        let c = c_of(src, None);
        let b = body_of(&c, "f_f");
        assert!(b.contains("f_g(&(*i_1), ") || b.contains("f_g(i_1, "), "{}", b);
    }

    #[test]
    fn owned_locals_are_dropped_at_scope_end() {
        let c = c_of("fn f() i64 +alloc {\n  s := \"x\".upper()\n  s.len()\n}\nfn main() { print(f()) }\n", None);
        let b = body_of(&c, "f_f");
        assert!(b.contains("k_str_drop(s_1)"), "{}", b);
    }

    #[test]
    fn generics_are_monomorphized() {
        let c = c_of("fn id<T>(x T) T { x.copy() }\nfn main() {\n  print(id(1))\n  print(id(\"s\"))\n}\n", None);
        let n = c.matches("/* id */").count();
        assert_eq!(n, 2, "{}", c);
    }

    #[test]
    fn std_functions_take_the_caller_location() {
        let c = c_of("fn main() { print(1) }\n", None);
        assert!(c.contains("f_prelude_print(") && c.contains("KLoc _loc"), "{}", c);
        assert!(c.contains("\"t.kl:1:13\""), "{}", c);
    }

    #[test]
    fn test_mode_wraps_contracts() {
        let c = c_of("fn f(x i64) i64 { x }\nfn main() { }\n", Some("test \"t\" {\n  assert f(1) == 1\n}\nf requires x > 0\n"));
        assert!(c.contains("__impl"), "{}", c);
        assert!(c.contains("contract violated: f requires x > 0"), "{}", c);
        assert!(c.contains("k_run_tests(1,"), "{}", c);
        // without tests mode there are no contract checks
        let c2 = c_of("fn f(x i64) i64 { x }\nfn main() { print(f(1)) }\n", None);
        assert!(!c2.contains("contract violated"));
    }

    #[test]
    fn assert_reports_both_sides() {
        let c = c_of("fn main() { }\n", Some("test \"t\" {\n  assert 1 + 1 == 3\n}\n"));
        assert!(c.contains("(left: ") && c.contains("right: "), "{}", c);
    }

    #[test]
    fn spawn_uses_a_trampoline() {
        let c = c_of("fn w(n i64) i64 { n }\nfn main() {\n  t := spawn w(2)\n  print(t.join())\n}\n", None);
        assert!(c.contains("ksp_0") && c.contains("KSp0"), "{}", c);
    }
}
