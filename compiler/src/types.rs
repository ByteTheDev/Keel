//! Semantic types.
use crate::ast::Mode;

pub type AdtId = u32;
pub type FnId = u32;
pub type TraitId = u32;
pub type ParamId = u32;
pub type ConstId = u32;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum IntK {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
}

impl IntK {
    pub fn name(self) -> &'static str {
        match self {
            IntK::I8 => "i8",
            IntK::I16 => "i16",
            IntK::I32 => "i32",
            IntK::I64 => "i64",
            IntK::U8 => "u8",
            IntK::U16 => "u16",
            IntK::U32 => "u32",
            IntK::U64 => "u64",
        }
    }
    pub fn signed(self) -> bool {
        matches!(self, IntK::I8 | IntK::I16 | IntK::I32 | IntK::I64)
    }
    pub fn bits(self) -> u32 {
        match self {
            IntK::I8 | IntK::U8 => 8,
            IntK::I16 | IntK::U16 => 16,
            IntK::I32 | IntK::U32 => 32,
            IntK::I64 | IntK::U64 => 64,
        }
    }
    pub fn min(self) -> i128 {
        if self.signed() {
            -(1i128 << (self.bits() - 1))
        } else {
            0
        }
    }
    pub fn max(self) -> i128 {
        if self.signed() {
            (1i128 << (self.bits() - 1)) - 1
        } else {
            (1i128 << self.bits()) - 1
        }
    }
    pub fn c(self) -> &'static str {
        match self {
            IntK::I8 => "int8_t",
            IntK::I16 => "int16_t",
            IntK::I32 => "int32_t",
            IntK::I64 => "int64_t",
            IntK::U8 => "uint8_t",
            IntK::U16 => "uint16_t",
            IntK::U32 => "uint32_t",
            IntK::U64 => "uint64_t",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum FloatK {
    F32,
    F64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Opq {
    Conn,
    Listener,
    Db,
    /// A handle owned by a native library, declared with `resource` in the standard library:
    /// its type name and the C function that releases it.
    Native(&'static str, &'static str),
}

impl Opq {
    pub fn name(self) -> &'static str {
        match self {
            Opq::Conn => "Conn",
            Opq::Listener => "Listener",
            Opq::Db => "Db",
            Opq::Native(name, _) => name,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
#[derive(Default)]
pub enum Ty {
    Int(IntK),
    Float(FloatK),
    Bool,
    Str,
    #[default]
    Unit,
    Never,
    Ptr,
    Vec(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Set(Box<Ty>),
    Opt(Box<Ty>),
    Res(Box<Ty>, Box<Ty>),
    Slice(Box<Ty>),
    Lock(Box<Ty>),
    Chan(Box<Ty>),
    Tx(Box<Ty>),
    Task(Box<Ty>),
    Opaque(Opq),
    Fn(Box<FnTy>),
    Adt(AdtId, Vec<Ty>),
    Param(ParamId),
    Var(u32),
    Err,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct FnTy {
    pub params: Vec<(ModeK, Ty)>,
    pub ret: Ty,
    pub effects: u8,
}

/// `Mode` with Ord/Hash for use inside types.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum ModeK {
    Read,
    Mut,
    Own,
}
impl From<Mode> for ModeK {
    fn from(m: Mode) -> ModeK {
        match m {
            Mode::Read => ModeK::Read,
            Mode::Mut => ModeK::Mut,
            Mode::Own => ModeK::Own,
        }
    }
}
impl From<ModeK> for Mode {
    fn from(m: ModeK) -> Mode {
        match m {
            ModeK::Read => Mode::Read,
            ModeK::Mut => Mode::Mut,
            ModeK::Own => Mode::Own,
        }
    }
}

pub const I64: Ty = Ty::Int(IntK::I64);
pub const U8: Ty = Ty::Int(IntK::U8);
pub const F64: Ty = Ty::Float(FloatK::F64);

// effect bits
pub const E_IO: u8 = 1;
pub const E_FS: u8 = 2;
pub const E_NET: u8 = 4;
pub const E_DB: u8 = 8;
pub const E_TIME: u8 = 16;
pub const E_ALLOC: u8 = 32;
pub const E_UNSAFE: u8 = 64;
pub const E_ALL: u8 = 127;
pub const EFFECTS: &[(&str, u8)] = &[("io", E_IO), ("fs", E_FS), ("net", E_NET), ("db", E_DB), ("time", E_TIME), ("alloc", E_ALLOC), ("unsafe", E_UNSAFE)];

pub fn effect_names(bits: u8) -> Vec<&'static str> {
    EFFECTS.iter().filter(|(_, b)| bits & b != 0).map(|(n, _)| *n).collect()
}
/// Any declared effect implies +alloc.
pub fn close_effects(bits: u8) -> u8 {
    if bits != 0 {
        bits | E_ALLOC
    } else {
        0
    }
}

/// Key used to look up methods.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TyKey {
    Adt(AdtId),
    Str,
    Vec,
    Slice,
    Map,
    Set,
    Opt,
    Res,
    Lock,
    Chan,
    Tx,
    Task,
    Int,
    Float,
    Bool,
    Opaque(Opq),
}

impl Ty {
    pub fn key(&self) -> Option<TyKey> {
        Some(match self {
            Ty::Adt(id, _) => TyKey::Adt(*id),
            Ty::Str => TyKey::Str,
            Ty::Vec(_) => TyKey::Vec,
            Ty::Slice(_) => TyKey::Slice,
            Ty::Map(..) => TyKey::Map,
            Ty::Set(_) => TyKey::Set,
            Ty::Opt(_) => TyKey::Opt,
            Ty::Res(..) => TyKey::Res,
            Ty::Lock(_) => TyKey::Lock,
            Ty::Chan(_) => TyKey::Chan,
            Ty::Tx(_) => TyKey::Tx,
            Ty::Task(_) => TyKey::Task,
            Ty::Int(_) => TyKey::Int,
            Ty::Float(_) => TyKey::Float,
            Ty::Bool => TyKey::Bool,
            Ty::Opaque(o) => TyKey::Opaque(*o),
            _ => return None,
        })
    }
    pub fn is_numeric(&self) -> bool {
        matches!(self, Ty::Int(_) | Ty::Float(_))
    }
    pub fn is_err(&self) -> bool {
        matches!(self, Ty::Err)
    }
    pub fn children(&self) -> Vec<&Ty> {
        match self {
            Ty::Vec(a) | Ty::Set(a) | Ty::Opt(a) | Ty::Slice(a) | Ty::Lock(a) | Ty::Chan(a) | Ty::Tx(a) | Ty::Task(a) => vec![a],
            Ty::Map(a, b) | Ty::Res(a, b) => vec![a, b],
            Ty::Adt(_, args) => args.iter().collect(),
            Ty::Fn(f) => {
                let mut v: Vec<&Ty> = f.params.iter().map(|(_, t)| t).collect();
                v.push(&f.ret);
                v
            }
            _ => vec![],
        }
    }
    pub fn any(&self, f: &dyn Fn(&Ty) -> bool) -> bool {
        f(self) || self.children().into_iter().any(|c| c.any(f))
    }
    pub fn has_vars(&self) -> bool {
        self.any(&|t| matches!(t, Ty::Var(_)))
    }
    pub fn has_params(&self) -> bool {
        self.any(&|t| matches!(t, Ty::Param(_)))
    }
    /// Structural map over immediate children.
    pub fn map(&self, f: &mut dyn FnMut(&Ty) -> Ty) -> Ty {
        match self {
            Ty::Vec(a) => Ty::Vec(Box::new(f(a))),
            Ty::Set(a) => Ty::Set(Box::new(f(a))),
            Ty::Opt(a) => Ty::Opt(Box::new(f(a))),
            Ty::Slice(a) => Ty::Slice(Box::new(f(a))),
            Ty::Lock(a) => Ty::Lock(Box::new(f(a))),
            Ty::Chan(a) => Ty::Chan(Box::new(f(a))),
            Ty::Tx(a) => Ty::Tx(Box::new(f(a))),
            Ty::Task(a) => Ty::Task(Box::new(f(a))),
            Ty::Map(a, b) => Ty::Map(Box::new(f(a)), Box::new(f(b))),
            Ty::Res(a, b) => Ty::Res(Box::new(f(a)), Box::new(f(b))),
            Ty::Adt(id, args) => Ty::Adt(*id, args.iter().map(&mut *f).collect()),
            Ty::Fn(ft) => Ty::Fn(Box::new(FnTy { params: ft.params.iter().map(|(m, t)| (*m, f(t))).collect(), ret: f(&ft.ret), effects: ft.effects })),
            t => t.clone(),
        }
    }
    pub fn subst(&self, s: &dyn Fn(ParamId) -> Option<Ty>) -> Ty {
        match self {
            Ty::Param(p) => s(*p).unwrap_or(Ty::Param(*p)),
            t => t.map(&mut |c| c.subst(s)),
        }
    }
}

pub fn subst_list(t: &Ty, params: &[ParamId], args: &[Ty]) -> Ty {
    t.subst(&|p| params.iter().position(|x| *x == p).and_then(|i| args.get(i).cloned()))
}

