//! Diagnostics: one-line and JSON rendering, and the error-code catalog.
use crate::span::{SourceMap, Span};

#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    pub edit: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Diag {
    pub code: &'static str,
    pub span: Span,
    pub msg: String,
    pub why: String,
    pub fix: Option<Fix>,
}

impl Diag {
    pub fn new(code: &'static str, span: Span, msg: impl Into<String>) -> Diag {
        Diag { code, span, msg: msg.into(), why: why(code).to_string(), fix: None }
    }
    pub fn fix(mut self, edit: impl Into<String>, span: Span) -> Diag {
        self.fix = Some(Fix { edit: edit.into(), span });
        self
    }
    pub fn why(mut self, w: impl Into<String>) -> Diag {
        self.why = w.into();
        self
    }
    pub fn render(&self, sm: &SourceMap) -> String {
        let mut s = format!("{} {} {}", self.code, sm.loc(self.span), self.msg);
        if let Some(f) = &self.fix {
            s.push_str(" | fix: ");
            if f.edit.is_empty() {
                s.push_str("delete it");
            } else {
                // one line per diagnostic: newlines in an edit are shown escaped
                s.push_str(&f.edit.replace('\n', "\\n"));
            }
        }
        s
    }
    pub fn render_json(&self, sm: &SourceMap) -> String {
        let f = sm.file(self.span.file);
        let (line, col) = f.line_col(self.span.lo);
        let mut s = format!(
            "{{\"code\":\"{}\",\"file\":{},\"line\":{},\"col\":{},\"msg\":{},\"why\":{},\"fix\":",
            self.code,
            json_str(&f.path),
            line,
            col,
            json_str(&self.msg),
            json_str(&self.why)
        );
        match &self.fix {
            None => s.push_str("null"),
            Some(fx) => {
                let ff = sm.file(fx.span.file);
                let (l1, c1) = ff.line_col(fx.span.lo);
                let (l2, c2) = ff.line_col(fx.span.hi);
                s.push_str(&format!(
                    "{{\"edit\":{},\"range\":{{\"line\":{},\"col\":{},\"end_line\":{},\"end_col\":{}}}}}",
                    json_str(&fx.edit),
                    l1,
                    c1,
                    l2,
                    c2
                ));
            }
        }
        s.push('}');
        s
    }
}

pub fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            '\r' => o.push_str("\\r"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Collects diagnostics; de-duplicates identical (code, span) pairs.
#[derive(Default, Debug)]
pub struct Diags {
    pub list: Vec<Diag>,
}

impl Diags {
    pub fn push(&mut self, d: Diag) {
        if !self.list.iter().any(|x| x.code == d.code && x.span == d.span) {
            self.list.push(d);
        }
    }
    pub fn has_errors(&self) -> bool {
        !self.list.is_empty()
    }
    pub fn len(&self) -> usize {
        self.list.len()
    }
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
    pub fn sorted(&self) -> Vec<Diag> {
        let mut v = self.list.clone();
        v.sort_by_key(|d| (d.span.file, d.span.lo, d.code));
        v
    }
}

/// Every error code, with its one-sentence explanation ("why").
pub const CATALOG: &[(&str, &str)] = &[
    ("E001", "This character is not part of Keel's syntax."),
    ("E002", "A string literal must end with a closing quote on the same line (raw backtick strings may span lines)."),
    ("E003", "The parser expected a different token here."),
    ("E004", "Number literals are decimal, 0x hex, 0o octal or 0b binary digits, optionally separated by _."),
    ("E005", "Only the escapes \\n \\t \\r \\0 \\\\ \\\" \\{ \\} \\xNN and \\u{N} are recognized."),
    ("E006", "Inside \"...\" a { starts an interpolated expression; write \\{ for a literal brace or use a `raw` string."),
    ("E007", "Keel declares locals with `name := value`; there is no let/var."),
    ("E008", "The return type follows the parameter list directly: fn f(x i64) i64."),
    ("E009", "Parameters and fields are written `name Type`, without a colon."),
    ("E010", "Keel paths use '.', e.g. Shape.Circle or json.parse."),
    ("E011", "Keel has no & borrows: read-only borrowing is the default, mutation is written `mut x`."),
    ("E012", "Comparisons are non-associative; combine them with &&."),
    ("E013", "Ranges a..b may only appear in for loops, view sources and [ ] indexing."),
    ("E101", "Every name must be declared before use: locals with :=, items at top level, modules by file name."),
    ("E102", "Keel forbids shadowing inside a function so that `x := ...` can never silently hide an outer x."),
    ("E103", "The type is not defined in this module, the prelude, or the named module."),
    ("E104", "The struct does not declare this field."),
    ("E105", "No method with this name exists for the receiver's type."),
    ("E106", "Modules are files: src/a/b.kl is module a.b."),
    ("E107", "Types, traits and variants start with an uppercase letter; values, functions, fields and modules with a lowercase letter or _."),
    ("E108", "A name can be defined only once per module."),
    ("E109", "Names starting with _ are private to their module and its test file."),
    ("E110", "The enum does not declare this variant."),
    ("E111", "Several enums in scope have a variant with this name; qualify it with the enum name."),
    ("E112", "Tests and contracts must refer to functions of the module they test."),
    ("E201", "A borrowed value belongs to the caller (or to the viewed container); it can be read but not moved."),
    ("E202", "Read-only parameters and views cannot be modified; declare the parameter `mut` to modify the caller's value in place."),
    ("E203", "Passing a value to a `mut` parameter lets the callee modify it; the caller must say so with `mut x`."),
    ("E204", "After a value is moved, the variable is empty until it is reassigned."),
    ("E205", "Only Copy types (scalars and plain-data structs) are copied implicitly; other values need an explicit .copy() (O(1) for Str/Vec/Map/Set)."),
    ("E206", "Passing a named value to an `own` parameter moves it; the caller must say so with `own x`."),
    ("E207", "A value lent as `mut` must not be visible through another argument of the same call."),
    ("E208", "While a value is viewed (or iterated, or matched by reference) it cannot be modified or moved."),
    ("E209", "Slices and views are borrowed; they cannot be stored, returned or outlive their block."),
    ("E210", "Moving out of a field or element would leave a hole in the containing value."),
    ("E211", "Threads may only receive owned values, so no data is shared mutably between threads."),
    ("E212", "Call-site markers must match the parameter's declared mode."),
    ("E215", "A `mut` argument must name storage that the callee can modify."),
    ("E301", "Functions are pure unless they declare effects; calling an effectful function requires declaring the same effect."),
    ("E302", "An unsafe block must be inside a function that declares +unsafe, so the effect is visible to callers and to keel audit."),
    ("E303", "C functions can violate memory safety, so they may only be called inside unsafe { } reason \"...\"."),
    ("E304", "Contracts are checked at runtime in tests and must not have side effects."),
    ("E305", "The effects are io, fs, net, db, time, alloc and unsafe."),
    ("E306", "Every unsafe block records why it is sound; keel audit prints the reasons."),
    ("E401", "The value's type does not match the type required here."),
    ("E402", "Calls must pass exactly the declared parameters."),
    ("E403", "A match must handle every possible value of the scrutinee."),
    ("E404", "`?` returns early with None or Err, so the function must return an option or a result."),
    ("E405", "Locals are inferred from their initializer; empty collections need their element type."),
    ("E406", "Only functions and function values can be called."),
    ("E407", "Generic arguments must provide everything the bound requires."),
    ("E408", "Keel never converts numbers implicitly; convert with the target type name, e.g. i64(x)."),
    ("E409", "An if used as a value needs an else branch."),
    ("E410", "Struct literals must initialize every field."),
    ("E411", "`?` converts an error only into an identical type or an enum with exactly one variant wrapping it."),
    ("E412", "Ignoring a result would silently drop an error."),
    ("E413", "Resources (tasks, connections, listeners, databases) have a single owner and cannot be copied."),
    ("E414", "Keel has no operator overloading; operators work on numbers, bool, and + on Str."),
    ("E415", "break and continue only work inside while and for loops."),
    ("E416", "A function with a return type must produce a value on every path."),
    ("E417", "Conditions must be bool; Keel has no truthiness."),
    ("E418", "Only variables, fields and elements can be assigned."),
    ("E419", "Only Vec, Map, Str and slices can be indexed; only structs have fields."),
    ("E420", "Generic types must be given exactly their declared number of type arguments."),
    ("E421", "Options must be unwrapped before use."),
    ("E422", "to_state and restored need plain data of a known type: no handles, fns, slices, ptr, Error or type parameters."),
    ("E501", "A program needs an entry point."),
    ("E502", "Tests and contracts belong in the sibling *.test.kl file."),
    ("E503", "Standard module names are reserved."),
    ("E504", "Only the C ABI is supported."),
    ("E505", "A module name is its file stem, so two files with the same stem clash."),
    ("E506", "Only C-compatible types cross the C boundary."),
];

pub fn why(code: &str) -> &'static str {
    CATALOG.iter().find(|(c, _)| *c == code).map(|(_, w)| *w).unwrap_or("")
}

/// Levenshtein distance for "did you mean" suggestions.
/// Optimal-string-alignment distance: insertions, deletions, substitutions and adjacent
/// transpositions (`cuont` -> `count`) each cost 1.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (n, m) = (a.len(), b.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let c = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + c);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[n][m]
}

pub fn closest<'a>(name: &str, cands: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut best: Option<(usize, &str)> = None;
    for c in cands {
        if c == name {
            continue;
        }
        let d = edit_distance(&name.to_lowercase(), &c.to_lowercase());
        let lim = (name.len().max(2) / 3).clamp(1, 3);
        if d <= lim && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, c));
        }
    }
    best.map(|(_, c)| c.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::span::{SourceFile, SourceMap, Span};

    #[test]
    fn osa_distance_counts_transpositions_once() {
        assert_eq!(edit_distance("cuont", "count"), 1);
        assert_eq!(edit_distance("abc", "abc"), 0);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(closest("lenn", ["len", "push", "pop"]), Some("len".to_string()));
        assert_eq!(closest("zzz", ["len", "push"]), None);
    }

    fn sm() -> SourceMap {
        let mut sm = SourceMap::default();
        sm.add(SourceFile::new("a.kl", "fn main() {\n  x\n}\n".to_string(), "main", false, false));
        sm
    }

    #[test]
    fn one_line_rendering() {
        let d = Diag::new("E501", Span::new(0, 0, 0), "no fn main").fix("\nfn main() { }\n", Span::new(0, 17, 17));
        assert_eq!(d.render(&sm()), "E501 a.kl:1:1 no fn main | fix: \\nfn main() { }\\n");
        let d = Diag::new("E101", Span::new(0, 14, 15), "unknown name 'x'");
        assert_eq!(d.render(&sm()), "E101 a.kl:2:3 unknown name 'x'");
    }

    #[test]
    fn json_rendering_escapes_and_has_every_key() {
        let d = Diag::new("E101", Span::new(0, 14, 15), "unknown name \"x\"").fix("y", Span::new(0, 14, 15));
        let j = d.render_json(&sm());
        assert!(j.starts_with("{\"code\":\"E101\",\"file\":\"a.kl\",\"line\":2,\"col\":3,"), "{}", j);
        assert!(j.contains("\"msg\":\"unknown name \\\"x\\\"\""), "{}", j);
        assert!(j.contains("\"fix\":{\"edit\":\"y\",\"range\":{\"line\":2,\"col\":3,\"end_line\":2,\"end_col\":4}}"), "{}", j);
        let none = Diag::new("E108", Span::new(0, 0, 2), "dup").render_json(&sm());
        assert!(none.contains("\"fix\":null"), "{}", none);
    }

    #[test]
    fn every_code_has_an_explanation() {
        for (code, why) in CATALOG {
            assert!(code.starts_with('E') && code.len() == 4 && !why.is_empty());
        }
        assert!(!super::why("E204").is_empty());
    }
}
