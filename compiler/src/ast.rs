//! Abstract syntax tree.
use crate::span::Span;
use std::sync::Arc;

pub type NodeId = u32;

#[derive(Clone, Debug, PartialEq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Read,
    Mut,
    Own,
}

impl Mode {
    pub fn marker(self) -> &'static str {
        match self {
            Mode::Read => "",
            Mode::Mut => "mut ",
            Mode::Own => "own ",
        }
    }
}

#[derive(Clone, Debug)]
pub struct File {
    pub file: u32,
    pub module: String,
    /// Shared, so that passes can hold an item while they change the program around it.
    pub items: Vec<Arc<Item>>,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub kind: ItemKind,
    pub span: Span,
    pub doc: Option<String>,
}

#[derive(Clone, Debug)]
pub enum ItemKind {
    Fn(FnDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Trait(TraitDecl),
    Alias(AliasDecl),
    Const(ConstDecl),
    Extern(ExternDecl),
    Test(TestDecl),
    Contract(ContractDecl),
}

#[derive(Clone, Debug)]
pub struct GParam {
    pub name: Ident,
    pub bounds: Vec<Ident>,
}

/// Owner of a method: `Stack<T>` in `fn Stack<T>.push`. In std files type arguments may be
/// concrete types (`Vec<u8>`), in which case `params` holds the pattern.
#[derive(Clone, Debug)]
pub struct Owner {
    pub name: Ident,
    pub args: Vec<TypeExpr>,
    pub gparams: Vec<GParam>,
}

#[derive(Clone, Debug)]
pub struct FnSig {
    pub name: Ident,
    pub owner: Option<Owner>,
    pub generics: Vec<GParam>,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub err: Option<TypeExpr>,
    pub effects: Vec<Ident>,
    pub span: Span,
    /// span just after the signature (where `+effect` would be inserted)
    pub end: Span,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub id: NodeId,
    pub mode: Mode,
    pub name: Ident,
    /// None for `self`
    pub ty: Option<TypeExpr>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct FnDecl {
    pub sig: FnSig,
    pub body: Block,
}

#[derive(Clone, Debug)]
pub struct StructDecl {
    pub name: Ident,
    pub generics: Vec<GParam>,
    pub fields: Vec<(Ident, TypeExpr)>,
}

#[derive(Clone, Debug)]
pub struct EnumDecl {
    pub name: Ident,
    pub generics: Vec<GParam>,
    pub variants: Vec<(Ident, Vec<TypeExpr>)>,
}

#[derive(Clone, Debug)]
pub struct TraitDecl {
    pub name: Ident,
    pub methods: Vec<FnSig>,
}

#[derive(Clone, Debug)]
pub struct AliasDecl {
    pub name: Ident,
    pub generics: Vec<GParam>,
    pub ty: TypeExpr,
    /// `resource Name drop c_fn` (standard library only): an owned native handle and the C
    /// function that releases it.
    pub resource: Option<Ident>,
}

#[derive(Clone, Debug)]
pub struct ConstDecl {
    pub name: Ident,
    pub value: Expr,
}

#[derive(Clone, Debug)]
pub struct ExternDecl {
    pub abi: String,
    pub sig: FnSig,
}

#[derive(Clone, Debug)]
pub struct TestDecl {
    pub name: String,
    pub body: Block,
}

#[derive(Clone, Debug)]
pub struct ContractDecl {
    pub owner: Option<Ident>,
    pub func: Ident,
    pub ensures: bool,
    pub cond: Expr,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypeExpr {
    Named { module: Option<Ident>, name: Ident, args: Vec<TypeExpr>, span: Span },
    Unit(Span),
    Opt(Box<TypeExpr>, Span),
    Slice(Box<TypeExpr>, Span),
    Fn { params: Vec<(Mode, TypeExpr)>, ret: Option<Box<TypeExpr>>, err: Option<Box<TypeExpr>>, effects: Vec<Ident>, span: Span },
}

impl TypeExpr {
    pub fn span(&self) -> Span {
        match self {
            TypeExpr::Named { span, .. } | TypeExpr::Unit(span) | TypeExpr::Opt(_, span) | TypeExpr::Slice(_, span) | TypeExpr::Fn { span, .. } => *span,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    Xor,
    Shl,
    Shr,
}

#[derive(Clone, Debug)]
pub struct Binder {
    pub id: NodeId,
    pub name: Ident,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Let { bind: Binder, init: Expr },
    Assign { op: AssignOp, target: Expr, value: Expr },
    While { cond: Expr, body: Block },
    For { a: Binder, b: Option<Binder>, own: bool, iter: Expr, body: Block },
    Assert { cond: Expr, src: String },
    Expr(Expr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl BinOp {
    pub fn text(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::And => "&&",
            BinOp::Or => "||",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
        }
    }
    pub fn is_cmp(self) -> bool {
        matches!(self, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
    }
}

impl AssignOp {
    pub fn bin(self) -> Option<BinOp> {
        Some(match self {
            AssignOp::Set => return None,
            AssignOp::Add => BinOp::Add,
            AssignOp::Sub => BinOp::Sub,
            AssignOp::Mul => BinOp::Mul,
            AssignOp::Div => BinOp::Div,
            AssignOp::Rem => BinOp::Rem,
            AssignOp::And => BinOp::BitAnd,
            AssignOp::Or => BinOp::BitOr,
            AssignOp::Xor => BinOp::BitXor,
            AssignOp::Shl => BinOp::Shl,
            AssignOp::Shr => BinOp::Shr,
        })
    }
    pub fn text(self) -> &'static str {
        match self {
            AssignOp::Set => "=",
            o => match o.bin().unwrap() {
                BinOp::Add => "+=",
                BinOp::Sub => "-=",
                BinOp::Mul => "*=",
                BinOp::Div => "/=",
                BinOp::Rem => "%=",
                BinOp::BitAnd => "&=",
                BinOp::BitOr => "|=",
                BinOp::BitXor => "^=",
                BinOp::Shl => "<<=",
                _ => ">>=",
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub mode: Mode,
    pub mode_span: Option<Span>,
    pub expr: Expr,
}

#[derive(Clone, Debug)]
pub enum StrPart {
    Lit(String),
    Expr(Expr),
}

#[derive(Clone, Debug)]
pub struct Arm {
    pub pat: Pat,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Pat {
    pub id: NodeId,
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum PatKind {
    Wild,
    Bind(Ident),
    Int(i128),
    Byte(u8),
    Str(String),
    Bool(bool),
    Variant { enum_name: Option<Ident>, name: Ident, args: Vec<Pat> },
    Or(Vec<Pat>),
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub id: NodeId,
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(u128),
    Float(f64),
    Byte(u8),
    Bool(bool),
    Str(Vec<StrPart>),
    Ident(String),
    SelfVal,
    /// `Vec<i64>`, `Shape`, `Shape.Circle`, `Circle`, `json.Json`
    TypePath { module: Option<Ident>, name: Ident, args: Vec<TypeExpr>, variant: Option<Ident> },
    StructLit { module: Option<Ident>, name: Ident, args: Vec<TypeExpr>, fields: Vec<(Ident, Expr)> },
    Field(Box<Expr>, Ident),
    Call { callee: Box<Expr>, args: Vec<Arg> },
    MethodCall { recv: Box<Expr>, name: Ident, args: Vec<Arg> },
    Index(Box<Expr>, Box<Expr>),
    Range(Option<Box<Expr>>, Option<Box<Expr>>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Try(Box<Expr>),
    If { cond: Box<Expr>, then: Block, els: Option<Box<Expr>> },
    /// `match own x` moves the scrutinee; `match mut x` binds payloads as mutable places.
    Match { own: bool, mutable: bool, scrut: Box<Expr>, arms: Vec<Arm> },
    Block(Block),
    View { mutable: bool, bind: Binder, src: Box<Expr>, body: Block },
    Spawn(Box<Expr>),
    Unsafe { body: Block, reason: Option<String> },
    Return(Option<Box<Expr>>),
    Break,
    Continue,
    VecLit(Vec<Expr>),
    /// An assignment used as a match-arm body.
    AssignExpr { op: AssignOp, target: Box<Expr>, value: Box<Expr> },
    Err,
}

impl Expr {
    pub fn is_place(&self) -> bool {
        match &self.kind {
            ExprKind::Ident(_) | ExprKind::SelfVal => true,
            ExprKind::Field(b, _) => b.is_place() || matches!(b.kind, ExprKind::Ident(_)),
            ExprKind::Index(b, i) => !matches!(i.kind, ExprKind::Range(..)) && b.is_place(),
            _ => false,
        }
    }
}
