//! Name resolution: collects items into module scopes, resolves type expressions in signatures,
//! builds the method table, and resolves every identifier in function bodies.
use crate::ast::{self, *};
use crate::diag::{closest, Diag, Diags};
use crate::lexer::Comment;
use crate::span::{SourceMap, Span};
use crate::types::*;
use crate::map::{HashMap, HashSet, NodeMap};

pub const PRELUDE: &str = "prelude";
pub const STD_MODULES: &[&str] = &["io", "fs", "time", "json", "tcp", "http", "db", "os", "fmt", "math", "net", "ui", "frontend", "crypto", "compress", "wasm", "system", "random", "physics"];
pub const BUILTIN_TYPES: &[&str] = &["Str", "Vec", "Map", "Set", "Lock", "Chan", "Tx", "Task", "Conn", "Listener", "Db", "Option", "Result"];

#[derive(Clone, Debug)]
pub enum AdtKind {
    Struct(Vec<(String, Ty)>),
    Enum(Vec<(String, Vec<Ty>)>),
}

#[derive(Clone, Debug)]
pub struct AdtDef {
    pub name: String,
    pub module: String,
    pub params: Vec<ParamId>,
    pub kind: AdtKind,
    pub span: Span,
    pub is_std: bool,
    pub doc: Option<String>,
    pub loc: (usize, usize),
}

impl AdtDef {
    pub fn is_enum(&self) -> bool {
        matches!(self.kind, AdtKind::Enum(_))
    }
    pub fn variants(&self) -> &[(String, Vec<Ty>)] {
        match &self.kind {
            AdtKind::Enum(v) => v,
            _ => &[],
        }
    }
    pub fn fields(&self) -> &[(String, Ty)] {
        match &self.kind {
            AdtKind::Struct(f) => f,
            _ => &[],
        }
    }
}

#[derive(Clone, Debug)]
pub struct PDef {
    pub name: String,
    pub mode: Mode,
    pub ty: Ty,
    pub id: NodeId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct FnDef {
    pub name: String,
    pub module: String,
    pub owner: Option<(TyKey, Ty)>,
    pub owner_name: Option<String>,
    pub tparams: Vec<ParamId>,
    pub self_mode: Option<Mode>,
    pub self_id: Option<NodeId>,
    pub params: Vec<PDef>,
    pub ret: Ty,
    pub err: Option<Ty>,
    pub effects: u8,
    pub declared_effects: Vec<Ident>,
    pub abi: Option<String>,
    pub loc: Option<(usize, usize)>,
    pub span: Span,
    pub sig_end: Span,
    pub is_std: bool,
    pub is_test_file: bool,
    pub doc: Option<String>,
}

impl FnDef {
    pub fn full_ret(&self) -> Ty {
        match &self.err {
            Some(e) => Ty::Res(Box::new(self.ret.clone()), Box::new(e.clone())),
            None => self.ret.clone(),
        }
    }
    pub fn qual_name(&self) -> String {
        match &self.owner_name {
            Some(o) => format!("{}.{}", o, self.name),
            None => self.name.clone(),
        }
    }
    pub fn is_private(&self) -> bool {
        self.name.starts_with('_')
    }
    /// Function type when used as a value.
    pub fn fn_ty(&self) -> FnTy {
        FnTy { params: self.params.iter().map(|p| (p.mode.into(), p.ty.clone())).collect(), ret: self.full_ret(), effects: self.effects }
    }
}

#[derive(Clone, Debug)]
pub struct TraitMethod {
    pub name: String,
    pub self_mode: Mode,
    pub params: Vec<(Mode, Ty)>,
    pub ret: Ty,
    pub err: Option<Ty>,
    pub effects: u8,
}

#[derive(Clone, Debug)]
pub struct TraitDef {
    pub name: String,
    pub module: String,
    pub methods: Vec<TraitMethod>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    Eq,
    Ord,
    Hash,
    Show,
    Copy,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Bound {
    Builtin(Builtin),
    Trait(TraitId),
}

#[derive(Clone, Debug)]
pub struct ParamDef {
    pub name: String,
    pub bounds: Vec<Bound>,
}

#[derive(Clone, Debug)]
pub struct ConstDef {
    pub name: String,
    pub module: String,
    pub loc: (usize, usize),
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct AliasDef {
    pub params: Vec<ParamId>,
    pub ty: Ty,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ValDef {
    Fn(FnId),
    Const(ConstId),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TypeDef {
    Adt(AdtId),
    Trait(TraitId),
    Alias(u32),
}

#[derive(Default, Clone, Debug)]
pub struct ModScope {
    pub values: HashMap<String, ValDef>,
    pub types: HashMap<String, TypeDef>,
    /// variant name -> (enum, index)
    pub variants: HashMap<String, Vec<(AdtId, usize)>>,
    pub is_std: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Res {
    Local(NodeId),
    Fn(FnId),
    Const(ConstId),
    Module(String),
    Prim(Ty),
    Err,
}

#[derive(Clone, Debug)]
pub struct TestRef {
    pub name: String,
    pub module: String,
    pub loc: (usize, usize),
}

#[derive(Clone, Debug)]
pub struct ContractRef {
    pub func: Option<FnId>,
    pub ensures: bool,
    pub loc: (usize, usize),
    /// binder id for `result`
    pub result_id: NodeId,
}

pub struct Program {
    pub sm: SourceMap,
    pub files: Vec<ast::File>,
    pub comments: Vec<Vec<Comment>>,
    pub adts: Vec<AdtDef>,
    pub fns: Vec<FnDef>,
    /// The function declared by an item: (file index, item index).
    pub fn_locs: HashMap<(usize, usize), FnId>,
    pub traits: Vec<TraitDef>,
    pub consts: Vec<ConstDef>,
    pub aliases: Vec<AliasDef>,
    pub params: Vec<ParamDef>,
    pub modules: HashMap<String, ModScope>,
    pub methods: HashMap<(TyKey, String), Vec<FnId>>,
    pub res: NodeMap<Res>,
    pub tests: Vec<TestRef>,
    pub contracts: Vec<ContractRef>,
    /// binder ids of locals that are `self`
    pub self_binders: HashMap<NodeId, FnId>,
    pub ids: crate::parser::IdGen,
}

fn prim(name: &str) -> Option<Ty> {
    Some(match name {
        "i8" => Ty::Int(IntK::I8),
        "i16" => Ty::Int(IntK::I16),
        "i32" => Ty::Int(IntK::I32),
        "i64" | "int" => Ty::Int(IntK::I64),
        "u8" => Ty::Int(IntK::U8),
        "u16" => Ty::Int(IntK::U16),
        "u32" => Ty::Int(IntK::U32),
        "u64" => Ty::Int(IntK::U64),
        "f32" => Ty::Float(FloatK::F32),
        "f64" | "float" => Ty::Float(FloatK::F64),
        "bool" => Ty::Bool,
        "ptr" => Ty::Ptr,
        _ => return None,
    })
}
pub fn prim_ty(name: &str) -> Option<Ty> {
    prim(name)
}

impl Program {
    pub fn adt(&self, id: AdtId) -> &AdtDef {
        &self.adts[id as usize]
    }
    pub fn func(&self, id: FnId) -> &FnDef {
        &self.fns[id as usize]
    }
    pub fn item(&self, loc: (usize, usize)) -> &Item {
        &self.files[loc.0].items[loc.1]
    }
    pub fn scope(&self, m: &str) -> Option<&ModScope> {
        self.modules.get(m)
    }
    pub fn is_module(&self, m: &str) -> bool {
        self.modules.contains_key(m) && m != PRELUDE
    }
    pub fn lookup_value(&self, module: &str, name: &str) -> Option<ValDef> {
        self.modules.get(module).and_then(|s| s.values.get(name)).or_else(|| self.modules.get(PRELUDE).and_then(|s| s.values.get(name))).copied()
    }
    pub fn lookup_type(&self, module: &str, name: &str) -> Option<TypeDef> {
        self.modules.get(module).and_then(|s| s.types.get(name)).or_else(|| self.modules.get(PRELUDE).and_then(|s| s.types.get(name))).copied()
    }
    pub fn lookup_variants(&self, module: &str, name: &str) -> Vec<(AdtId, usize)> {
        let mut v = self.modules.get(module).and_then(|s| s.variants.get(name)).cloned().unwrap_or_default();
        if let Some(p) = self.modules.get(PRELUDE).and_then(|s| s.variants.get(name)) {
            for x in p {
                if !v.contains(x) {
                    v.push(*x);
                }
            }
        }
        v
    }
    pub fn ty_str(&self, t: &Ty) -> String {
        match t {
            Ty::Int(k) => k.name().into(),
            Ty::Float(FloatK::F32) => "f32".into(),
            Ty::Float(FloatK::F64) => "f64".into(),
            Ty::Bool => "bool".into(),
            Ty::Str => "Str".into(),
            Ty::Unit => "()".into(),
            Ty::Never => "never".into(),
            Ty::Ptr => "ptr".into(),
            Ty::Vec(a) => format!("Vec<{}>", self.ty_str(a)),
            Ty::Set(a) => format!("Set<{}>", self.ty_str(a)),
            Ty::Map(a, b) => format!("Map<{}, {}>", self.ty_str(a), self.ty_str(b)),
            Ty::Opt(a) => format!("?{}", self.ty_str(a)),
            Ty::Res(a, b) => {
                if **a == Ty::Unit {
                    format!("!{}", self.ty_str(b))
                } else {
                    format!("{} !{}", self.ty_str(a), self.ty_str(b))
                }
            }
            Ty::Slice(a) => format!("[]{}", self.ty_str(a)),
            Ty::Lock(a) => format!("Lock<{}>", self.ty_str(a)),
            Ty::Chan(a) => format!("Chan<{}>", self.ty_str(a)),
            Ty::Tx(a) => format!("Tx<{}>", self.ty_str(a)),
            Ty::Task(a) => format!("Task<{}>", self.ty_str(a)),
            Ty::Opaque(o) => o.name().into(),
            Ty::Fn(f) => {
                let ps: Vec<String> = f.params.iter().map(|(m, t)| format!("{}{}", Mode::from(*m).marker(), self.ty_str(t))).collect();
                let mut s = format!("fn({})", ps.join(", "));
                if f.ret != Ty::Unit {
                    s.push(' ');
                    s.push_str(&self.ty_str(&f.ret));
                }
                for e in effect_names(f.effects) {
                    s.push_str(&format!(" +{}", e));
                }
                s
            }
            Ty::Adt(id, args) => {
                let a = self.adt(*id);
                let mut s = a.name.clone();
                if !a.is_std && a.module != "main" && !a.module.is_empty() && false {
                    s = format!("{}.{}", a.module, s);
                }
                if !args.is_empty() {
                    s.push('<');
                    s.push_str(&args.iter().map(|x| self.ty_str(x)).collect::<Vec<_>>().join(", "));
                    s.push('>');
                }
                s
            }
            Ty::Param(p) => self.params[*p as usize].name.clone(),
            Ty::Var(_) => "_".into(),
            Ty::Err => "?".into(),
        }
    }

    /// Methods available for a type key with a given name.
    pub fn methods_for(&self, key: TyKey, name: &str) -> &[FnId] {
        self.methods.get(&(key, name.to_string())).map(|v| v.as_slice()).unwrap_or(&[])
    }
    pub fn method_names(&self, key: TyKey) -> Vec<String> {
        self.methods.keys().filter(|(k, _)| *k == key).map(|(_, n)| n.clone()).collect()
    }
    pub fn trait_has_method(&self, t: TraitId, name: &str) -> Option<&TraitMethod> {
        self.traits[t as usize].methods.iter().find(|m| m.name == name)
    }
}

// ---------------------------------------------------------------------------------------------

pub fn resolve_ty(p: &Program, diags: &mut Diags, module: &str, te: &TypeExpr, gs: &GScope) -> Ty {
    match te {
        TypeExpr::Unit(_) => Ty::Unit,
        TypeExpr::Opt(t, _) => Ty::Opt(Box::new(resolve_ty(p, diags, module, t, gs))),
        TypeExpr::Slice(t, _) => Ty::Slice(Box::new(resolve_ty(p, diags, module, t, gs))),
        TypeExpr::Fn { params, ret, err, effects, .. } => {
            let ps = params.iter().map(|(m, t)| ((*m).into(), resolve_ty(p, diags, module, t, gs))).collect();
            let r = ret.as_ref().map(|t| resolve_ty(p, diags, module, t, gs)).unwrap_or(Ty::Unit);
            let r = match err {
                Some(e) => Ty::Res(Box::new(r), Box::new(resolve_ty(p, diags, module, e, gs))),
                None => r,
            };
            Ty::Fn(Box::new(FnTy { params: ps, ret: r, effects: effects_of(diags, effects) }))
        }
        TypeExpr::Named { module: m, name, args, span } => {
            let n = name.name.as_str();
            let targs: Vec<Ty> = args.iter().map(|a| resolve_ty(p, diags, module, a, gs)).collect();
            let want = |diags: &mut Diags, k: usize| -> bool {
                if targs.len() != k {
                    diags.push(Diag::new("E420", *span, format!("'{}' takes {} type argument(s), got {}", n, k, targs.len())));
                    false
                } else {
                    true
                }
            };
            if m.is_none() {
                if let Some(p) = prim(n) {
                    if !targs.is_empty() {
                        want(diags, 0);
                    }
                    return p;
                }
                if n == "Never" && p.modules.get(module).is_some_and(|s| s.is_std) {
                    return Ty::Never;
                }
                if let Some((_, id)) = gs.iter().rev().find(|(g, _)| g == n) {
                    return Ty::Param(*id);
                }
                let b = |i: usize| Box::new(targs.get(i).cloned().unwrap_or(Ty::Err));
                let bt = match n {
                    "Str" => Some((0, Ty::Str)),
                    "Vec" => Some((1, Ty::Vec(b(0)))),
                    "Set" => Some((1, Ty::Set(b(0)))),
                    "Map" => Some((2, Ty::Map(b(0), b(1)))),
                    "Lock" => Some((1, Ty::Lock(b(0)))),
                    "Chan" => Some((1, Ty::Chan(b(0)))),
                    "Tx" => Some((1, Ty::Tx(b(0)))),
                    "Task" => Some((1, Ty::Task(b(0)))),
                    "Option" => Some((1, Ty::Opt(b(0)))),
                    "Result" => Some((2, Ty::Res(b(0), b(1)))),
                    "Conn" => Some((0, Ty::Opaque(Opq::Conn))),
                    "Listener" => Some((0, Ty::Opaque(Opq::Listener))),
                    "Db" => Some((0, Ty::Opaque(Opq::Db))),
                    _ => None,
                };
                if let Some((k, t)) = bt {
                    return if want(diags, k) { t } else { Ty::Err };
                }
            }
            let scope_mod = match m {
                Some(mi) => {
                    if !p.modules.contains_key(&mi.name) {
                        diags.push(Diag::new("E106", mi.span, format!("unknown module '{}'", mi.name)));
                        return Ty::Err;
                    }
                    mi.name.clone()
                }
                None => module.to_string(),
            };
            let found = if m.is_some() { p.modules[&scope_mod].types.get(n).copied() } else { p.lookup_type(&scope_mod, n) };
            match found {
                Some(TypeDef::Adt(id)) => {
                    let k = p.adts[id as usize].params.len();
                    if want(diags, k) {
                        Ty::Adt(id, targs)
                    } else {
                        Ty::Err
                    }
                }
                Some(TypeDef::Alias(id)) => {
                    let a = p.aliases[id as usize].clone();
                    if want(diags, a.params.len()) {
                        subst_list(&a.ty, &a.params, &targs)
                    } else {
                        Ty::Err
                    }
                }
                Some(TypeDef::Trait(_)) => {
                    diags.push(Diag::new("E103", *span, format!("'{}' is a trait, not a type; use a generic parameter <T: {}>", n, n)));
                    Ty::Err
                }
                None => {
                    unknown_type(p, diags, &scope_mod, name);
                    Ty::Err
                }
            }
        }
    }
}


pub fn unknown_type(p: &Program, diags: &mut Diags, module: &str, name: &Ident) {
    let mut cands: Vec<String> = BUILTIN_TYPES.iter().map(|s| s.to_string()).collect();
    for m in [module, PRELUDE] {
        if let Some(s) = p.modules.get(m) {
            cands.extend(s.types.keys().cloned());
        }
    }
    cands.extend(["i64", "f64", "u8", "bool", "i32", "u32"].iter().map(|s| s.to_string()));
    let mut d = Diag::new("E103", name.span, format!("unknown type '{}'", name.name));
    let lname = name.name.to_lowercase();
    let special = match lname.as_str() {
        "string" | "str" => Some("Str"),
        "isize" | "usize" | "integer" => Some("int"),
        "double" => Some("float"),
        "boolean" => Some("bool"),
        "byte" => Some("u8"),
        "hashmap" | "dict" => Some("Map"),
        "hashset" => Some("Set"),
        "list" | "array" => Some("Vec"),
        "mutex" | "rwlock" | "arc" => Some("Lock"),
        _ => None,
    };
    if let Some(s) = special.map(|s| s.to_string()).or_else(|| closest(&name.name, cands.iter().map(|s| s.as_str()))) {
        d = d.fix(s, name.span);
    }
    diags.push(d);
}


pub fn effects_of(diags: &mut Diags, effs: &[Ident]) -> u8 {
    let mut bits = 0u8;
    for e in effs {
        match EFFECTS.iter().find(|(n, _)| *n == e.name) {
            Some((_, b)) => bits |= b,
            None => {
                let mut d = Diag::new("E305", e.span, format!("unknown effect '+{}'", e.name));
                if let Some(s) = closest(&e.name, EFFECTS.iter().map(|(n, _)| *n)) {
                    d = d.fix(s, e.span);
                }
                diags.push(d);
            }
        }
    }
    close_effects(bits)
}


struct Collector<'a> {
    p: Program,
    diags: &'a mut Diags,
}

pub fn build(sm: SourceMap, files: Vec<ast::File>, comments: Vec<Vec<Comment>>, ids: crate::parser::IdGen, diags: &mut Diags) -> Program {
    let p = Program {
        sm,
        files,
        comments,
        adts: vec![],
        fns: vec![],
        fn_locs: HashMap::default(),
        traits: vec![],
        consts: vec![],
        aliases: vec![],
        params: vec![],
        modules: HashMap::default(),
        methods: HashMap::default(),
        res: NodeMap::default(),
        tests: vec![],
        contracts: vec![],
        self_binders: HashMap::default(),
        ids,
    };
    let mut c = Collector { p, diags };
    c.collect();
    c.resolve_bodies();
    c.p
}

pub type GScope = Vec<(String, ParamId)>;

impl<'a> Collector<'a> {
    fn err(&mut self, d: Diag) {
        self.diags.push(d);
    }

    fn new_param(&mut self, g: &GParam) -> ParamId {
        self.p.params.push(ParamDef { name: g.name.name.clone(), bounds: vec![] });
        (self.p.params.len() - 1) as ParamId
    }

    fn resolve_bounds(&mut self, module: &str, gs: &[GParam], ids: &[ParamId]) {
        for (g, id) in gs.iter().zip(ids) {
            let mut bounds = vec![];
            for b in &g.bounds {
                let bd = match b.name.as_str() {
                    "Eq" => Bound::Builtin(Builtin::Eq),
                    "Ord" => Bound::Builtin(Builtin::Ord),
                    "Hash" => Bound::Builtin(Builtin::Hash),
                    "Show" => Bound::Builtin(Builtin::Show),
                    "Copy" => Bound::Builtin(Builtin::Copy),
                    n => match self.p.lookup_type(module, n) {
                        Some(TypeDef::Trait(t)) => Bound::Trait(t),
                        _ => {
                            let mut cands: Vec<String> = vec!["Eq".into(), "Ord".into(), "Hash".into(), "Show".into(), "Copy".into()];
                            for (i, t) in self.p.traits.iter().enumerate() {
                                let _ = i;
                                cands.push(t.name.clone());
                            }
                            let mut d = Diag::new("E103", b.span, format!("unknown trait '{}'", n));
                            if let Some(s) = closest(n, cands.iter().map(|s| s.as_str())) {
                                d = d.fix(s, b.span);
                            }
                            self.err(d);
                            continue;
                        }
                    },
                };
                bounds.push(bd);
            }
            self.p.params[*id as usize].bounds = bounds;
        }
    }

    fn collect(&mut self) {
        // pass 1: register type names
        let nfiles = self.p.files.len();
        for fi in 0..nfiles {
            let module = self.p.files[fi].module.clone();
            let is_std = self.p.sm.file(self.p.files[fi].file).is_std;
            self.p.modules.entry(module.clone()).or_default().is_std = is_std;
            for ii in 0..self.p.files[fi].items.len() {
                let item = self.p.files[fi].items[ii].clone();
                let (name, def): (Ident, TypeDef) = match &item.kind {
                    ItemKind::Struct(s) => {
                        let params: Vec<ParamId> = s.generics.iter().map(|g| self.new_param(g)).collect();
                        self.p.adts.push(AdtDef {
                            name: s.name.name.clone(),
                            module: module.clone(),
                            params,
                            kind: AdtKind::Struct(vec![]),
                            span: s.name.span,
                            is_std,
                            doc: item.doc.clone(),
                            loc: (fi, ii),
                        });
                        (s.name.clone(), TypeDef::Adt((self.p.adts.len() - 1) as AdtId))
                    }
                    ItemKind::Enum(e) => {
                        let params: Vec<ParamId> = e.generics.iter().map(|g| self.new_param(g)).collect();
                        self.p.adts.push(AdtDef {
                            name: e.name.name.clone(),
                            module: module.clone(),
                            params,
                            kind: AdtKind::Enum(vec![]),
                            span: e.name.span,
                            is_std,
                            doc: item.doc.clone(),
                            loc: (fi, ii),
                        });
                        (e.name.clone(), TypeDef::Adt((self.p.adts.len() - 1) as AdtId))
                    }
                    ItemKind::Trait(t) => {
                        self.p.traits.push(TraitDef { name: t.name.name.clone(), module: module.clone(), methods: vec![] });
                        (t.name.clone(), TypeDef::Trait((self.p.traits.len() - 1) as TraitId))
                    }
                    ItemKind::Alias(a) => {
                        let params: Vec<ParamId> = a.generics.iter().map(|g| self.new_param(g)).collect();
                        self.p.aliases.push(AliasDef { params, ty: Ty::Err });
                        (a.name.clone(), TypeDef::Alias((self.p.aliases.len() - 1) as u32))
                    }
                    _ => continue,
                };
                if BUILTIN_TYPES.contains(&name.name.as_str()) || (!is_std && self.p.modules.get(PRELUDE).is_some_and(|s| s.types.contains_key(&name.name))) {
                    self.err(Diag::new("E108", name.span, format!("'{}' is a built-in type name", name.name)));
                    continue;
                }
                let scope = self.p.modules.get_mut(&module).unwrap();
                if scope.types.contains_key(&name.name) {
                    self.err(Diag::new("E108", name.span, format!("duplicate definition of '{}'", name.name)));
                } else {
                    scope.types.insert(name.name.clone(), def);
                }
            }
        }
        // pass 2: alias targets, struct fields, enum variants, traits
        for fi in 0..nfiles {
            let module = self.p.files[fi].module.clone();
            for ii in 0..self.p.files[fi].items.len() {
                let item = self.p.files[fi].items[ii].clone();
                if let ItemKind::Alias(a) = &item.kind {
                    if let Some(TypeDef::Alias(id)) = self.p.modules[&module].types.get(&a.name.name).copied() {
                        let params = self.p.aliases[id as usize].params.clone();
                        let gs: GScope = a.generics.iter().map(|g| g.name.name.clone()).zip(params).collect();
                        let t = match &a.resource {
                            Some(drop) => {
                                let leak = |s: &str| -> &'static str { Box::leak(s.to_string().into_boxed_str()) };
                                Ty::Opaque(Opq::Native(leak(&a.name.name), leak(&drop.name)))
                            }
                            None => self.resolve_ty(&module, &a.ty, &gs),
                        };
                        self.p.aliases[id as usize].ty = t;
                    }
                }
            }
        }
        for fi in 0..nfiles {
            let module = self.p.files[fi].module.clone();
            for ii in 0..self.p.files[fi].items.len() {
                let item = self.p.files[fi].items[ii].clone();
                match &item.kind {
                    ItemKind::Struct(s) => {
                        let Some(TypeDef::Adt(id)) = self.p.modules[&module].types.get(&s.name.name).copied() else { continue };
                        if self.p.adts[id as usize].loc != (fi, ii) {
                            continue;
                        }
                        let params = self.p.adts[id as usize].params.clone();
                        self.resolve_bounds(&module, &s.generics, &params);
                        let gs: GScope = s.generics.iter().map(|g| g.name.name.clone()).zip(params).collect();
                        let mut fields = vec![];
                        let mut seen = HashSet::default();
                        for (f, t) in &s.fields {
                            if !seen.insert(f.name.clone()) {
                                self.err(Diag::new("E108", f.span, format!("duplicate field '{}'", f.name)));
                            }
                            let ty = self.resolve_ty(&module, t, &gs);
                            self.no_slice(&ty, t.span());
                            fields.push((f.name.clone(), ty));
                        }
                        self.p.adts[id as usize].kind = AdtKind::Struct(fields);
                    }
                    ItemKind::Enum(e) => {
                        let Some(TypeDef::Adt(id)) = self.p.modules[&module].types.get(&e.name.name).copied() else { continue };
                        if self.p.adts[id as usize].loc != (fi, ii) {
                            continue;
                        }
                        let params = self.p.adts[id as usize].params.clone();
                        self.resolve_bounds(&module, &e.generics, &params);
                        let gs: GScope = e.generics.iter().map(|g| g.name.name.clone()).zip(params).collect();
                        let mut vs = vec![];
                        for (vi, (v, tys)) in e.variants.iter().enumerate() {
                            if vs.iter().any(|(n, _): &(String, Vec<Ty>)| *n == v.name) {
                                self.err(Diag::new("E108", v.span, format!("duplicate variant '{}'", v.name)));
                            }
                            let ts: Vec<Ty> = tys.iter().map(|t| self.resolve_ty(&module, t, &gs)).collect();
                            for (t, te) in ts.iter().zip(tys) {
                                self.no_slice(t, te.span());
                            }
                            vs.push((v.name.clone(), ts));
                            let scope = self.p.modules.get_mut(&module).unwrap();
                            scope.variants.entry(v.name.clone()).or_default().push((id, vi));
                        }
                        self.p.adts[id as usize].kind = AdtKind::Enum(vs);
                    }
                    ItemKind::Trait(t) => {
                        let Some(TypeDef::Trait(id)) = self.p.modules[&module].types.get(&t.name.name).copied() else { continue };
                        let mut ms = vec![];
                        for sig in &t.methods {
                            let self_mode = sig.params.first().filter(|p| p.name.name == "self").map(|p| p.mode).unwrap_or(Mode::Read);
                            let params = sig.params.iter().filter(|p| p.name.name != "self").map(|p| (p.mode, p.ty.as_ref().map(|t| self.resolve_ty(&module, t, &vec![])).unwrap_or(Ty::Err))).collect();
                            let ret = sig.ret.as_ref().map(|t| self.resolve_ty(&module, t, &vec![])).unwrap_or(Ty::Unit);
                            let err = sig.err.as_ref().map(|t| self.resolve_ty(&module, t, &vec![]));
                            let effects = self.effects(&sig.effects);
                            ms.push(TraitMethod { name: sig.name.name.clone(), self_mode, params, ret, err, effects });
                        }
                        self.p.traits[id as usize].methods = ms;
                    }
                    _ => {}
                }
            }
        }
        // pass 3: functions, consts, externs, tests, contracts
        for fi in 0..nfiles {
            let module = self.p.files[fi].module.clone();
            let file_id = self.p.files[fi].file;
            let is_std = self.p.sm.file(file_id).is_std;
            let is_test_file = self.p.sm.file(file_id).is_test;
            for ii in 0..self.p.files[fi].items.len() {
                let item = self.p.files[fi].items[ii].clone();
                match &item.kind {
                    ItemKind::Fn(f) => {
                        self.add_fn(&module, &f.sig, None, Some((fi, ii)), is_std, is_test_file, item.doc.clone());
                    }
                    ItemKind::Extern(e) => {
                        self.add_fn(&module, &e.sig, Some(e.abi.clone()), None, is_std, is_test_file, item.doc.clone());
                    }
                    ItemKind::Const(c) => {
                        self.p.consts.push(ConstDef { name: c.name.name.clone(), module: module.clone(), loc: (fi, ii), span: c.name.span });
                        let id = (self.p.consts.len() - 1) as ConstId;
                        let scope = self.p.modules.get_mut(&module).unwrap();
                        if scope.values.contains_key(&c.name.name) {
                            self.err(Diag::new("E108", c.name.span, format!("duplicate definition of '{}'", c.name.name)));
                        } else {
                            scope.values.insert(c.name.name.clone(), ValDef::Const(id));
                        }
                    }
                    ItemKind::Test(t) => {
                        if !is_test_file {
                            self.err(Diag::new("E502", item.span, "tests belong in the sibling .test.kl file"));
                        }
                        self.p.tests.push(TestRef { name: t.name.clone(), module: module.clone(), loc: (fi, ii) });
                    }
                    ItemKind::Contract(_)
                        if !is_test_file => {
                            self.err(Diag::new("E502", item.span, "contracts belong in the sibling .test.kl file"));
                        }
                    _ => {}
                }
            }
        }
        // contracts after all fns are known
        for fi in 0..nfiles {
            let module = self.p.files[fi].module.clone();
            for ii in 0..self.p.files[fi].items.len() {
                if let ItemKind::Contract(c) = &self.p.files[fi].items[ii].kind {
                    let c = c.clone();
                    let func = match &c.owner {
                        None => match self.p.modules[&module].values.get(&c.func.name) {
                            Some(ValDef::Fn(f)) => Some(*f),
                            _ => None,
                        },
                        Some(o) => {
                            let key = match self.p.lookup_type(&module, &o.name) {
                                Some(TypeDef::Adt(a)) => Some(TyKey::Adt(a)),
                                _ => None,
                            };
                            key.and_then(|k| self.p.methods_for(k, &c.func.name).first().copied())
                        }
                    };
                    if func.is_none() {
                        let cands: Vec<String> = self.p.modules[&module].values.keys().cloned().collect();
                        let mut d = Diag::new("E112", c.func.span, format!("contract refers to unknown function '{}'", c.func.name));
                        if let Some(s) = closest(&c.func.name, cands.iter().map(|s| s.as_str())) {
                            d = d.fix(s, c.func.span);
                        }
                        self.err(d);
                    }
                    let rid = self.p.ids.next();
                    self.p.contracts.push(ContractRef { func, ensures: c.ensures, loc: (fi, ii), result_id: rid });
                }
            }
        }
    }

    fn no_slice(&mut self, t: &Ty, span: Span) {
        if t.any(&|x| matches!(x, Ty::Slice(_))) {
            self.err(Diag::new("E209", span, "slices ([]T) cannot be stored in fields, payloads or containers").fix("Vec<...>", span));
        }
    }

    fn effects(&mut self, effs: &[Ident]) -> u8 {
        effects_of(self.diags, effs)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_fn(&mut self, module: &str, sig: &FnSig, abi: Option<String>, loc: Option<(usize, usize)>, is_std: bool, is_test_file: bool, doc: Option<String>) {
        let mut gs: GScope = vec![];
        let mut tparams = vec![];
        let mut owner = None;
        let mut owner_name = None;
        if let Some(o) = &sig.owner {
            owner_name = Some(o.name.name.clone());
            let ids: Vec<ParamId> = o.gparams.iter().map(|g| self.new_param(g)).collect();
            for (g, id) in o.gparams.iter().zip(&ids) {
                gs.push((g.name.name.clone(), *id));
            }
            self.resolve_bounds(module, &o.gparams, &ids);
            tparams.extend(ids);
            let args: Vec<Ty> = o.args.iter().map(|a| self.resolve_ty(module, a, &gs)).collect();
            let a1 = |i: usize| args.get(i).cloned().unwrap_or(Ty::Err);
            let oname = o.name.name.as_str();
            let r: Option<(TyKey, Ty)> = match oname {
                "Str" => Some((TyKey::Str, Ty::Str)),
                "Vec" => Some((TyKey::Vec, Ty::Vec(Box::new(a1(0))))),
                "Slice" if is_std => Some((TyKey::Slice, Ty::Slice(Box::new(a1(0))))),
                "Map" => Some((TyKey::Map, Ty::Map(Box::new(a1(0)), Box::new(a1(1))))),
                "Set" => Some((TyKey::Set, Ty::Set(Box::new(a1(0))))),
                "Option" => Some((TyKey::Opt, Ty::Opt(Box::new(a1(0))))),
                "Result" => Some((TyKey::Res, Ty::Res(Box::new(a1(0)), Box::new(a1(1))))),
                "Lock" => Some((TyKey::Lock, Ty::Lock(Box::new(a1(0))))),
                "Chan" => Some((TyKey::Chan, Ty::Chan(Box::new(a1(0))))),
                "Tx" => Some((TyKey::Tx, Ty::Tx(Box::new(a1(0))))),
                "Task" => Some((TyKey::Task, Ty::Task(Box::new(a1(0))))),
                "Int" if is_std => Some((TyKey::Int, a1(0))),
                "Float" if is_std => Some((TyKey::Float, a1(0))),
                "Conn" => Some((TyKey::Opaque(Opq::Conn), Ty::Opaque(Opq::Conn))),
                "Listener" => Some((TyKey::Opaque(Opq::Listener), Ty::Opaque(Opq::Listener))),
                "Db" => Some((TyKey::Opaque(Opq::Db), Ty::Opaque(Opq::Db))),
                n => {
                    if let Some(pt) = prim(n) {
                        let k = match pt {
                            Ty::Int(_) => TyKey::Int,
                            Ty::Float(_) => TyKey::Float,
                            _ => TyKey::Bool,
                        };
                        Some((k, pt))
                    } else {
                        match self.p.lookup_type(module, n) {
                            Some(TypeDef::Adt(id)) => {
                                let a = &self.p.adts[id as usize];
                                if a.params.len() != args.len() {
                                    let want = a.params.len();
                                    self.err(Diag::new("E420", o.name.span, format!("'{}' takes {} type argument(s), got {}", n, want, args.len())));
                                    None
                                } else {
                                    Some((TyKey::Adt(id), Ty::Adt(id, args.clone())))
                                }
                            }
                            // a `resource`: methods belong to its handle type
                            Some(TypeDef::Alias(id)) if matches!(self.p.aliases[id as usize].ty, Ty::Opaque(Opq::Native(..))) => {
                                let t = self.p.aliases[id as usize].ty.clone();
                                t.key().map(|k| (k, t))
                            }
                            _ => {
                                self.unknown_type(module, &o.name);
                                None
                            }
                        }
                    }
                }
            };
            if let Some(r) = &r {
                if let TyKey::Adt(id) = r.0 {
                    if self.p.adts[id as usize].module != module && !is_std {
                        self.err(Diag::new("E108", o.name.span, format!("methods of '{}' must be defined in its module '{}'", oname, self.p.adts[id as usize].module)));
                    }
                }
            }
            owner = r;
        }
        let own_ids: Vec<ParamId> = sig.generics.iter().map(|g| self.new_param(g)).collect();
        for (g, id) in sig.generics.iter().zip(&own_ids) {
            gs.push((g.name.name.clone(), *id));
        }
        self.resolve_bounds(module, &sig.generics, &own_ids);
        tparams.extend(own_ids);
        let mut self_mode = None;
        let mut self_id = None;
        let mut params = vec![];
        let mut seen = HashSet::default();
        for (i, p) in sig.params.iter().enumerate() {
            if p.name.name == "self" {
                if i != 0 || owner.is_none() {
                    self.err(Diag::new("E101", p.name.span, "'self' is only allowed as the first parameter of a method"));
                    continue;
                }
                self_mode = Some(p.mode);
                self_id = Some(p.id);
                continue;
            }
            if !seen.insert(p.name.name.clone()) {
                self.err(Diag::new("E102", p.name.span, format!("parameter '{}' declared twice", p.name.name)));
            }
            let ty = p.ty.as_ref().map(|t| self.resolve_ty(module, t, &gs)).unwrap_or(Ty::Err);
            params.push(PDef { name: p.name.name.clone(), mode: p.mode, ty, id: p.id, span: p.span });
        }
        let ret = sig.ret.as_ref().map(|t| self.resolve_ty(module, t, &gs)).unwrap_or(Ty::Unit);
        let err = sig.err.as_ref().map(|t| self.resolve_ty(module, t, &gs));
        if let Some(r) = &sig.ret {
            if ret.any(&|x| matches!(x, Ty::Slice(_))) {
                self.err(Diag::new("E209", r.span(), "functions cannot return slices; return a Vec").fix("Vec<...>", r.span()));
            }
        }
        for p in &params {
            if p.mode == Mode::Own && matches!(p.ty, Ty::Slice(_)) {
                self.err(Diag::new("E209", p.span, "slices are borrowed and cannot be owned parameters"));
            }
        }
        let mut effects = self.effects(&sig.effects);
        if abi.as_deref() == Some("c") {
            effects |= E_UNSAFE | E_ALLOC;
        }
        let def = FnDef {
            name: sig.name.name.clone(),
            module: module.to_string(),
            owner: owner.clone(),
            owner_name: owner_name.clone(),
            tparams,
            self_mode,
            self_id,
            params,
            ret,
            err,
            effects,
            declared_effects: sig.effects.clone(),
            abi,
            loc,
            span: sig.name.span,
            sig_end: sig.end,
            is_std,
            is_test_file,
            doc,
        };
        self.p.fns.push(def);
        let id = (self.p.fns.len() - 1) as FnId;
        if let Some(loc) = loc {
            self.p.fn_locs.insert(loc, id);
        }
        if let Some(sid) = self_id {
            self.p.self_binders.insert(sid, id);
        }
        match (&sig.owner, owner) {
            (Some(_), Some((key, _))) => {
                let e = self.p.methods.entry((key, sig.name.name.clone())).or_default();
                // allow several std overloads keyed by pattern (e.g. Vec<u8>.u16le, Vec<Str>.join)
                let dup = e.iter().any(|f| {
                    let o = &self.p.fns[*f as usize];
                    !o.is_std && !self.p.fns[id as usize].is_std
                });
                if dup {
                    self.err(Diag::new("E108", sig.name.span, format!("duplicate method '{}'", sig.name.name)));
                } else {
                    let e = self.p.methods.entry((key, sig.name.name.clone())).or_default();
                    // User methods go first, so they shadow std ones of the same name.
                    let user = !self.p.fns[id as usize].is_std;
                    e.insert(if user { 0 } else { e.len() }, id);
                }
            }
            (Some(_), None) => {}
            (None, _) => {
                let scope = self.p.modules.get_mut(module).unwrap();
                if scope.values.contains_key(&sig.name.name) {
                    self.err(Diag::new("E108", sig.name.span, format!("duplicate definition of '{}'", sig.name.name)));
                } else {
                    scope.values.insert(sig.name.name.clone(), ValDef::Fn(id));
                }
            }
        }
    }

    fn unknown_type(&mut self, module: &str, name: &Ident) {
        unknown_type(&self.p, self.diags, module, name)
    }

    pub fn resolve_ty(&mut self, module: &str, te: &TypeExpr, gs: &GScope) -> Ty {
        resolve_ty(&self.p, self.diags, module, te, gs)
    }

    // ------------------------------------------------------------------ bodies
    fn resolve_bodies(&mut self) {
        let nfiles = self.p.files.len();
        for fi in 0..nfiles {
            let module = self.p.files[fi].module.clone();
            for ii in 0..self.p.files[fi].items.len() {
                let item = self.p.files[fi].items[ii].clone();
                let mut r = BodyRes { c: self, module: module.clone(), scopes: vec![], loops: 0, recv: false };
                match &item.kind {
                    ItemKind::Fn(f) => {
                        r.push();
                        for p in &f.sig.params {
                            if p.name.name == "self" {
                                r.declare("self", p.id, p.name.span);
                            } else {
                                r.declare(&p.name.name, p.id, p.name.span);
                            }
                        }
                        r.block(&f.body);
                        r.pop();
                    }
                    ItemKind::Test(t) => {
                        r.push();
                        r.block(&t.body);
                        r.pop();
                    }
                    ItemKind::Const(c) => {
                        r.push();
                        r.expr(&c.value);
                        r.pop();
                    }
                    ItemKind::Contract(c) => {
                        let cref = r.c.p.contracts.iter().find(|x| x.loc == (fi, ii)).cloned();
                        r.push();
                        if let Some(cr) = &cref {
                            if let Some(fid) = cr.func {
                                let fd = r.c.p.fns[fid as usize].clone();
                                if let Some(sid) = fd.self_id {
                                    r.declare("self", sid, c.func.span);
                                }
                                for p in &fd.params {
                                    if !(c.ensures && p.mode == Mode::Own) {
                                        r.declare(&p.name, p.id, p.span);
                                    }
                                }
                                if c.ensures {
                                    r.declare("result", cr.result_id, c.func.span);
                                }
                            }
                        }
                        // an unknown function was reported (E112): its parameters are unknown too
                        if cref.as_ref().map(|c| c.func.is_some()).unwrap_or(false) {
                            r.expr(&c.cond);
                        }
                        r.pop();
                    }
                    _ => {}
                }
            }
        }
    }
}

struct BodyRes<'c, 'a> {
    c: &'c mut Collector<'a>,
    module: String,
    scopes: Vec<Vec<(String, NodeId)>>,
    loops: u32,
    /// The expression being resolved is the receiver of `.field` or `.method()`, where an
    /// unknown name is more likely a misspelled module.
    recv: bool,
}

impl<'c, 'a> BodyRes<'c, 'a> {
    fn push(&mut self) {
        self.scopes.push(vec![]);
    }
    fn pop(&mut self) {
        self.scopes.pop();
    }
    fn lookup(&self, name: &str) -> Option<NodeId> {
        for s in self.scopes.iter().rev() {
            if let Some((_, id)) = s.iter().rev().find(|(n, _)| n == name) {
                return Some(*id);
            }
        }
        None
    }
    fn declare(&mut self, name: &str, id: NodeId, span: Span) {
        if name == "_" {
            return;
        }
        if self.lookup(name).is_some() {
            self.c.err(
                Diag::new("E102", span, format!("'{}' is already declared in this function", name))
                    .fix(format!("{} =", name), span)
                    .why("Keel forbids shadowing inside a function; assign with '=' or pick a new name."),
            );
        }
        self.scopes.last_mut().unwrap().push((name.to_string(), id));
    }
    fn binder(&mut self, b: &Binder) {
        self.declare(&b.name.name, b.id, b.name.span);
    }
    fn block(&mut self, b: &Block) {
        self.push();
        for s in &b.stmts {
            self.stmt(s);
        }
        if let Some(t) = &b.tail {
            self.expr(t);
        }
        self.pop();
    }
    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Let { bind, init } => {
                self.expr(init);
                self.binder(bind);
            }
            StmtKind::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            StmtKind::While { cond, body } => {
                self.expr(cond);
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
            }
            StmtKind::For { a, b, iter, body, .. } => {
                self.expr(iter);
                self.push();
                self.binder(a);
                if let Some(b) = b {
                    self.binder(b);
                }
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                self.pop();
            }
            StmtKind::Assert { cond, .. } => self.expr(cond),
            StmtKind::Expr(e) => self.expr(e),
        }
    }
    fn pat(&mut self, p: &Pat) {
        match &p.kind {
            PatKind::Bind(id) => self.declare(&id.name, p.id, id.span),
            PatKind::Variant { args, .. } => {
                for a in args {
                    self.pat(a);
                }
            }
            PatKind::Or(alts) => {
                // bindings in or-patterns are not supported
                for a in alts {
                    if has_bind(a) {
                        self.c.err(Diag::new("E101", a.span, "or-patterns cannot bind variables; use separate arms"));
                    }
                }
            }
            _ => {}
        }
    }
    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Ident(name) => {
                let r = if let Some(id) = self.lookup(name) {
                    Res::Local(id)
                } else if let Some(v) = self.c.p.lookup_value(&self.module, name) {
                    match v {
                        ValDef::Fn(f) => Res::Fn(f),
                        ValDef::Const(c) => Res::Const(c),
                    }
                } else if self.c.p.is_module(name) {
                    Res::Module(name.clone())
                } else if let Some(t) = prim(name) {
                    Res::Prim(t)
                } else {
                    let mut cands: Vec<String> = vec![];
                    for s in &self.scopes {
                        cands.extend(s.iter().map(|(n, _)| n.clone()));
                    }
                    if let Some(s) = self.c.p.modules.get(&self.module) {
                        cands.extend(s.values.keys().cloned());
                    }
                    if let Some(s) = self.c.p.modules.get(PRELUDE) {
                        cands.extend(s.values.keys().filter(|k| !k.starts_with('_')).cloned());
                    }
                    let near = closest(name, cands.iter().map(|s| s.as_str()));
                    if self.recv && near.is_none() {
                        let mods: Vec<String> = self.c.p.modules.keys().filter(|m| m.as_str() != PRELUDE).cloned().collect();
                        if let Some(m) = closest(name, mods.iter().map(|s| s.as_str())) {
                            self.c.err(Diag::new("E106", e.span, format!("unknown module '{}'", name)).fix(m, e.span));
                            self.c.p.res.insert(e.id, Res::Err);
                            return;
                        }
                    }
                    let mut d = Diag::new("E101", e.span, format!("unknown name '{}'", name));
                    let special = match name.as_str() {
                        "println" | "printf" | "puts" | "console" => Some("print".to_string()),
                        "len" => Some("x.len()".to_string()),
                        "nil" | "null" | "None_" => Some("None".to_string()),
                        "this" => Some("self".to_string()),
                        _ => None,
                    };
                    if let Some(s) = special.or(near) {
                        d = d.fix(s, e.span);
                    }
                    self.c.err(d);
                    Res::Err
                };
                self.c.p.res.insert(e.id, r);
            }
            ExprKind::SelfVal => {
                match self.lookup("self") {
                    Some(id) => {
                        self.c.p.res.insert(e.id, Res::Local(id));
                    }
                    None => {
                        self.c.err(Diag::new("E101", e.span, "'self' is only available inside methods"));
                        self.c.p.res.insert(e.id, Res::Err);
                    }
                }
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Byte(_) | ExprKind::Bool(_) | ExprKind::Err | ExprKind::TypePath { .. } => {}
            ExprKind::Break | ExprKind::Continue => {
                if self.loops == 0 {
                    self.c.err(Diag::new("E415", e.span, "break/continue outside a loop"));
                }
            }
            ExprKind::Str(parts) => {
                for p in parts {
                    if let StrPart::Expr(x) = p {
                        self.expr(x);
                    }
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for (_, v) in fields {
                    self.expr(v);
                }
            }
            ExprKind::Field(b, _) => {
                self.recv = matches!(b.kind, ExprKind::Ident(_));
                self.expr(b);
                self.recv = false;
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                for a in args {
                    self.expr(&a.expr);
                }
            }
            ExprKind::MethodCall { recv, args, .. } => {
                self.recv = matches!(recv.kind, ExprKind::Ident(_));
                self.expr(recv);
                self.recv = false;
                for a in args {
                    self.expr(&a.expr);
                }
            }
            ExprKind::Index(a, b) => {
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
            ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Spawn(a) => self.expr(a),
            ExprKind::Binary(_, a, b) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::If { cond, then, els } => {
                self.expr(cond);
                self.block(then);
                if let Some(e) = els {
                    self.expr(e);
                }
            }
            ExprKind::Match { scrut, arms, .. } => {
                self.expr(scrut);
                for a in arms {
                    self.push();
                    self.pat(&a.pat);
                    if let Some(g) = &a.guard {
                        self.expr(g);
                    }
                    self.expr(&a.body);
                    self.pop();
                }
            }
            ExprKind::Block(b) => self.block(b),
            ExprKind::View { bind, src, body, .. } => {
                self.expr(src);
                self.push();
                self.binder(bind);
                self.block(body);
                self.pop();
            }
            ExprKind::Unsafe { body, .. } => self.block(body),
            ExprKind::Return(v) => {
                if let Some(v) = v {
                    self.expr(v);
                }
            }
            ExprKind::VecLit(es) => {
                for x in es {
                    self.expr(x);
                }
            }
            ExprKind::AssignExpr { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
        }
    }
}

fn has_bind(p: &Pat) -> bool {
    match &p.kind {
        PatKind::Bind(_) => true,
        PatKind::Variant { args, .. } => args.iter().any(has_bind),
        PatKind::Or(a) => a.iter().any(has_bind),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::driver::testutil::*;
    use crate::resolve::Res;

    #[test]
    fn locals_functions_and_modules_resolve() {
        let (c, codes) = check_src("fn two() i64 { 2 }\nfn main() {\n  x := two()\n  print(math.sqrt(4.0))\n  print(x)\n}\n");
        assert!(codes.is_empty(), "{:?}", codes);
        let p = &c.program;
        let mut kinds = std::collections::HashSet::new();
        for r in p.res.values() {
            kinds.insert(match r {
                Res::Local(_) => "local",
                Res::Fn(_) => "fn",
                Res::Module(_) => "module",
                Res::Const(_) => "const",
                Res::Prim(_) => "prim",
                Res::Err => "err",
            });
        }
        for k in ["local", "fn", "module"] {
            assert!(kinds.contains(k), "{} missing: {:?}", k, kinds);
        }
        assert!(!kinds.contains("err"));
    }

    #[test]
    fn unknown_names_suggest_the_closest() {
        let (c, codes) = check_src("fn main() {\n  count := 1\n  print(cuont)\n}\n");
        assert_eq!(codes, vec!["E101"]);
        let _ = c;
    }

    #[test]
    fn no_shadowing_and_no_duplicates() {
        assert_eq!(check_src("fn main() {\n  x := 1\n  x := 2\n}\n").1, vec!["E102"]);
        assert_eq!(check_src("fn f() { }\nfn f() { }\nfn main() { }\n").1, vec!["E108"]);
    }

    #[test]
    fn private_names_stay_in_their_module() {
        assert_eq!(check_src("fn main() { print(json._hex4(\"00\", 0)) }\n").1, vec!["E109"]);
        // a module's own private names (and its test file's) are visible
        let (_, codes) = check_with_test("fn _helper() i64 { 1 }\nfn main() { print(_helper()) }\n", Some("test \"h\" {\n  assert _helper() == 1\n}\n"));
        assert!(codes.is_empty(), "{:?}", codes);
    }

    #[test]
    fn tests_and_contracts_live_in_test_files() {
        assert_eq!(check_src("fn f() i64 { 1 }\ntest \"x\" {\n  assert f() == 1\n}\nfn main() { }\n").1, vec!["E502"]);
        let (_, codes) = check_with_test("fn f(x i64) i64 { x }\nfn main() { }\n", Some("f requires x > 0\nf ensures result == x\n"));
        assert!(codes.is_empty(), "{:?}", codes);
        assert_eq!(check_with_test("fn f() i64 { 1 }\nfn main() { }\n", Some("g ensures result > 0\n")).1, vec!["E112"]);
    }

    #[test]
    fn ambiguous_variants_must_be_qualified() {
        let src = "enum A { X, Y }\nenum B { X, Z }\nfn main() {\n  a := A.X\n  b := Z\n}\n";
        assert!(check_src(src).1.is_empty());
        assert_eq!(check_src("enum A { X, Y }\nenum B { X, Z }\nfn main() {\n  a := X\n}\n").1, vec!["E111"]);
    }
}
