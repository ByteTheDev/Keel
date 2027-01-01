//! Lexer: bytes -> tokens, with newline-as-terminator insertion and string interpolation.
use crate::diag::{Diag, Diags};
use crate::span::Span;

#[derive(Clone, Debug, PartialEq)]
pub enum StrPiece {
    Lit(String),
    /// Source span of an interpolated expression (without the braces).
    Expr(Span),
}

#[derive(Clone, Debug, PartialEq)]
pub enum T {
    Ident(String),
    TName(String),
    Int(u128),
    Float(f64),
    Byte(u8),
    Str(Vec<StrPiece>),
    Raw(String),
    // keywords
    Fn,
    Struct,
    Enum,
    Trait,
    Type,
    Match,
    If,
    Else,
    While,
    For,
    In,
    Break,
    Continue,
    Return,
    Mut,
    Own,
    View,
    Spawn,
    Unsafe,
    Reason,
    Extern,
    Test,
    Assert,
    Requires,
    Ensures,
    True,
    False,
    SelfKw,
    // punctuation
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Dot,
    DotDot,
    Colon,
    ColonEq,
    FatArrow,
    ThinArrow,
    ColonColon,
    Question,
    Semi,
    Underscore,
    // operators
    Bang,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Amp,
    Pipe,
    Caret,
    Shl,
    Shr,
    AndAnd,
    OrOr,
    Eq,
    EqEq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    AmpEq,
    PipeEq,
    CaretEq,
    ShlEq,
    ShrEq,
    /// `x++` / `x--`, only at the end of a statement
    PlusPlus,
    MinusMinus,
    /// `a ?? b`, with spaces around it (`??T` is a nested option)
    QQ,
    Newline,
    Eof,
}

// Keep diagnostics and the lexer's string match in sync without scanning
// the keyword table for every identifier.
macro_rules! keywords {
    ($(($word:literal, $token:expr)),* $(,)?) => {
        pub const KEYWORDS: &[(&str, T)] = &[$(($word, $token)),*];

        fn keyword(word: &str) -> Option<T> {
            match word {
                $($word => Some($token),)*
                _ => None,
            }
        }
    };
}

keywords![
    ("fn", T::Fn),
    ("struct", T::Struct),
    ("enum", T::Enum),
    ("trait", T::Trait),
    ("type", T::Type),
    ("match", T::Match),
    ("if", T::If),
    ("else", T::Else),
    ("while", T::While),
    ("for", T::For),
    ("in", T::In),
    ("break", T::Break),
    ("continue", T::Continue),
    ("return", T::Return),
    ("mut", T::Mut),
    ("own", T::Own),
    ("view", T::View),
    ("spawn", T::Spawn),
    ("unsafe", T::Unsafe),
    ("reason", T::Reason),
    ("extern", T::Extern),
    ("test", T::Test),
    ("assert", T::Assert),
    ("requires", T::Requires),
    ("ensures", T::Ensures),
    ("true", T::True),
    ("false", T::False),
    ("self", T::SelfKw),
];

impl T {
    pub fn describe(&self) -> String {
        match self {
            T::Ident(s) | T::TName(s) => format!("'{}'", s),
            T::Int(n) => format!("'{}'", n),
            T::Float(f) => format!("'{}'", f),
            T::Byte(_) => "byte literal".into(),
            T::Str(_) | T::Raw(_) => "string".into(),
            T::Newline => "newline".into(),
            T::Eof => "end of file".into(),
            t => format!("'{}'", t.text()),
        }
    }
    pub fn text(&self) -> &'static str {
        for (k, v) in KEYWORDS {
            if v == self {
                return k;
            }
        }
        match self {
            T::LParen => "(",
            T::RParen => ")",
            T::LBrace => "{",
            T::RBrace => "}",
            T::LBracket => "[",
            T::RBracket => "]",
            T::Comma => ",",
            T::Dot => ".",
            T::DotDot => "..",
            T::Colon => ":",
            T::ColonEq => ":=",
            T::FatArrow => "=>",
            T::ThinArrow => "->",
            T::ColonColon => "::",
            T::Question => "?",
            T::Semi => ";",
            T::Underscore => "_",
            T::Bang => "!",
            T::Plus => "+",
            T::Minus => "-",
            T::Star => "*",
            T::Slash => "/",
            T::Percent => "%",
            T::Amp => "&",
            T::Pipe => "|",
            T::Caret => "^",
            T::Shl => "<<",
            T::Shr => ">>",
            T::AndAnd => "&&",
            T::OrOr => "||",
            T::Eq => "=",
            T::EqEq => "==",
            T::Ne => "!=",
            T::Lt => "<",
            T::Le => "<=",
            T::Gt => ">",
            T::Ge => ">=",
            T::PlusEq => "+=",
            T::MinusEq => "-=",
            T::StarEq => "*=",
            T::SlashEq => "/=",
            T::PercentEq => "%=",
            T::AmpEq => "&=",
            T::PipeEq => "|=",
            T::CaretEq => "^=",
            T::ShlEq => "<<=",
            T::ShrEq => ">>=",
            T::PlusPlus => "++",
            T::MinusMinus => "--",
            T::QQ => "??",
            _ => "?",
        }
    }
    fn can_end(&self) -> bool {
        matches!(
            self,
            T::Ident(_)
                | T::TName(_)
                | T::Int(_)
                | T::Float(_)
                | T::Byte(_)
                | T::Str(_)
                | T::Raw(_)
                | T::RParen
                | T::RBracket
                | T::RBrace
                | T::Question
                | T::PlusPlus
                | T::MinusMinus
                | T::Underscore
                | T::Break
                | T::Continue
                | T::Return
                | T::True
                | T::False
                | T::SelfKw
                // `+unsafe` may end a signature (`extern "c" fn f() i32 +unsafe`)
                | T::Unsafe
                // `>`/`>>` may close type arguments (`x Vec<T>` at the end of a field line)
                | T::Gt
                | T::Shr
        )
    }
    fn continues(&self) -> bool {
        matches!(self, T::Dot | T::AndAnd | T::OrOr | T::QQ | T::Else)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub t: T,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Comment {
    pub span: Span,
    pub text: String,
    /// True if nothing but whitespace precedes the comment on its line.
    pub own_line: bool,
}

pub struct Lexed {
    pub tokens: Vec<Token>,
    pub comments: Vec<Comment>,
}

#[derive(Clone, Copy, PartialEq)]
enum Delim {
    Paren,
    Brace,
}

pub fn lex(src: &str, file: u32, base: u32, diags: &mut Diags) -> Lexed {
    Lexer { s: src.as_bytes(), src, i: 0, file, base, out: vec![], comments: vec![], stack: vec![], pending_nl: None, diags }
        .run()
}

struct Lexer<'a, 'd> {
    s: &'a [u8],
    src: &'a str,
    i: usize,
    file: u32,
    base: u32,
    out: Vec<Token>,
    comments: Vec<Comment>,
    stack: Vec<Delim>,
    pending_nl: Option<u32>,
    diags: &'d mut Diags,
}

impl<'a, 'd> Lexer<'a, 'd> {
    fn sp(&self, lo: usize, hi: usize) -> Span {
        Span::new(self.file, self.base + lo as u32, self.base + hi as u32)
    }
    fn peek(&self, k: usize) -> u8 {
        *self.s.get(self.i + k).unwrap_or(&0)
    }
    /// Nothing but spaces or a comment is left of the statement after `k` more bytes.
    fn ends_stmt(&self, k: usize) -> bool {
        let rest = &self.s[(self.i + k).min(self.s.len())..];
        let n = rest.iter().take_while(|c| matches!(c, b' ' | b'\t' | b'\r')).count();
        matches!(rest.get(n), None | Some(b'\n' | b'}' | b',')) || rest[n..].starts_with(b"//")
    }
    /// The last token is a postfix `!` (unwrap): it directly follows an operand.
    fn postfix_bang_last(&self) -> bool {
        let n = self.out.len();
        n >= 2 && self.out[n - 1].t == T::Bang && self.out[n - 2].t.can_end() && self.out[n - 2].span.hi == self.out[n - 1].span.lo
    }
    fn push(&mut self, t: T, lo: usize, hi: usize) {
        if let Some(nl) = self.pending_nl.take() {
            let significant = !matches!(self.stack.last(), Some(Delim::Paren));
            if significant && (self.out.last().is_some_and(|p| p.t.can_end()) || self.postfix_bang_last()) && !t.continues() {
                let p = nl as usize;
                self.out.push(Token { t: T::Newline, span: self.sp(p, p + 1) });
            }
        }
        self.out.push(Token { t, span: self.sp(lo, hi) });
    }

    fn run(mut self) -> Lexed {
        while self.i < self.s.len() {
            let c = self.s[self.i];
            let lo = self.i;
            match c {
                b'\n' => {
                    if self.pending_nl.is_none() {
                        self.pending_nl = Some(self.i as u32);
                    }
                    self.i += 1;
                }
                b' ' | b'\t' | b'\r' => self.i += 1,
                b'/' if self.peek(1) == b'/' => {
                    let mut j = self.i;
                    while j < self.s.len() && self.s[j] != b'\n' {
                        j += 1;
                    }
                    let line_start = self.src[..self.i].rfind('\n').map_or(0, |p| p + 1);
                    let own_line = self.src[line_start..self.i].trim().is_empty();
                    self.comments.push(Comment {
                        span: self.sp(self.i, j),
                        text: self.src[self.i..j].trim_end().to_string(),
                        own_line,
                    });
                    self.i = j;
                }
                b'"' => self.string(),
                b'`' => {
                    let mut j = self.i + 1;
                    while j < self.s.len() && self.s[j] != b'`' {
                        j += 1;
                    }
                    if j >= self.s.len() {
                        self.diags.push(
                            Diag::new("E002", self.sp(lo, lo + 1), "unterminated raw string")
                                .fix("`", self.sp(self.s.len(), self.s.len())),
                        );
                        let text = self.src[lo + 1..].to_string();
                        self.i = self.s.len();
                        self.push(T::Raw(text), lo, self.i);
                    } else {
                        let text = self.src[lo + 1..j].to_string();
                        self.i = j + 1;
                        self.push(T::Raw(text), lo, self.i);
                    }
                }
                b'\'' => self.byte(),
                b'0'..=b'9' => self.number(),
                c if c == b'_' || c.is_ascii_alphabetic() => {
                    let mut j = self.i;
                    while j < self.s.len() && (self.s[j] == b'_' || self.s[j].is_ascii_alphanumeric()) {
                        j += 1;
                    }
                    let word = &self.src[lo..j];
                    self.i = j;
                    let t = if word == "_" {
                        T::Underscore
                    } else if let Some(k) = keyword(word) {
                        k
                    } else if c.is_ascii_uppercase() {
                        T::TName(word.to_string())
                    } else {
                        T::Ident(word.to_string())
                    };
                    self.push(t, lo, j);
                }
                _ => self.punct(),
            }
        }
        let end = self.s.len();
        if self.pending_nl.is_some() || self.out.last().is_some_and(|t| t.t.can_end()) || self.postfix_bang_last() {
            self.pending_nl = self.pending_nl.or(Some(end as u32));
            // flush a trailing newline if significant
            if let Some(nl) = self.pending_nl.take() {
                if (self.out.last().is_some_and(|p| p.t.can_end()) || self.postfix_bang_last()) && !matches!(self.stack.last(), Some(Delim::Paren)) {
                    let p = nl as usize;
                    self.out.push(Token { t: T::Newline, span: self.sp(p, p) });
                }
            }
        }
        self.out.push(Token { t: T::Eof, span: self.sp(end, end) });
        Lexed { tokens: self.out, comments: self.comments }
    }

    fn punct(&mut self) {
        let lo = self.i;
        let c = self.s[self.i];
        let (c1, c2) = (self.peek(1), self.peek(2));
        let (t, n) = match (c, c1, c2) {
            (b'<', b'<', b'=') => (T::ShlEq, 3),
            (b'>', b'>', b'=') => (T::ShrEq, 3),
            (b'.', b'.', _) => (T::DotDot, 2),
            (b':', b'=', _) => (T::ColonEq, 2),
            (b':', b':', _) => (T::ColonColon, 2),
            (b'=', b'>', _) => (T::FatArrow, 2),
            (b'-', b'>', _) => (T::ThinArrow, 2),
            (b'=', b'=', _) => (T::EqEq, 2),
            (b'!', b'=', _) => (T::Ne, 2),
            (b'<', b'=', _) => (T::Le, 2),
            (b'>', b'=', _) => (T::Ge, 2),
            (b'<', b'<', _) => (T::Shl, 2),
            (b'>', b'>', _) => (T::Shr, 2),
            (b'&', b'&', _) => (T::AndAnd, 2),
            (b'|', b'|', _) => (T::OrOr, 2),
            (b'+', b'=', _) => (T::PlusEq, 2),
            (b'-', b'=', _) => (T::MinusEq, 2),
            (b'*', b'=', _) => (T::StarEq, 2),
            (b'/', b'=', _) => (T::SlashEq, 2),
            (b'%', b'=', _) => (T::PercentEq, 2),
            (b'&', b'=', _) => (T::AmpEq, 2),
            (b'|', b'=', _) => (T::PipeEq, 2),
            (b'^', b'=', _) => (T::CaretEq, 2),
            (b'+', b'+', _) if self.ends_stmt(2) => (T::PlusPlus, 2),
            (b'-', b'-', _) if self.ends_stmt(2) => (T::MinusMinus, 2),
            (b'?', b'?', b' ' | b'\n' | b'\r') if self.i > 0 && self.s[self.i - 1].is_ascii_whitespace() => (T::QQ, 2),
            (b'(', _, _) => (T::LParen, 1),
            (b')', _, _) => (T::RParen, 1),
            (b'{', _, _) => (T::LBrace, 1),
            (b'}', _, _) => (T::RBrace, 1),
            (b'[', _, _) => (T::LBracket, 1),
            (b']', _, _) => (T::RBracket, 1),
            (b',', _, _) => (T::Comma, 1),
            (b'.', _, _) => (T::Dot, 1),
            (b':', _, _) => (T::Colon, 1),
            (b'?', _, _) => (T::Question, 1),
            (b';', _, _) => (T::Semi, 1),
            (b'!', _, _) => (T::Bang, 1),
            (b'+', _, _) => (T::Plus, 1),
            (b'-', _, _) => (T::Minus, 1),
            (b'*', _, _) => (T::Star, 1),
            (b'/', _, _) => (T::Slash, 1),
            (b'%', _, _) => (T::Percent, 1),
            (b'&', _, _) => (T::Amp, 1),
            (b'|', _, _) => (T::Pipe, 1),
            (b'^', _, _) => (T::Caret, 1),
            (b'=', _, _) => (T::Eq, 1),
            (b'<', _, _) => (T::Lt, 1),
            (b'>', _, _) => (T::Gt, 1),
            _ => {
                // unknown character (may be multi-byte UTF-8)
                let ch = self.src[lo..].chars().next().unwrap_or('?');
                let n = ch.len_utf8();
                self.diags.push(Diag::new("E001", self.sp(lo, lo + n), format!("unexpected character '{}'", ch)).fix("", self.sp(lo, lo + n)));
                self.i += n;
                return;
            }
        };
        self.i += n;
        if t == T::Semi && matches!(self.stack.last(), Some(Delim::Paren)) {
            // `[x; n]`
            self.push(t, lo, lo + n);
            return;
        }
        if t == T::Semi {
            // semicolons are tolerated terminators: treat as a newline
            if self.pending_nl.is_none() {
                self.pending_nl = Some(lo as u32);
            }
            return;
        }
        let delim = match t {
            T::LParen | T::LBracket => Some(true),
            T::LBrace => Some(false),
            T::RParen | T::RBracket | T::RBrace => None,
            _ => {
                self.push(t, lo, lo + n);
                return;
            }
        };
        self.push(t, lo, lo + n);
        match delim {
            Some(true) => self.stack.push(Delim::Paren),
            Some(false) => self.stack.push(Delim::Brace),
            None => {
                self.stack.pop();
            }
        }
    }

    fn number(&mut self) {
        let lo = self.i;
        let s = self.s;
        let mut j = self.i;
        let radix = if s[j] == b'0' && j + 1 < s.len() && matches!(s[j + 1], b'x' | b'o' | b'b') {
            let r = match s[j + 1] {
                b'x' => 16,
                b'o' => 8,
                _ => 2,
            };
            j += 2;
            r
        } else {
            10
        };
        let ds = j;
        while j < s.len() && (s[j] == b'_' || (s[j] as char).is_digit(radix) || (radix == 10 && false)) {
            j += 1;
        }
        let mut is_float = false;
        if radix == 10 {
            if j + 1 < s.len() && s[j] == b'.' && s[j + 1].is_ascii_digit() {
                is_float = true;
                j += 1;
                while j < s.len() && (s[j].is_ascii_digit() || s[j] == b'_') {
                    j += 1;
                }
            }
            if j < s.len() && (s[j] == b'e' || s[j] == b'E') {
                let mut k = j + 1;
                if k < s.len() && (s[k] == b'+' || s[k] == b'-') {
                    k += 1;
                }
                if k < s.len() && s[k].is_ascii_digit() {
                    is_float = true;
                    j = k;
                    while j < s.len() && s[j].is_ascii_digit() {
                        j += 1;
                    }
                }
            }
        }
        // trailing identifier characters make the literal invalid (e.g. 12abc, 5u8)
        let mut bad = false;
        while j < s.len() && (s[j].is_ascii_alphanumeric() || s[j] == b'_') {
            j += 1;
            bad = true;
        }
        self.i = j;
        let text: String = self.src[ds..j].chars().filter(|c| *c != '_').collect();
        if bad || text.is_empty() {
            self.diags.push(Diag::new("E004", self.sp(lo, j), format!("invalid number literal '{}'", &self.src[lo..j])));
            self.push(T::Int(0), lo, j);
            return;
        }
        if is_float {
            match text.parse::<f64>() {
                Ok(f) => self.push(T::Float(f), lo, j),
                Err(_) => {
                    self.diags.push(Diag::new("E004", self.sp(lo, j), "invalid float literal"));
                    self.push(T::Float(0.0), lo, j);
                }
            }
        } else {
            match u128::from_str_radix(&text, radix) {
                Ok(n) => self.push(T::Int(n), lo, j),
                Err(_) => {
                    self.diags.push(Diag::new("E004", self.sp(lo, j), "number literal too large"));
                    self.push(T::Int(0), lo, j);
                }
            }
        }
    }

    fn escape(&mut self, out: &mut String) {
        // at backslash
        let lo = self.i;
        let c = self.peek(1);
        self.i += 2;
        match c {
            b'n' => out.push('\n'),
            b't' => out.push('\t'),
            b'r' => out.push('\r'),
            b'0' => out.push('\0'),
            b'\\' => out.push('\\'),
            b'"' => out.push('"'),
            b'\'' => out.push('\''),
            b'{' => out.push('{'),
            b'}' => out.push('}'),
            b'x' => {
                let byte = self.src.get(self.i..self.i + 2)
                    .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match byte {
                    Some(v) => {
                        // \xNN is a raw byte; keep it as a char in the Latin-1 range only if ASCII
                        if v < 0x80 {
                            out.push(v as char);
                        } else {
                            // encode raw byte via private marker: Str holds bytes, so use char from_u32
                            out.push(char::from_u32(0xF0000 + v as u32).unwrap());
                        }
                        self.i += 2;
                    }
                    _ => self.diags.push(Diag::new("E005", self.sp(lo, self.i), "invalid escape '\\x'").fix("\\\\x", self.sp(lo, self.i))),
                }
            }
            b'u' if self.peek(0) == b'{' => {
                let start = self.i + 1;
                let mut j = start;
                while j < self.s.len() && self.s[j].is_ascii_hexdigit() && j - start < 8 {
                    j += 1;
                }
                let ok = u32::from_str_radix(&self.src[start..j], 16).ok().and_then(char::from_u32);
                match ok {
                    Some(ch) if j < self.s.len() && self.s[j] == b'}' => {
                        out.push(ch);
                        self.i = j + 1;
                    }
                    _ => self.diags.push(Diag::new("E005", self.sp(lo, self.i), "invalid unicode escape").fix("\\\\u", self.sp(lo, self.i))),
                }
            }
            _ => {
                let ch = self.src[lo + 1..].chars().next().unwrap_or(' ');
                self.i = lo + 1 + ch.len_utf8();
                self.diags.push(
                    Diag::new("E005", self.sp(lo, self.i), format!("invalid escape '\\{}'", ch)).fix(format!("\\\\{}", ch), self.sp(lo, self.i)),
                );
            }
        }
    }

    fn string(&mut self) {
        let lo = self.i;
        self.i += 1;
        let mut pieces = vec![];
        let mut cur = String::new();
        loop {
            if self.i >= self.s.len() || self.s[self.i] == b'\n' {
                self.diags.push(Diag::new("E002", self.sp(lo, lo + 1), "unterminated string").fix("\"", self.sp(self.i, self.i)));
                break;
            }
            let c = self.s[self.i];
            match c {
                b'"' => {
                    self.i += 1;
                    break;
                }
                b'\\' => self.escape(&mut cur),
                b'{' => {
                    // find the matching close brace
                    let start = self.i + 1;
                    let mut depth = 1;
                    let mut j = start;
                    let mut ok = false;
                    while j < self.s.len() && self.s[j] != b'\n' {
                        match self.s[j] {
                            b'{' => depth += 1,
                            b'}' => {
                                depth -= 1;
                                if depth == 0 {
                                    ok = true;
                                    break;
                                }
                            }
                            quote @ (b'"' | b'\'') => {
                                j += 1;
                                while j < self.s.len() && self.s[j] != quote && self.s[j] != b'\n' {
                                    if self.s[j] == b'\\' {
                                        j += 1;
                                    }
                                    j += 1;
                                }
                            }
                            b'`' => {
                                j += 1;
                                while j < self.s.len() && self.s[j] != b'`' {
                                    j += 1;
                                }
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    if !ok || self.src[start..j].trim().is_empty() {
                        let end = if ok { j + 1 } else { start };
                        self.diags.push(
                            Diag::new("E006", self.sp(self.i, end), if ok { "empty interpolation '{}'" } else { "unterminated interpolation '{'" })
                                .fix("\\{", self.sp(self.i, self.i + 1)),
                        );
                        cur.push('{');
                        self.i += 1;
                        continue;
                    }
                    if !cur.is_empty() {
                        pieces.push(StrPiece::Lit(std::mem::take(&mut cur)));
                    }
                    pieces.push(StrPiece::Expr(self.sp(start, j)));
                    self.i = j + 1;
                }
                _ => {
                    let ch = self.src[self.i..].chars().next().unwrap();
                    cur.push(ch);
                    self.i += ch.len_utf8();
                }
            }
        }
        if !cur.is_empty() || pieces.is_empty() {
            pieces.push(StrPiece::Lit(cur));
        }
        self.push(T::Str(pieces), lo, self.i);
    }

    fn byte(&mut self) {
        let lo = self.i;
        self.i += 1;
        let mut s = String::new();
        if self.peek(0) == b'\\' {
            self.escape(&mut s);
        } else if self.i < self.s.len() {
            let ch = self.src[self.i..].chars().next().unwrap();
            s.push(ch);
            self.i += ch.len_utf8();
        }
        if self.peek(0) != b'\'' {
            self.diags.push(Diag::new("E002", self.sp(lo, self.i), "unterminated byte literal").fix("'", self.sp(self.i, self.i)));
        } else {
            self.i += 1;
        }
        let ch = s.chars().next().unwrap_or('\0');
        let v = if (ch as u32) < 0x80 {
            ch as u32 as u8
        } else if (ch as u32) >= 0xF0000 && (ch as u32) < 0xF0100 {
            (ch as u32 - 0xF0000) as u8
        } else {
            self.diags.push(Diag::new("E004", self.sp(lo, self.i), "byte literals must be ASCII"));
            0
        };
        self.push(T::Byte(v), lo, self.i);
    }
}

/// Converts a lexed string literal (with private-use raw-byte markers) to bytes.
pub fn lit_bytes(s: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let c = ch as u32;
        if (0xF0000..0xF0100).contains(&c) {
            v.push((c - 0xF0000) as u8);
        } else {
            let mut buf = [0u8; 4];
            v.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    fn toks(s: &str) -> Vec<T> {
        let mut d = Diags::default();
        lex(s, 0, 0, &mut d).tokens.into_iter().map(|t| t.t).collect()
    }
    fn codes(s: &str) -> Vec<&'static str> {
        let mut d = Diags::default();
        lex(s, 0, 0, &mut d);
        d.list.iter().map(|d| d.code).collect()
    }
    #[test]
    fn malformed_hex_escapes() {
        for src in [r#""\x🙂""#, r#""\u{1234567🙂}""#, r#""\x+1""#, r#""\u{+41}""#] {
            assert!(codes(src).contains(&"E005"), "{src}");
        }
    }

    #[test]
    fn interpolation_skips_byte_literals() {
        for src in [r#""{'{'}""#, r#""{'}'}""#, r#""{'"'}""#] {
            assert!(codes(src).is_empty(), "{src}");
            assert!(matches!(&toks(src)[0], T::Str(parts) if parts.len() == 1));
        }
    }

    #[test]
    fn basics() {
        assert_eq!(
            toks("x := 5\ny"),
            vec![T::Ident("x".into()), T::ColonEq, T::Int(5), T::Newline, T::Ident("y".into()), T::Newline, T::Eof]
        );
    }
    #[test]
    fn newline_suppressed_in_parens_and_after_ops() {
        let t = toks("f(a,\n b)\nx := a +\n b");
        assert_eq!(t.iter().filter(|t| **t == T::Newline).count(), 2);
    }
    #[test]
    fn newline_continuation() {
        let t = toks("x := a\n  .b()\nif c { } \n else { }");
        assert_eq!(t.iter().filter(|t| **t == T::Newline).count(), 2);
    }
    #[test]
    fn braces_inside_parens_keep_newlines() {
        let t = toks("print(match x {\n A => 1\n B => 2\n})");
        assert_eq!(t.iter().filter(|t| **t == T::Newline).count(), 2 + 1);
    }
    #[test]
    fn numbers() {
        assert_eq!(toks("0xff 1_000 2.5 1e3 0..n")[..6], [T::Int(255), T::Int(1000), T::Float(2.5), T::Float(1000.0), T::Int(0), T::DotDot]);
        assert_eq!(codes("12abc"), vec!["E004"]);
        assert_eq!(toks("5.max(3)")[..3], [T::Int(5), T::Dot, T::Ident("max".into())]);
    }
    #[test]
    fn strings() {
        match &toks("\"a {x} b\"")[0] {
            T::Str(p) => {
                assert_eq!(p.len(), 3);
                assert_eq!(p[0], StrPiece::Lit("a ".into()));
            }
            t => panic!("{:?}", t),
        }
        assert_eq!(codes("\"abc"), vec!["E002"]);
        assert_eq!(codes("\"\\q\""), vec!["E005"]);
        assert_eq!(codes("\"{}\""), vec!["E006"]);
        assert_eq!(toks("`{\"a\": 1}`")[0], T::Raw("{\"a\": 1}".into()));
        assert_eq!(toks("'a'")[0], T::Byte(b'a'));
        assert_eq!(toks("'\\n'")[0], T::Byte(b'\n'));
    }
    #[test]
    fn nested_interpolation_strings() {
        match &toks("\"x {f(\"y\")} z\"")[0] {
            T::Str(p) => assert_eq!(p.len(), 3),
            t => panic!("{:?}", t),
        }
    }
    #[test]
    fn keywords_and_types() {
        assert_eq!(toks("fn Foo _ _x")[..4], [T::Fn, T::TName("Foo".into()), T::Underscore, T::Ident("_x".into())]);
    }
    #[test]
    fn semicolons_are_terminators() {
        let t = toks("a; b");
        assert_eq!(t, vec![T::Ident("a".into()), T::Newline, T::Ident("b".into()), T::Newline, T::Eof]);
    }
    #[test]
    fn unexpected_char() {
        assert_eq!(codes("a @ b"), vec!["E001"]);
    }
}
