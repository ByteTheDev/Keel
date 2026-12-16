//! Loading sources (standard library plus user files) and running the front-end passes.
use crate::diag::{Diag, Diags};
use crate::parser::{parse_file, IdGen};
use crate::resolve::{self, Program, STD_MODULES};
use crate::span::{SourceFile, SourceMap, Span};

/// The standard library sources, embedded in the compiler.
pub const STD_FILES: &[(&str, &str)] = &[
    ("prelude", include_str!("../std/prelude.kl")),
    ("io", include_str!("../std/io.kl")),
    ("os", include_str!("../std/os.kl")),
    ("fs", include_str!("../std/fs.kl")),
    ("time", include_str!("../std/time.kl")),
    ("fmt", include_str!("../std/fmt.kl")),
    ("math", include_str!("../std/math.kl")),
    ("json", include_str!("../std/json.kl")),
    ("tcp", include_str!("../std/tcp.kl")),
    ("http", include_str!("../std/http.kl")),
    ("db", include_str!("../std/db.kl")),
];

/// One user source file.
#[derive(Clone, Debug)]
pub struct Input {
    pub path: String,
    pub src: String,
    pub module: String,
    pub is_test: bool,
}

impl Input {
    pub fn new(path: &str, src: &str, module: &str, is_test: bool) -> Input {
        Input { path: path.into(), src: src.into(), module: module.into(), is_test }
    }
}

/// Parses the standard library and the inputs and resolves names.
pub fn load(inputs: &[Input], diags: &mut Diags) -> Program {
    let mut sm = SourceMap::default();
    let ids = IdGen::new();
    let mut files = vec![];
    let mut comments = vec![];
    for (m, src) in STD_FILES {
        let fid = sm.add(SourceFile::new(&format!("<std>/{}.kl", m), src.to_string(), m, false, true));
        let r = parse_file(src, fid, m, true, &ids, diags);
        files.push(r.file);
        comments.push(r.comments);
    }
    for inp in inputs {
        let fid = sm.add(SourceFile::new(&inp.path, inp.src.clone(), &inp.module, inp.is_test, false));
        if STD_MODULES.contains(&inp.module.as_str()) || inp.module == resolve::PRELUDE {
            diags.push(Diag::new("E503", Span::new(fid, 0, 0), format!("module '{}' is a standard module name", inp.module)));
        }
        let r = parse_file(&inp.src, fid, &inp.module, false, &ids, diags);
        files.push(r.file);
        comments.push(r.comments);
    }
    resolve::build(sm, files, comments, ids, diags)
}
