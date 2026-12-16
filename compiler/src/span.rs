//! Source files and spans.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub file: u32,
    pub lo: u32,
    pub hi: u32,
}

impl Span {
    pub fn new(file: u32, lo: u32, hi: u32) -> Span {
        Span { file, lo, hi }
    }
    pub fn to(self, other: Span) -> Span {
        Span { file: self.file, lo: self.lo.min(other.lo), hi: self.hi.max(other.hi) }
    }
    pub fn empty_at(self) -> Span {
        Span { file: self.file, lo: self.lo, hi: self.lo }
    }
    pub fn end(self) -> Span {
        Span { file: self.file, lo: self.hi, hi: self.hi }
    }
}

#[derive(Clone, Debug)]
pub struct SourceFile {
    pub path: String,
    pub src: String,
    pub line_starts: Vec<u32>,
    /// Module path, e.g. `net.util`.
    pub module: String,
    pub is_test: bool,
    pub is_std: bool,
}

impl SourceFile {
    pub fn new(path: &str, src: String, module: &str, is_test: bool, is_std: bool) -> SourceFile {
        let mut line_starts = vec![0u32];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i as u32 + 1);
            }
        }
        SourceFile { path: path.to_string(), src, line_starts, module: module.to_string(), is_test, is_std }
    }
    /// 1-based line and column (column counted in bytes).
    pub fn line_col(&self, pos: u32) -> (u32, u32) {
        let line = match self.line_starts.binary_search(&pos) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        (line as u32 + 1, pos - self.line_starts[line] + 1)
    }
    pub fn text(&self, span: Span) -> &str {
        let lo = (span.lo as usize).min(self.src.len());
        let hi = (span.hi as usize).min(self.src.len()).max(lo);
        &self.src[lo..hi]
    }
}

#[derive(Default, Debug, Clone)]
pub struct SourceMap {
    pub files: Vec<SourceFile>,
}

impl SourceMap {
    pub fn add(&mut self, f: SourceFile) -> u32 {
        self.files.push(f);
        (self.files.len() - 1) as u32
    }
    pub fn file(&self, id: u32) -> &SourceFile {
        &self.files[id as usize]
    }
    pub fn text(&self, span: Span) -> &str {
        self.files[span.file as usize].text(span)
    }
    pub fn loc(&self, span: Span) -> String {
        let f = self.file(span.file);
        let (l, c) = f.line_col(span.lo);
        format!("{}:{}:{}", f.path, l, c)
    }
}
