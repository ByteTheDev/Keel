//! The C-level intermediate representation produced by lowering.
//!
//! Functions are monomorphic and ownership is explicit: every move, copy, drop, bounds check
//! and lock release is a statement. Expressions are C expression text over named temporaries
//! (side effects are always hoisted into statements, in evaluation order), so the structure
//! that matters to later passes is the statement tree.

#[derive(Clone, Debug, PartialEq)]
pub enum St {
    /// `ty name = init;`
    Decl { ty: String, name: String, init: String },
    /// An expression statement (a call, an assignment, ...).
    Do(String),
    If(String, Vec<St>, Vec<St>),
    /// `for (;;) { body }`
    Loop(Vec<St>),
    /// `for (init; cond; step) { body }`
    For { init: String, cond: String, step: String, body: Vec<St> },
    Break,
    Continue,
    Return(Option<String>),
    Block(Vec<St>),
    /// Marks the C that follows as coming from this Keel position (debug builds only).
    Line(SrcPos),
}

/// A position in Keel source, named by a `#line` directive in a debug build.
#[derive(Clone, Debug, PartialEq)]
pub struct SrcPos {
    /// Absolute path of the `.kl` file, or `<generated>` for code that has no Keel source.
    pub file: String,
    pub line: u32,
}

impl SrcPos {
    pub fn generated() -> SrcPos {
        SrcPos { file: "<generated>".into(), line: 1 }
    }
}

#[derive(Clone, Debug)]
pub struct Func {
    pub name: String,
    pub ret: String,
    pub params: Vec<(String, String)>,
    pub body: Vec<St>,
    pub noreturn: bool,
    /// Keel name, for a comment in the output.
    pub origin: String,
    /// Module that defines it; large programs are compiled one module at a time.
    pub module: String,
    /// Where the function's definition starts, in a debug build.
    pub pos: Option<SrcPos>,
}

#[derive(Default, Debug)]
pub struct Module {
    /// Forward declarations and definitions of types, in dependency order.
    pub types: Vec<String>,
    /// Prototypes of everything below.
    pub protos: Vec<String>,
    /// Type descriptors and glue functions (drop/copy/eq/hash/show/cmp), as C text.
    pub glue: Vec<String>,
    pub fns: Vec<Func>,
    /// Extra C text (spawn argument structs).
    pub extra: Vec<String>,
    /// Name of the Keel entry function and how to report its error, if any.
    pub main: Option<MainKind>,
    /// A debug build: the C names its Keel source with `#line` directives.
    pub debug: bool,
    /// Test functions (name, C function) in tests mode.
    pub tests: Vec<(String, String)>,
    pub uses_db: bool,
    pub uses_net: bool,
    /// Some loop calls `k_axpy_prefix`.
    pub uses_axpy: bool,
    /// C libraries named by `extern "c:lib"` declarations.
    pub links: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum MainKind {
    /// `fn main()`.
    Plain(String),
    /// `fn main() !E`: C function, C result type, statement showing the error `r.u.err`
    /// into `s`, statement dropping `r`.
    Result { func: String, cty: String, show: String, drop: String },
}

impl St {
    /// Visits every statement in the tree.
    pub fn walk<'a>(stmts: &'a [St], f: &mut dyn FnMut(&'a St)) {
        for s in stmts {
            f(s);
            match s {
                St::If(_, a, b) => {
                    St::walk(a, f);
                    St::walk(b, f);
                }
                St::Loop(b) | St::Block(b) | St::For { body: b, .. } => St::walk(b, f),
                _ => {}
            }
        }
    }
}
