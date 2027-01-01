//! `keel fmt`: the one canonical layout.
//!
//! The formatter keeps the author's line breaks (statements are newline-terminated, so line
//! breaks carry meaning) and normalizes everything else:
//! * indentation: 2 spaces per open `{`, `(` or `[` (one level per line, however many open on
//!   it), plus one level for a continuation line (starting with `.`, `&&`, `||`, or after a
//!   line that ends in a binary operator);
//! * spacing between tokens (`f(a, b)`, `x := -y`, `Vec<i64>`, `P{x: 1}`, `if c { x }`,
//!   `fn f() ?T !E`, `0..n`, `[]u8`, `{}` for empty braces);
//! * blank lines: at most one in a row, none right after `{` or before `}`, none at the start;
//! * a `;` between two statements on a line becomes a line break, and the braces around them
//!   open onto lines of their own (`--compact` only breaks at the `;`);
//! * comments keep their text; a trailing comment is separated by one space;
//! * no trailing whitespace, exactly one final newline.
//!
//! The result is re-lexed and must give the same tokens and comments as the input; otherwise
//! formatting fails and the file is left alone.
use crate::diag::Diags;
use std::borrow::Cow;
use crate::lexer::{lex, Token, T};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Role {
    Word,
    OpenParen,
    OpenBracket,
    CloseParen,
    CloseBracket,
    /// `]` of an empty `[]` (slice type prefix or empty list)
    CloseEmptyBracket,
    GenOpen,
    GenClose,
    BlockOpen,
    BlockClose,
    LitOpen,
    LitClose,
    Unary,
    PostfixQ,
    Dot,
    DotDot,
    Comma,
    Colon,
    Bin,
    Other,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Open {
    Paren,
    Bracket,
    Block,
    Lit,
    Gen,
}

struct Frame {
    kind: Open,
    /// indent of the line the opener is on
    line_indent: usize,
}

fn is_operand_end(r: Role, t: &T) -> bool {
    matches!(r, Role::Word | Role::CloseParen | Role::CloseBracket | Role::CloseEmptyBracket | Role::GenClose | Role::LitClose | Role::PostfixQ | Role::BlockClose)
        && !is_keyword_word(t)
}

/// Keywords after which an operand starts (so `-`/`!` after them is unary).
fn is_keyword_word(t: &T) -> bool {
    matches!(
        t,
        T::Return
            | T::If
            | T::Else
            | T::While
            | T::For
            | T::In
            | T::Match
            | T::Assert
            | T::Mut
            | T::Own
            | T::View
            | T::Spawn
            | T::Requires
            | T::Ensures
            | T::Fn
            | T::Struct
            | T::Enum
            | T::Trait
            | T::Type
            | T::Unsafe
            | T::Reason
            | T::Extern
            | T::Test
    )
}

fn is_binop(t: &T) -> bool {
    matches!(
        t,
        T::Plus
            | T::Minus
            | T::Star
            | T::Slash
            | T::Percent
            | T::Amp
            | T::Pipe
            | T::Caret
            | T::Shl
            | T::Shr
            | T::AndAnd
            | T::OrOr
            | T::Eq
            | T::EqEq
            | T::Ne
            | T::Lt
            | T::Le
            | T::Gt
            | T::Ge
            | T::ColonEq
            | T::FatArrow
            | T::ThinArrow
            | T::PlusEq
            | T::MinusEq
            | T::StarEq
            | T::SlashEq
            | T::PercentEq
            | T::AmpEq
            | T::PipeEq
            | T::CaretEq
            | T::ShlEq
            | T::ShrEq
            | T::QQ
    )
}

fn type_start(t: Option<&T>) -> bool {
    matches!(t, Some(T::TName(_) | T::Ident(_) | T::LBracket | T::Question | T::LParen | T::Fn))
}

/// Is the `<` at `i` the start of type arguments? It must follow a type name (or a generic
/// fn's name) and be closed by a matching `>` with only type syntax in between.
fn generic_open(toks: &[&Token], i: usize, fn_name: bool) -> bool {
    let prev = if i > 0 { Some(&toks[i - 1].t) } else { None };
    let ok_prev = matches!(prev, Some(T::TName(_))) || (matches!(prev, Some(T::Ident(_))) && fn_name);
    if !ok_prev || !type_start(toks.get(i + 1).map(|t| &t.t)) {
        return false;
    }
    let mut depth: i32 = 0;
    for t in &toks[i..] {
        match &t.t {
            T::Lt => depth += 1,
            T::Gt => depth -= 1,
            T::Shr => depth -= 2,
            T::TName(_) | T::Ident(_) | T::Comma | T::Question | T::LBracket | T::RBracket | T::LParen | T::RParen | T::Colon | T::Plus | T::Fn | T::Mut | T::Own | T::Bang | T::Dot => {}
            _ => return false,
        }
        if depth <= 0 {
            return true;
        }
    }
    false
}

enum Elem<'a> {
    Tok(usize, &'a Token),
    Comment(&'a crate::lexer::Comment),
}

/// Formats a source file that lexes and parses cleanly. Returns None if the result would not
/// be token-for-token equivalent (a formatter bug; the caller keeps the original).
pub fn format(src: &str) -> Option<String> {
    checked(src, false)
}

/// Compact prompt representation. Keep line boundaries and literal text intact.
pub fn compact(src: &str) -> Option<String> {
    checked(src, true)
}

fn checked(src: &str, compact: bool) -> Option<String> {
    let out = layout(&split_statements(src, compact), compact);
    same_tokens(src, &out).then_some(out)
}

/// A `;` ends a statement but is not kept, so where one separates two statements on a line, it
/// becomes a line break. Unless compacting, the braces around it open onto lines of their own.
fn split_statements(src: &str, compact: bool) -> Cow<'_, str> {
    let mut d = Diags::default();
    let toks = lex(src, 0, 0, &mut d).tokens;
    let same_line = |a: usize, b: usize| !src[a..b].contains('\n');
    // open braces as (token index, whether a split is inside)
    let mut braces: Vec<(usize, bool)> = vec![];
    let mut semis = vec![];
    let mut breaks = vec![];
    for (i, t) in toks.iter().enumerate() {
        match t.t {
            T::LBrace => braces.push((i, false)),
            T::RBrace => {
                if let Some((open, true)) = braces.pop() {
                    let (after, before) = (toks[open].span.hi as usize, t.span.lo as usize);
                    if !compact && same_line(after, toks[open + 1].span.lo as usize) {
                        breaks.push(after);
                    }
                    if !compact && same_line(toks[i - 1].span.hi as usize, before) {
                        breaks.push(before);
                    }
                }
            }
            T::Newline if src.as_bytes().get(t.span.lo as usize) == Some(&b';') => {
                let next = &toks[i + 1];
                if !matches!(next.t, T::RBrace | T::Eof) && same_line(t.span.lo as usize, next.span.lo as usize) {
                    semis.push(t.span.lo as usize);
                    braces.iter_mut().for_each(|b| b.1 = true);
                }
            }
            _ => {}
        }
    }
    if semis.is_empty() {
        return Cow::Borrowed(src);
    }
    let mut out = src.to_string();
    // from the end, so that earlier offsets stay where they are
    let mut edits: Vec<(usize, usize)> = semis.into_iter().map(|p| (p, 1)).chain(breaks.into_iter().map(|p| (p, 0))).collect();
    edits.sort_unstable_by(|a, b| b.cmp(a));
    for (at, len) in edits {
        out.replace_range(at..at + len, "\n");
    }
    Cow::Owned(out)
}

fn compact_space(prev: &Token, next: &Token, src: &str) -> bool {
    // The lexer requires spaces around ?? and the parser uses adjacency for unwrap.
    if prev.t == T::QQ || next.t == T::QQ { return true; }
    if next.t == T::Bang { return prev.span.hi != next.span.lo; }
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let a = src.as_bytes()[prev.span.hi as usize - 1];
    let b = src.as_bytes()[next.span.lo as usize];
    (word(a) && word(b)) || matches!((a, b),
        (b'/', b'/') | (b'>', b'>' | b'=') | (b'<', b'<' | b'=') | (b'!', b'=')
        | (b'-', b'-' | b'>') | (b'+', b'+') | (b'&', b'&') | (b'|', b'|') | (b'?', b'?'))
}

fn layout(src: &str, compact: bool) -> String {
    let mut d = Diags::default();
    let lx = lex(src, 0, 0, &mut d);
    let toks: Vec<&Token> = lx.tokens.iter().filter(|t| !matches!(t.t, T::Newline | T::Eof)).collect();
    // line number of every byte offset
    let mut line_starts = vec![0usize];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            line_starts.push(i + 1);
        }
    }
    let line_of = |off: u32| -> usize { line_starts.partition_point(|&s| s <= off as usize) - 1 };
    // merge tokens and comments in source order
    let mut elems: Vec<(u32, u32, Elem)> = vec![];
    for (i, t) in toks.iter().enumerate() {
        elems.push((t.span.lo, t.span.hi, Elem::Tok(i, t)));
    }
    for c in &lx.comments {
        elems.push((c.span.lo, c.span.hi, Elem::Comment(c)));
    }
    elems.sort_by_key(|e| e.0);

    let text = |t: &Token| &src[t.span.lo as usize..t.span.hi as usize];
    let mut out = String::new();
    let mut stack: Vec<Frame> = vec![];
    // stack depth at which the next `{` opens a block (after if/while/fn headers, ...)
    let mut ns_pending: Option<usize> = None;
    let mut roles: Vec<Role> = vec![Role::Other; toks.len()];
    // stack depths of the `fn` signatures being read; `+` there marks an effect (`+io`)
    let mut sigs: Vec<usize> = vec![];
    // between `fn` and its `(`: a `<` after the name opens type parameters
    let mut fn_name = false;
    let mut prev_tok: Option<usize> = None; // previous token on the current output line
    let mut last_line_end: Option<usize> = None; // source line where the previous element ended
    let mut prev_line_last: Option<usize> = None; // last token of the previous code line
    let mut line_indent = 0usize;
    let mut first = true;
    let mut cur_line_first = true;

    for (lo, hi, e) in &elems {
        let l0 = line_of(*lo);
        let new_line = last_line_end.is_none_or(|le| l0 > le);
        if new_line {
            // a signature without a body ends with its line
            while sigs.last().is_some_and(|&d| d == stack.len()) && !matches!(e, Elem::Tok(_, t) if matches!(t.t, T::RParen)) {
                sigs.pop();
            }
            // finish the previous line
            if !first {
                let blank = l0 - last_line_end.unwrap() - 1;
                let after_open = prev_line_last.is_some_and(|i| matches!(roles[i], Role::BlockOpen | Role::LitOpen | Role::OpenParen | Role::OpenBracket));
                let before_close = matches!(e, Elem::Tok(_, t) if matches!(t.t, T::RBrace | T::RParen | T::RBracket));
                out.push('\n');
                if !compact && blank > 0 && !after_open && !before_close {
                    out.push('\n');
                }
            }
            // indentation
            let top = stack.last().map_or(0, |f| f.line_indent + 1);
            line_indent = match e {
                Elem::Tok(_, t) if matches!(t.t, T::RBrace | T::RParen | T::RBracket) => {
                    // a line starting with a closer aligns with its opener's line
                    stack.last().map_or(0, |f| f.line_indent)
                }
                Elem::Tok(_, t) if matches!(t.t, T::Gt | T::Shr) && stack.last().is_some_and(|f| f.kind == Open::Gen) => stack.last().map_or(0, |f| f.line_indent),
                Elem::Tok(_, t) => {
                    let cont = matches!(t.t, T::Dot | T::AndAnd | T::OrOr | T::QQ) || prev_line_last.is_some_and(|i| roles[i] == Role::Bin);
                    top + cont as usize
                }
                Elem::Comment(_) => top,
            };
            if !compact {
                for _ in 0..line_indent { out.push_str("  "); }
            }
            prev_tok = None;
            cur_line_first = true;
        }
        first = false;
        match e {
            Elem::Comment(c) => {
                if !cur_line_first {
                    out.push(' ');
                }
                out.push_str(c.text.trim_end());
                cur_line_first = false;
            }
            Elem::Tok(i, t) => {
                let i = *i;
                let prev = prev_tok.map(|p| (roles[p], &toks[p].t));
                let next = toks.get(i + 1).map(|t| &t.t);
                // role of this token
                let role = match &t.t {
                    T::LParen => Role::OpenParen,
                    T::LBracket => Role::OpenBracket,
                    T::RParen => Role::CloseParen,
                    T::RBracket => {
                        if i > 0 && toks[i - 1].t == T::LBracket {
                            Role::CloseEmptyBracket
                        } else {
                            Role::CloseBracket
                        }
                    }
                    T::LBrace => {
                        if ns_pending == Some(stack.len()) {
                            Role::BlockOpen
                        } else if i > 0 && (matches!(toks[i - 1].t, T::TName(_)) || roles[i - 1] == Role::GenClose) {
                            Role::LitOpen
                        } else {
                            Role::BlockOpen
                        }
                    }
                    T::RBrace => match stack.last().map(|f| f.kind) {
                        Some(Open::Lit) => Role::LitClose,
                        _ => Role::BlockClose,
                    },
                    T::Lt if generic_open(&toks, i, fn_name) => Role::GenOpen,
                    T::Gt | T::Shr if stack.last().is_some_and(|f| f.kind == Open::Gen) => Role::GenClose,
                    T::Question => {
                        let same_line = toks.get(i + 1).is_some_and(|n| line_of(n.span.lo) == line_of(t.span.lo));
                        if same_line && type_start(next) {
                            Role::Unary
                        } else {
                            Role::PostfixQ
                        }
                    }
                    T::Bang if prev.is_some_and(|(r, pt)| is_operand_end(r, pt)) && prev_tok.is_some_and(|p| toks[p].span.hi == t.span.lo) => Role::PostfixQ,
                    T::Bang => Role::Unary,
                    T::Plus if sigs.last() == Some(&stack.len()) && stack.last().is_none_or(|f| f.kind != Open::Gen) => Role::Unary,
                    T::Minus => {
                        if prev.is_none_or(|(r, pt)| !is_operand_end(r, pt)) {
                            Role::Unary
                        } else {
                            Role::Bin
                        }
                    }
                    T::PlusPlus | T::MinusMinus => Role::PostfixQ,
                    T::Dot => Role::Dot,
                    T::DotDot => Role::DotDot,
                    T::Comma => Role::Comma,
                    T::Colon => Role::Colon,
                    T::ColonColon | T::Semi => Role::Other,
                    t if is_binop(t) => Role::Bin,
                    _ => Role::Word,
                };
                roles[i] = role;
                // spacing
                if let Some((pr, pt)) = prev {
                    let none_after = matches!(pr, Role::OpenParen | Role::OpenBracket | Role::GenOpen | Role::LitOpen | Role::Unary | Role::Dot | Role::DotDot)
                        || matches!(pt, T::ColonColon)
                        || (pr == Role::CloseEmptyBracket && type_start(Some(&t.t)) && !matches!(t.t, T::LParen))
                        || (matches!(pt, T::Fn) && t.t == T::LParen);
                    let none_before = match role {
                        Role::CloseParen | Role::CloseBracket | Role::CloseEmptyBracket | Role::Comma | Role::Dot | Role::DotDot | Role::Colon | Role::PostfixQ | Role::GenOpen | Role::GenClose | Role::LitOpen | Role::LitClose => true,
                        Role::OpenParen => matches!(pr, Role::Word | Role::CloseParen | Role::CloseBracket | Role::GenClose | Role::PostfixQ) && !is_keyword_word(pt) || matches!(pt, T::Fn),
                        Role::OpenBracket => matches!(pr, Role::Word | Role::CloseParen | Role::CloseBracket | Role::PostfixQ) && !is_keyword_word(pt) && !matches!(next, Some(T::RBracket)),
                        Role::BlockClose => pr == Role::BlockOpen,
                        Role::Other => matches!(t.t, T::Semi | T::ColonColon),
                        _ => false,
                    };
                    let space = if compact {
                        compact_space(toks[i - 1], t, src)
                    } else {
                        !none_after && !none_before
                    };
                    if space {
                        out.push(' ');
                    }
                }
                out.push_str(text(t));
                // state updates
                match role {
                    Role::OpenParen => stack.push(Frame { kind: Open::Paren, line_indent }),
                    Role::OpenBracket => stack.push(Frame { kind: Open::Bracket, line_indent }),
                    Role::GenOpen => stack.push(Frame { kind: Open::Gen, line_indent }),
                    Role::BlockOpen => {
                        if ns_pending == Some(stack.len()) {
                            ns_pending = None;
                        }
                        while sigs.last().is_some_and(|&d| d >= stack.len()) {
                            sigs.pop();
                        }
                        stack.push(Frame { kind: Open::Block, line_indent })
                    }
                    Role::LitOpen => stack.push(Frame { kind: Open::Lit, line_indent }),
                    Role::CloseParen | Role::CloseBracket | Role::CloseEmptyBracket | Role::BlockClose | Role::LitClose => {
                        stack.pop();
                        while sigs.last().is_some_and(|&d| d > stack.len()) {
                            sigs.pop();
                        }
                    }
                    Role::GenClose => {
                        stack.pop();
                        if t.t == T::Shr && stack.last().is_some_and(|f| f.kind == Open::Gen) {
                            stack.pop();
                        }
                    }
                    _ => {}
                }
                match &t.t {
                    T::If | T::While | T::Match | T::For | T::View | T::Else | T::Unsafe | T::Struct | T::Enum | T::Trait | T::Test => ns_pending = Some(stack.len()),
                    T::Fn => {
                        if !matches!(next, Some(T::LParen)) {
                            ns_pending = Some(stack.len());
                            fn_name = true;
                        }
                        sigs.push(stack.len());
                    }
                    T::LParen => fn_name = false,
                    _ => {}
                }
                prev_tok = Some(i);
                prev_line_last = Some(i);
                cur_line_first = false;
            }
        }
        last_line_end = Some(line_of(hi.saturating_sub(1).max(*lo)));
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// True if both sources lex to the same tokens (with their text) and the same comments. A line
/// break before a `}` ends nothing, so one may come or go.
pub fn same_tokens(a: &str, b: &str) -> bool {
    let key = |s: &str| {
        let mut d = Diags::default();
        let lx = lex(s, 0, 0, &mut d);
        let closes = |i: usize| lx.tokens.get(i + 1).is_some_and(|n| n.t == T::RBrace);
        let kept = lx.tokens.iter().enumerate().filter(|(i, t)| !(t.t == T::Newline && closes(*i)));
        let toks: Vec<String> = kept.map(|(_, t)| if t.t == T::Newline { "\n".to_string() } else { s[t.span.lo as usize..t.span.hi as usize].to_string() }).collect();
        let cs: Vec<String> = lx.comments.iter().map(|c| c.text.trim_end().to_string()).collect();
        (toks, cs, d.list.len())
    };
    key(a) == key(b)
}

#[cfg(test)]
mod tests {
    use super::format;

    fn f(s: &str) -> String {
        format(s).expect("formatting changed tokens")
    }

    #[test]
    fn spacing() {
        assert_eq!(f("fn  main( ){\nx:=1+2*-3\n}"), "fn main() {\n  x := 1 + 2 * -3\n}\n");
        assert_eq!(f("fn f(a i64,b Vec< i64 >)?i64 !Error +io{ a }\n"), "fn f(a i64, b Vec<i64>) ?i64 !Error +io { a }\n");
        assert_eq!(f("fn main() {\n  p := P {x : 1, y: 2}\n  v := [ 1,2 ]\n  w := v[ 0 ]\n}\n"), "fn main() {\n  p := P{x: 1, y: 2}\n  v := [1, 2]\n  w := v[0]\n}\n");
        assert_eq!(f("fn f(b [ ] u8) { }\n"), "fn f(b []u8) {}\n");
        assert_eq!(f("fn main() {\n  for i in 0 .. n { print(i) }\n}\n"), "fn main() {\n  for i in 0..n { print(i) }\n}\n");
        assert_eq!(f("fn main() {\n  x := f( )?\n  if x == P.A { y() }\n}\n"), "fn main() {\n  x := f()?\n  if x == P.A { y() }\n}\n");
        assert_eq!(f("fn g() {\n  if a<b && !c { }\n}\n"), "fn g() {\n  if a < b && !c {}\n}\n");
        assert_eq!(f("fn h(t Vec<Task<()>>, f fn(i64) i64) {}\n"), "fn h(t Vec<Task<()>>, f fn(i64) i64) {}\n");
        assert_eq!(f("struct P{x i64,y i64}\n"), "struct P { x i64, y i64 }\n");
        assert_eq!(f("fn Vec<T>.sum(self) T{ 0 }\n"), "fn Vec<T>.sum(self) T { 0 }\n");
        assert_eq!(f("fn f(g fn(i64) i64 + io) i64 ! E + io + alloc {\n  1 + 2\n}\nextern \"c\" fn h() i32 +unsafe\nf requires 1 + 2 > 0\n"),
            "fn f(g fn(i64) i64 +io) i64 !E +io +alloc {\n  1 + 2\n}\nextern \"c\" fn h() i32 +unsafe\nf requires 1 + 2 > 0\n");
        assert_eq!(f("fn Option<T>.ok_or<E>(own self, own e E) T !E {\n  x := f()?\n  y := g()?\n  y\n}\n"), "fn Option<T>.ok_or<E>(own self, own e E) T !E {\n  x := f()?\n  y := g()?\n  y\n}\n");
        assert_eq!(f("fn largest<T: Ord + Show>(v Vec<T>) ?T { v.first() }\n"), "fn largest<T: Ord + Show>(v Vec<T>) ?T { v.first() }\n");
    }

    #[test]
    fn indentation_and_blank_lines() {
        let src = "\n\nfn main() {\n\n\tx := 1\n\n\n   y := foo(\n1,\n  2)\n      .bar()\n\n}\n\n\n";
        assert_eq!(f(src), "fn main() {\n  x := 1\n\n  y := foo(\n    1,\n    2)\n    .bar()\n}\n");
        let src = "fn main() {\n  match x {\n  A => 1 // one\n  // other\n  _ => {\n  2\n  }\n  }\n}\n";
        assert_eq!(f(src), "fn main() {\n  match x {\n    A => 1 // one\n    // other\n    _ => {\n      2\n    }\n  }\n}\n");
    }

    #[test]
    fn strings_and_idempotence() {
        let src = "fn main() {\n  s := \"a  {x+1}  b\"\n  r := `raw\n  text`\n}\n";
        let once = f(src);
        assert_eq!(once, src);
        assert_eq!(f(&once), once);
    }
}
