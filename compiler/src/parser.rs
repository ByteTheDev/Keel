//! Recursive-descent parser with error recovery.
use crate::ast::*;
use crate::diag::{Diag, Diags};
use crate::lexer::{lex, Comment, StrPiece, Token, T};
use crate::span::Span;
use std::cell::Cell;

pub struct IdGen(pub Cell<u32>);
impl IdGen {
    pub fn new() -> IdGen {
        IdGen(Cell::new(1))
    }
    pub fn next(&self) -> NodeId {
        let v = self.0.get();
        self.0.set(v + 1);
        v
    }
}
impl Default for IdGen {
    fn default() -> Self {
        IdGen::new()
    }
}

pub struct ParseResult {
    pub file: File,
    pub comments: Vec<Comment>,
}

pub fn parse_file(src: &str, file: u32, module: &str, is_std: bool, ids: &IdGen, diags: &mut Diags) -> ParseResult {
    let lexed = lex(src, file, 0, diags);
    let mut p = Parser { toks: lexed.tokens, pos: 0, src, file, ids, diags, no_struct: false, is_std, comments: &lexed.comments };
    let items = p.items();
    ParseResult { file: File { file, module: module.to_string(), items }, comments: lexed.comments }
}

/// Parses a single expression (used by tests and tools).
pub fn parse_expr_str(src: &str, ids: &IdGen, diags: &mut Diags) -> Expr {
    let lexed = lex(src, 0, 0, diags);
    let mut p = Parser { toks: lexed.tokens, pos: 0, src, file: 0, ids, diags, no_struct: false, is_std: false, comments: &[] };
    p.expr().unwrap_or(Expr { id: 0, kind: ExprKind::Err, span: Span::default() })
}

struct Parser<'a> {
    toks: Vec<Token>,
    pos: usize,
    src: &'a str,
    file: u32,
    ids: &'a IdGen,
    diags: &'a mut Diags,
    no_struct: bool,
    is_std: bool,
    comments: &'a [Comment],
}

type PResult<X> = Result<X, ()>;

impl<'a> Parser<'a> {
    fn src_of(&self, sp: Span) -> &'a str {
        &self.src[sp.lo as usize..sp.hi as usize]
    }
}

fn is_prim(s: &str) -> bool {
    matches!(s, "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" | "f32" | "f64" | "bool" | "ptr" | "int" | "float")
}

impl<'a> Parser<'a> {
    // ---------- token helpers ----------
    fn peek(&self) -> &T {
        &self.toks[self.pos].t
    }
    fn peek_at(&self, k: usize) -> &T {
        &self.toks[(self.pos + k).min(self.toks.len() - 1)].t
    }
    fn span(&self) -> Span {
        self.toks[self.pos].span
    }
    fn prev_span(&self) -> Span {
        if self.pos == 0 {
            self.span()
        } else {
            self.toks[self.pos - 1].span
        }
    }
    fn bump(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }
    fn at(&self, t: &T) -> bool {
        self.peek() == t
    }
    fn eat(&mut self, t: &T) -> bool {
        if self.at(t) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn skip_nl(&mut self) {
        while self.at(&T::Newline) {
            self.bump();
        }
    }
    fn err_expected(&mut self, what: &str, insert: &str) {
        let sp = self.span();
        let found = self.peek().describe();
        let d = Diag::new("E003", sp, format!("expected {}, found {}", what, found));
        let d = if insert.is_empty() { d } else { d.fix(insert.to_string(), sp.empty_at()) };
        self.diags.push(d);
    }
    fn expect(&mut self, t: T) -> PResult<Span> {
        if self.at(&t) {
            Ok(self.bump().span)
        } else {
            // special-case common foreign syntax
            if t == T::Dot && self.at(&T::ColonColon) {
                let sp = self.span();
                self.diags.push(Diag::new("E010", sp, "'::' is not used in Keel").fix(".", sp));
                self.bump();
                return Ok(sp);
            }
            let txt = t.text().to_string();
            self.err_expected(&format!("'{}'", txt), &txt);
            Err(())
        }
    }
    fn ident(&mut self) -> PResult<Ident> {
        match self.peek().clone() {
            T::Ident(s) => {
                let sp = self.bump().span;
                Ok(Ident { name: s, span: sp })
            }
            _ => {
                self.err_expected("a name", "");
                Err(())
            }
        }
    }
    fn tname(&mut self) -> PResult<Ident> {
        match self.peek().clone() {
            T::TName(s) => {
                let sp = self.bump().span;
                Ok(Ident { name: s, span: sp })
            }
            T::Ident(s) => {
                // lowercase where a type name is required
                let sp = self.bump().span;
                let fixed = capitalize(&s);
                self.diags.push(Diag::new("E107", sp, format!("type name '{}' must start with an uppercase letter", s)).fix(fixed.clone(), sp));
                Ok(Ident { name: fixed, span: sp })
            }
            _ => {
                self.err_expected("a type name", "");
                Err(())
            }
        }
    }
    /// skip tokens until a statement boundary at the current nesting depth
    fn sync_stmt(&mut self) {
        let mut depth = 0i32;
        loop {
            match self.peek() {
                T::Eof => return,
                T::Newline if depth <= 0 => return,
                T::LBrace | T::LParen | T::LBracket => depth += 1,
                T::RBrace | T::RParen | T::RBracket => {
                    if depth <= 0 {
                        return;
                    }
                    depth -= 1;
                }
                _ => {}
            }
            self.bump();
        }
    }
    fn sync_item(&mut self) {
        let mut depth = 0i32;
        loop {
            match self.peek() {
                T::Eof => return,
                T::LBrace => depth += 1,
                T::RBrace => {
                    depth -= 1;
                    if depth <= 0 {
                        self.bump();
                        if depth < 0 {
                            depth = 0;
                        }
                        if depth == 0 {
                            // continue scanning until an item starts
                        }
                        continue;
                    }
                }
                T::Fn | T::Struct | T::Enum | T::Trait | T::Type | T::Extern | T::Test if depth == 0 => return,
                T::Newline if depth == 0 => {
                    self.bump();
                    // a new line starting with an identifier followed by := / requires / ensures
                    if matches!(self.peek(), T::Ident(_) | T::TName(_)) {
                        return;
                    }
                    continue;
                }
                _ => {}
            }
            self.bump();
        }
    }

    fn doc_for(&self, lo: u32) -> Option<String> {
        // collect own-line comments directly above `lo`
        let mut lines: Vec<String> = vec![];
        let mut cursor = lo as usize;
        for c in self.comments.iter().rev() {
            if c.span.hi as usize > cursor || !c.own_line {
                if (c.span.hi as usize) <= cursor && !c.own_line {
                    break;
                }
                continue;
            }
            let gap = &self.src[c.span.hi as usize..cursor];
            if gap.chars().filter(|ch| *ch == '\n').count() != 1 || !gap.trim().is_empty() {
                break;
            }
            lines.push(c.text.trim_start_matches('/').trim().to_string());
            cursor = c.span.lo as usize;
            // back up to the start of the comment line
            while cursor > 0 && self.src.as_bytes()[cursor - 1] != b'\n' {
                cursor -= 1;
            }
        }
        lines.reverse();
        if lines.is_empty() {
            None
        } else {
            Some(lines.join("\n"))
        }
    }

    // ---------- items ----------
    fn items(&mut self) -> Vec<Item> {
        let mut items = vec![];
        loop {
            self.skip_nl();
            if self.at(&T::Eof) {
                break;
            }
            let start = self.pos;
            match self.item() {
                Ok(it) => {
                    items.push(it);
                    if !matches!(self.peek(), T::Newline | T::Eof) {
                        self.err_expected("a newline after the item", "");
                        self.sync_item();
                    }
                }
                Err(()) => {
                    if self.pos == start {
                        self.bump();
                    }
                    self.sync_item();
                }
            }
        }
        items
    }

    fn item(&mut self) -> PResult<Item> {
        let lo = self.span();
        let doc = self.doc_for(lo.lo);
        let kind = match self.peek().clone() {
            T::Fn => ItemKind::Fn(self.fn_decl()?),
            T::Struct => ItemKind::Struct(self.struct_decl()?),
            T::Enum => ItemKind::Enum(self.enum_decl()?),
            T::Trait => ItemKind::Trait(self.trait_decl()?),
            T::Type => {
                self.bump();
                let name = self.tname()?;
                let generics = self.gparams_opt()?;
                self.expect(T::Eq)?;
                let ty = self.ty()?;
                ItemKind::Alias(AliasDecl { name, generics, ty })
            }
            T::Extern => {
                self.bump();
                let abi = match self.peek().clone() {
                    T::Str(p) => {
                        let sp = self.bump().span;
                        let s = match p.first() {
                            Some(StrPiece::Lit(s)) => s.clone(),
                            _ => String::new(),
                        };
                        let lib_ok = s.strip_prefix("c:").is_some_and(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || "_.+-".contains(c)));
                        if s != "c" && !lib_ok && !(self.is_std && s == "rt") {
                            self.diags.push(Diag::new("E504", sp, format!("unsupported ABI \"{}\"", s)).fix("\"c\"", sp));
                        }
                        s
                    }
                    _ => {
                        self.err_expected("an ABI string like \"c\"", "\"c\" ");
                        return Err(());
                    }
                };
                let sig = self.fn_sig()?;
                ItemKind::Extern(ExternDecl { abi, sig })
            }
            T::Test => {
                self.bump();
                let name = match self.peek().clone() {
                    T::Str(p) => {
                        self.bump();
                        p.iter().map(|x| if let StrPiece::Lit(s) = x { s.clone() } else { "{..}".into() }).collect::<String>()
                    }
                    _ => {
                        self.err_expected("a test name string", "\"name\" ");
                        return Err(());
                    }
                };
                let body = self.block()?;
                ItemKind::Test(TestDecl { name, body })
            }
            T::Ident(name) if *self.peek_at(1) == T::ColonEq => {
                let id = self.ident()?;
                self.bump();
                let value = self.expr()?;
                let _ = name;
                ItemKind::Const(ConstDecl { name: id, value })
            }
            T::Ident(_) if matches!(self.peek_at(1), T::Requires | T::Ensures) => {
                let func = self.ident()?;
                self.contract(None, func)?
            }
            T::TName(_) if *self.peek_at(1) == T::Dot && matches!(self.peek_at(3), T::Requires | T::Ensures) => {
                let owner = self.tname()?;
                self.bump();
                let func = self.ident()?;
                self.contract(Some(owner), func)?
            }
            T::Ident(s) if (s == "let" || s == "var" || s == "const") && matches!(self.peek_at(1), T::Ident(_)) => {
                let sp = self.bump().span;
                let name = self.ident()?;
                let eqsp = self.span();
                if self.eat(&T::Eq) || self.eat(&T::ColonEq) {
                    self.diags.push(Diag::new("E007", sp, format!("'{}' is not used: declare with '{} := ...'", s, name.name)).fix(format!("{} :=", name.name), sp.to(eqsp)));
                    let value = self.expr()?;
                    ItemKind::Const(ConstDecl { name, value })
                } else {
                    self.diags.push(Diag::new("E007", sp, format!("'{}' is not used", s)));
                    return Err(());
                }
            }
            _ => {
                self.err_expected("an item (fn, struct, enum, trait, type, extern, test or a constant)", "");
                return Err(());
            }
        };
        Ok(Item { kind, span: lo.to(self.prev_span()), doc })
    }

    fn contract(&mut self, owner: Option<Ident>, func: Ident) -> PResult<ItemKind> {
        let ensures = matches!(self.bump().t, T::Ensures);
        let cond = self.expr()?;
        Ok(ItemKind::Contract(ContractDecl { owner, func, ensures, cond }))
    }

    fn gparams_opt(&mut self) -> PResult<Vec<GParam>> {
        let mut v = vec![];
        if self.eat(&T::Lt) {
            loop {
                let name = self.tname()?;
                let mut bounds = vec![];
                if self.eat(&T::Colon) {
                    bounds.push(self.tname()?);
                    while self.eat(&T::Plus) {
                        bounds.push(self.tname()?);
                    }
                }
                v.push(GParam { name, bounds });
                if !self.eat(&T::Comma) {
                    break;
                }
            }
            self.close_angle()?;
        }
        Ok(v)
    }

    fn close_angle(&mut self) -> PResult<()> {
        match self.peek() {
            T::Gt => {
                self.bump();
                Ok(())
            }
            T::Shr => {
                // split '>>' into two '>'
                let sp = self.span();
                self.toks[self.pos].t = T::Gt;
                self.toks[self.pos].span = Span::new(sp.file, sp.lo + 1, sp.hi);
                Ok(())
            }
            T::Ge => {
                let sp = self.span();
                self.toks[self.pos].t = T::Eq;
                self.toks[self.pos].span = Span::new(sp.file, sp.lo + 1, sp.hi);
                Ok(())
            }
            _ => {
                self.err_expected("'>'", ">");
                Err(())
            }
        }
    }

    fn fn_decl(&mut self) -> PResult<FnDecl> {
        let sig = self.fn_sig()?;
        let body = self.block()?;
        Ok(FnDecl { sig, body })
    }

    fn fn_sig(&mut self) -> PResult<FnSig> {
        let lo = self.expect(T::Fn)?;
        let mut owner = None;
        let name;
        match self.peek().clone() {
            T::TName(_) => {
                let oname = self.tname()?;
                let mut args = vec![];
                let mut gparams = vec![];
                if self.eat(&T::Lt) {
                    loop {
                        // a type parameter (with optional bounds) or, in std, a concrete type
                        let is_param = match self.peek() {
                            T::TName(n) => {
                                matches!(self.peek_at(1), T::Colon | T::Comma | T::Gt | T::Shr)
                                    && (!self.is_std || (n.len() <= 2 && n.chars().next().unwrap().is_ascii_uppercase() && n.chars().skip(1).all(|c| c.is_ascii_digit())))
                            }
                            _ => false,
                        };
                        if is_param {
                            let pn = self.tname()?;
                            let mut bounds = vec![];
                            if self.eat(&T::Colon) {
                                bounds.push(self.tname()?);
                                while self.eat(&T::Plus) {
                                    bounds.push(self.tname()?);
                                }
                            }
                            args.push(TypeExpr::Named { module: None, name: pn.clone(), args: vec![], span: pn.span });
                            gparams.push(GParam { name: pn, bounds });
                        } else {
                            args.push(self.ty()?);
                        }
                        if !self.eat(&T::Comma) {
                            break;
                        }
                    }
                    self.close_angle()?;
                }
                self.expect(T::Dot)?;
                name = self.ident()?;
                owner = Some(Owner { name: oname, args, gparams });
            }
            T::Ident(s) if self.is_std && is_prim(&s) && *self.peek_at(1) == T::Dot => {
                let pn = self.ident()?;
                self.bump();
                name = self.ident()?;
                owner = Some(Owner { name: pn, args: vec![], gparams: vec![] });
            }
            _ => {
                name = self.ident()?;
            }
        }
        let generics = self.gparams_opt()?;
        self.expect(T::LParen)?;
        let mut params = vec![];
        let mut pending: Vec<Param> = vec![];
        loop {
            if self.at(&T::RParen) {
                break;
            }
            // `a, b T`: names without a type share the next parameter's type
            let k = if matches!(self.peek(), T::Mut | T::Own) { 1 } else { 0 };
            if matches!(self.peek_at(k), T::Ident(_)) && *self.peek_at(k + 1) == T::Comma {
                let lo = self.span();
                let mode = if self.eat(&T::Mut) {
                    Mode::Mut
                } else if self.eat(&T::Own) {
                    Mode::Own
                } else {
                    Mode::Read
                };
                let name = self.ident()?;
                pending.push(Param { id: self.ids.next(), mode, name, ty: None, span: lo.to(self.prev_span()) });
                self.bump();
                continue;
            }
            let p = self.param()?;
            for mut q in pending.drain(..) {
                q.ty = p.ty.clone();
                params.push(q);
            }
            params.push(p);
            if !self.eat(&T::Comma) {
                break;
            }
        }
        if let Some(q) = pending.first() {
            self.diags.push(Diag::new("E003", q.name.span, format!("parameter '{}' has no type", q.name.name)));
            return Err(());
        }
        self.expect(T::RParen)?;
        if self.at(&T::ThinArrow) {
            let sp = self.span();
            self.diags.push(Diag::new("E008", sp, "'->' is not used before the return type").fix("", Span::new(sp.file, sp.lo, sp.hi + 1)));
            self.bump();
        }
        let (ret, err) = self.ret_types()?;
        let effects = self.effects()?;
        let end = self.prev_span().end();
        Ok(FnSig { name, owner, generics, params, ret, err, effects, span: lo.to(self.prev_span()), end })
    }

    fn ret_types(&mut self) -> PResult<(Option<TypeExpr>, Option<TypeExpr>)> {
        let mut ret = None;
        let mut err = None;
        if self.starts_type() {
            ret = Some(self.ty()?);
        }
        if self.eat(&T::Bang) {
            err = Some(self.ty()?);
        }
        Ok((ret, err))
    }

    fn effects(&mut self) -> PResult<Vec<Ident>> {
        let mut v = vec![];
        while self.at(&T::Plus) {
            self.bump();
            match self.peek().clone() {
                T::Ident(_) => v.push(self.ident()?),
                T::Unsafe => {
                    let sp = self.bump().span;
                    v.push(Ident { name: "unsafe".into(), span: sp });
                }
                _ => {
                    self.err_expected("an effect name", "");
                    return Err(());
                }
            }
        }
        Ok(v)
    }

    fn starts_type(&self) -> bool {
        matches!(self.peek(), T::TName(_) | T::Question | T::LBracket | T::Fn) || (self.at(&T::LParen) && *self.peek_at(1) == T::RParen) || matches!(self.peek(), T::Ident(s) if is_prim(s) || matches!(self.peek_at(1), T::Dot))
    }

    fn param(&mut self) -> PResult<Param> {
        let lo = self.span();
        let mode = if self.eat(&T::Mut) {
            Mode::Mut
        } else if self.eat(&T::Own) {
            Mode::Own
        } else {
            Mode::Read
        };
        if self.at(&T::SelfKw) {
            let sp = self.bump().span;
            return Ok(Param { id: self.ids.next(), mode, name: Ident { name: "self".into(), span: sp }, ty: None, span: lo.to(sp) });
        }
        if self.at(&T::Amp) {
            let sp = self.span();
            self.diags.push(Diag::new("E011", sp, "'&' is not used; parameters are borrowed by default").fix("", sp));
            self.bump();
        }
        let name = self.ident()?;
        if self.at(&T::Colon) {
            let sp = self.span();
            self.diags.push(Diag::new("E009", sp, "parameter types follow the name without ':'").fix("", sp));
            self.bump();
        }
        if self.at(&T::Amp) {
            let sp = self.span();
            let mut end = sp;
            self.bump();
            let mut fix = String::new();
            if self.at(&T::Mut) {
                end = self.bump().span;
                fix = String::new();
            }
            self.diags.push(Diag::new("E011", sp, "'&' is not used; write 'mut x T' for a mutable borrow").fix(fix, sp.to(end)));
        }
        let ty = self.ty()?;
        Ok(Param { id: self.ids.next(), mode, name, span: lo.to(ty.span()), ty: Some(ty) })
    }

    fn struct_decl(&mut self) -> PResult<StructDecl> {
        self.expect(T::Struct)?;
        let name = self.tname()?;
        let generics = self.gparams_opt()?;
        self.expect(T::LBrace)?;
        let mut fields = vec![];
        let mut pending: Vec<Ident> = vec![];
        loop {
            self.skip_nl();
            if self.eat(&T::RBrace) {
                break;
            }
            let f = self.ident()?;
            // `x, y int`
            if self.at(&T::Comma) && matches!(self.peek_at(1), T::Ident(_)) && matches!(self.peek_at(2), T::Ident(_) | T::Comma) {
                self.bump();
                pending.push(f);
                continue;
            }
            if self.at(&T::Colon) {
                let sp = self.span();
                self.diags.push(Diag::new("E009", sp, "field types follow the name without ':'").fix("", sp));
                self.bump();
            }
            let t = self.ty()?;
            for q in pending.drain(..) {
                fields.push((q, t.clone()));
            }
            fields.push((f, t));
            if !self.eat(&T::Comma) && !self.at(&T::Newline) && !self.at(&T::RBrace) {
                self.err_expected("',' or '}'", "");
                return Err(());
            }
        }
        Ok(StructDecl { name, generics, fields })
    }

    fn enum_decl(&mut self) -> PResult<EnumDecl> {
        self.expect(T::Enum)?;
        let name = self.tname()?;
        let generics = self.gparams_opt()?;
        self.expect(T::LBrace)?;
        let mut variants = vec![];
        loop {
            self.skip_nl();
            if self.eat(&T::RBrace) {
                break;
            }
            let v = self.tname()?;
            let mut tys = vec![];
            if self.eat(&T::LParen) {
                loop {
                    if self.at(&T::RParen) {
                        break;
                    }
                    tys.push(self.ty()?);
                    if !self.eat(&T::Comma) {
                        break;
                    }
                }
                self.expect(T::RParen)?;
            }
            variants.push((v, tys));
            if !self.eat(&T::Comma) && !self.at(&T::Newline) && !self.at(&T::RBrace) {
                self.err_expected("',' or '}'", "");
                return Err(());
            }
        }
        Ok(EnumDecl { name, generics, variants })
    }

    fn trait_decl(&mut self) -> PResult<TraitDecl> {
        self.expect(T::Trait)?;
        let name = self.tname()?;
        self.expect(T::LBrace)?;
        let mut methods = vec![];
        loop {
            self.skip_nl();
            if self.eat(&T::RBrace) {
                break;
            }
            methods.push(self.fn_sig()?);
        }
        Ok(TraitDecl { name, methods })
    }

    // ---------- types ----------
    fn ty(&mut self) -> PResult<TypeExpr> {
        let lo = self.span();
        match self.peek().clone() {
            T::Question => {
                self.bump();
                let t = self.ty()?;
                let sp = lo.to(t.span());
                Ok(TypeExpr::Opt(Box::new(t), sp))
            }
            T::LParen if *self.peek_at(1) == T::RParen => {
                self.bump();
                self.bump();
                Ok(TypeExpr::Unit(lo.to(self.prev_span())))
            }
            T::LBracket => {
                self.bump();
                self.expect(T::RBracket)?;
                let t = self.ty()?;
                let sp = lo.to(t.span());
                Ok(TypeExpr::Slice(Box::new(t), sp))
            }
            T::Amp => {
                self.diags.push(Diag::new("E011", lo, "'&' is not used in Keel types").fix("", lo));
                self.bump();
                if self.at(&T::Mut) {
                    self.bump();
                }
                self.ty()
            }
            T::Fn => {
                self.bump();
                self.expect(T::LParen)?;
                let mut params = vec![];
                loop {
                    if self.at(&T::RParen) {
                        break;
                    }
                    let m = if self.eat(&T::Mut) {
                        Mode::Mut
                    } else if self.eat(&T::Own) {
                        Mode::Own
                    } else {
                        Mode::Read
                    };
                    params.push((m, self.ty()?));
                    if !self.eat(&T::Comma) {
                        break;
                    }
                }
                self.expect(T::RParen)?;
                let (ret, err) = self.ret_types()?;
                let effects = self.effects()?;
                Ok(TypeExpr::Fn { params, ret: ret.map(Box::new), err: err.map(Box::new), effects, span: lo.to(self.prev_span()) })
            }
            T::Ident(s) if !is_prim(&s) && *self.peek_at(1) == T::Dot => {
                let m = self.ident()?;
                self.bump();
                let name = self.tname()?;
                let args = self.targs_opt()?;
                Ok(TypeExpr::Named { module: Some(m), name, args, span: lo.to(self.prev_span()) })
            }
            T::Ident(s) if is_prim(&s) => {
                let name = self.ident()?;
                Ok(TypeExpr::Named { module: None, name, args: vec![], span: lo })
            }
            T::TName(_) | T::Ident(_) => {
                let name = self.tname()?;
                let args = self.targs_opt()?;
                Ok(TypeExpr::Named { module: None, name, args, span: lo.to(self.prev_span()) })
            }
            _ => {
                self.err_expected("a type", "");
                Err(())
            }
        }
    }

    fn targs_opt(&mut self) -> PResult<Vec<TypeExpr>> {
        let mut args = vec![];
        if self.eat(&T::Lt) {
            loop {
                args.push(self.ty()?);
                if !self.eat(&T::Comma) {
                    break;
                }
            }
            self.close_angle()?;
        }
        Ok(args)
    }

    // ---------- blocks and statements ----------
    fn block(&mut self) -> PResult<Block> {
        let lo = self.expect(T::LBrace)?;
        let saved = self.no_struct;
        self.no_struct = false;
        let mut stmts: Vec<Stmt> = vec![];
        loop {
            self.skip_nl();
            if self.at(&T::RBrace) || self.at(&T::Eof) {
                break;
            }
            let start = self.pos;
            match self.stmt() {
                Ok(s) => {
                    stmts.push(s);
                    if !matches!(self.peek(), T::Newline | T::RBrace | T::Eof) {
                        let sp = self.span();
                        let found = self.peek().describe();
                        self.diags.push(Diag::new("E003", sp, format!("expected a newline, found {}", found)));
                        self.sync_stmt();
                    }
                }
                Err(()) => {
                    if self.pos == start {
                        self.bump();
                    }
                    self.sync_stmt();
                }
            }
        }
        self.no_struct = saved;
        let hi = self.span();
        if !self.eat(&T::RBrace) {
            self.diags.push(Diag::new("E003", hi, "expected '}' to close the block").fix("}", hi.empty_at()));
        }
        let mut tail = None;
        if let Some(last) = stmts.last() {
            if let StmtKind::Expr(_) = &last.kind {
                if let Some(Stmt { kind: StmtKind::Expr(e), .. }) = stmts.pop() {
                    tail = Some(Box::new(e));
                }
            }
        }
        Ok(Block { stmts, tail, span: lo.to(hi) })
    }

    fn binder(&mut self) -> PResult<Binder> {
        let id = self.ids.next();
        if self.at(&T::Underscore) {
            let sp = self.bump().span;
            return Ok(Binder { id, name: Ident { name: "_".into(), span: sp } });
        }
        Ok(Binder { id, name: self.ident()? })
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        let lo = self.span();
        let kind = match self.peek().clone() {
            T::Ident(_) if *self.peek_at(1) == T::ColonEq => {
                let bind = self.binder()?;
                self.bump();
                let init = self.expr()?;
                StmtKind::Let { bind, init }
            }
            T::Ident(s) if (s == "let" || s == "var") && matches!(self.peek_at(1), T::Ident(_) | T::Mut) => {
                let sp = self.bump().span;
                let mut_sp = if self.at(&T::Mut) { Some(self.bump().span) } else { None };
                let bind = self.binder()?;
                if self.at(&T::Colon) {
                    // let x: T = ...  -> skip the type
                    self.bump();
                    let _ = self.ty()?;
                }
                let eq = self.span();
                if !(self.eat(&T::Eq) || self.eat(&T::ColonEq)) {
                    self.err_expected("'='", "");
                    return Err(());
                }
                let _ = mut_sp;
                self.diags.push(
                    Diag::new("E007", sp, format!("'{}' is not used: declare locals with '{} := ...'", s, bind.name.name))
                        .fix(format!("{} :=", bind.name.name), sp.to(eq)),
                );
                let init = self.expr()?;
                StmtKind::Let { bind, init }
            }
            T::While => {
                self.bump();
                let cond = self.expr_ns()?;
                let body = self.block()?;
                StmtKind::While { cond, body }
            }
            T::For => {
                self.bump();
                let a = self.binder()?;
                let b = if self.eat(&T::Comma) { Some(self.binder()?) } else { None };
                self.expect(T::In)?;
                let own = self.eat(&T::Own);
                let saved = self.no_struct;
                self.no_struct = true;
                let iter = self.expr_range();
                self.no_struct = saved;
                let iter = iter?;
                let body = self.block()?;
                StmtKind::For { a, b, own, iter, body }
            }
            T::Assert => {
                self.bump();
                let start = self.span().lo as usize;
                let cond = self.expr()?;
                let end = self.prev_span().hi as usize;
                StmtKind::Assert { cond, src: self.src[start..end.max(start)].to_string() }
            }
            _ => {
                let e = self.expr()?;
                if let Some(op) = self.assign_op() {
                    self.bump();
                    let value = self.expr()?;
                    StmtKind::Assign { op, target: e, value }
                } else if self.at(&T::ColonEq) {
                    let sp = self.span();
                    self.diags.push(Diag::new("E003", sp, "only plain names can be declared with ':='").fix("=", sp));
                    self.bump();
                    let value = self.expr()?;
                    StmtKind::Assign { op: AssignOp::Set, target: e, value }
                } else {
                    StmtKind::Expr(e)
                }
            }
        };
        Ok(Stmt { kind, span: lo.to(self.prev_span()) })
    }

    fn assign_op(&self) -> Option<AssignOp> {
        Some(match self.peek() {
            T::Eq => AssignOp::Set,
            T::PlusEq => AssignOp::Add,
            T::MinusEq => AssignOp::Sub,
            T::StarEq => AssignOp::Mul,
            T::SlashEq => AssignOp::Div,
            T::PercentEq => AssignOp::Rem,
            T::AmpEq => AssignOp::And,
            T::PipeEq => AssignOp::Or,
            T::CaretEq => AssignOp::Xor,
            T::ShlEq => AssignOp::Shl,
            T::ShrEq => AssignOp::Shr,
            _ => return None,
        })
    }

    // ---------- expressions ----------
    fn mk(&self, kind: ExprKind, span: Span) -> Expr {
        Expr { id: self.ids.next(), kind, span }
    }

    pub fn expr(&mut self) -> PResult<Expr> {
        let e = self.bin(1)?;
        if self.at(&T::DotDot) {
            let sp = self.span();
            self.diags.push(Diag::new("E013", sp, "range '..' outside a for loop, view source or index"));
            self.bump();
            let _ = self.bin(1);
        }
        Ok(e)
    }

    /// expression without a top-level struct literal (if/while/match heads)
    fn expr_ns(&mut self) -> PResult<Expr> {
        let saved = self.no_struct;
        self.no_struct = true;
        let r = self.expr();
        self.no_struct = saved;
        r
    }

    /// expression that may be a range (for iterables, view sources, indices)
    fn expr_range(&mut self) -> PResult<Expr> {
        let lo = self.span();
        if self.at(&T::DotDot) {
            self.bump();
            let hi = if self.starts_expr() { Some(Box::new(self.bin(1)?)) } else { None };
            return Ok(self.mk(ExprKind::Range(None, hi), lo.to(self.prev_span())));
        }
        let a = self.bin(1)?;
        if self.eat(&T::DotDot) {
            let hi = if self.starts_expr() { Some(Box::new(self.bin(1)?)) } else { None };
            return Ok(self.mk(ExprKind::Range(Some(Box::new(a)), hi), lo.to(self.prev_span())));
        }
        Ok(a)
    }

    fn starts_expr(&self) -> bool {
        !matches!(self.peek(), T::RBracket | T::RParen | T::RBrace | T::LBrace | T::Newline | T::Comma | T::Eof)
    }

    fn binop_info(&self) -> Option<(BinOp, u8)> {
        Some(match self.peek() {
            T::OrOr => (BinOp::Or, 1),
            T::AndAnd => (BinOp::And, 2),
            T::EqEq => (BinOp::Eq, 3),
            T::Ne => (BinOp::Ne, 3),
            T::Lt => (BinOp::Lt, 3),
            T::Le => (BinOp::Le, 3),
            T::Gt => (BinOp::Gt, 3),
            T::Ge => (BinOp::Ge, 3),
            T::Pipe => (BinOp::BitOr, 4),
            T::Caret => (BinOp::BitXor, 5),
            T::Amp => (BinOp::BitAnd, 6),
            T::Shl => (BinOp::Shl, 7),
            T::Shr => (BinOp::Shr, 7),
            T::Plus => (BinOp::Add, 8),
            T::Minus => (BinOp::Sub, 8),
            T::Star => (BinOp::Mul, 9),
            T::Slash => (BinOp::Div, 9),
            T::Percent => (BinOp::Rem, 9),
            _ => return None,
        })
    }

    fn bin(&mut self, min: u8) -> PResult<Expr> {
        let mut lhs = self.unary()?;
        while let Some((op, prec)) = self.binop_info() {
            if prec < min {
                break;
            }
            let opsp = self.bump().span;
            self.skip_nl();
            let rhs = self.bin(prec + 1)?;
            let _ = opsp;
            if op.is_cmp() {
                if let Some((op2, 3)) = self.binop_info() {
                    // `a < b < c`: report, then recover as `a < b && b < c` (the fix)
                    let sp = self.span();
                    self.bump();
                    self.skip_nl();
                    let third = self.bin(prec + 1)?;
                    let whole = lhs.span.to(third.span);
                    let fix = format!("{} {} {} && {} {} {}", self.src_of(lhs.span), op.text(), self.src_of(rhs.span), self.src_of(rhs.span), op2.text(), self.src_of(third.span));
                    self.diags.push(Diag::new("E012", sp, format!("comparisons cannot be chained ('{}' after '{}')", op2.text(), op.text())).fix(fix, whole));
                    let mid = rhs.clone();
                    let l1 = lhs.span.to(rhs.span);
                    let left = self.mk(ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), l1);
                    let r1 = mid.span.to(third.span);
                    let right = self.mk(ExprKind::Binary(op2, Box::new(mid), Box::new(third)), r1);
                    lhs = self.mk(ExprKind::Binary(BinOp::And, Box::new(left), Box::new(right)), whole);
                    continue;
                }
            }
            let sp = lhs.span.to(rhs.span);
            lhs = self.mk(ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), sp);
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> PResult<Expr> {
        let lo = self.span();
        match self.peek() {
            T::Minus => {
                self.bump();
                let e = self.unary()?;
                let sp = lo.to(e.span);
                Ok(self.mk(ExprKind::Unary(UnOp::Neg, Box::new(e)), sp))
            }
            T::Bang => {
                self.bump();
                let e = self.unary()?;
                let sp = lo.to(e.span);
                Ok(self.mk(ExprKind::Unary(UnOp::Not, Box::new(e)), sp))
            }
            T::Amp | T::AndAnd => {
                let mut end = lo;
                self.bump();
                let mut fix = String::new();
                if self.at(&T::Mut) {
                    end = self.bump().span;
                    fix = "mut ".into();
                }
                self.diags.push(Diag::new("E011", lo, "'&' borrows are not used: arguments are borrowed by default").fix(fix, lo.to(end)));
                self.unary()
            }
            _ => self.postfix(),
        }
    }

    fn args(&mut self) -> PResult<Vec<Arg>> {
        self.expect(T::LParen)?;
        let saved = self.no_struct;
        self.no_struct = false;
        let mut args = vec![];
        loop {
            if self.at(&T::RParen) {
                break;
            }
            let msp = self.span();
            let (mode, mode_span) = if self.eat(&T::Mut) {
                (Mode::Mut, Some(msp))
            } else if self.eat(&T::Own) {
                (Mode::Own, Some(msp))
            } else if self.at(&T::Amp) {
                self.bump();
                let mut end = msp;
                let mut m = (Mode::Read, None);
                if self.at(&T::Mut) {
                    end = self.bump().span;
                    m = (Mode::Mut, Some(msp));
                }
                self.diags.push(
                    Diag::new("E011", msp, "'&' borrows are not used").fix(if m.0 == Mode::Mut { "mut " } else { "" }, msp.to(end)),
                );
                m
            } else {
                (Mode::Read, None)
            };
            let expr = self.expr_range()?;
            args.push(Arg { mode, mode_span, expr });
            if !self.eat(&T::Comma) {
                break;
            }
        }
        self.no_struct = saved;
        self.expect(T::RParen)?;
        Ok(args)
    }

    fn postfix(&mut self) -> PResult<Expr> {
        let mut e = self.primary()?;
        loop {
            match self.peek() {
                T::Dot | T::ColonColon => {
                    if self.at(&T::ColonColon) {
                        let sp = self.span();
                        self.diags.push(Diag::new("E010", sp, "'::' is not used in Keel").fix(".", sp));
                    }
                    self.bump();
                    let name = match self.peek().clone() {
                        T::Ident(_) => self.ident()?,
                        T::TName(s) => {
                            // e.g. json.Json handled in primary; here a variant on an expression is an error
                            let sp = self.bump().span;
                            Ident { name: s, span: sp }
                        }
                        T::Int(n) => {
                            let sp = self.bump().span;
                            self.diags.push(Diag::new("E104", sp, format!("tuple fields like .{} do not exist (Keel has no tuples)", n)));
                            return Err(());
                        }
                        _ => {
                            self.err_expected("a field or method name", "");
                            return Err(());
                        }
                    };
                    if self.at(&T::LParen) {
                        let args = self.args()?;
                        let sp = e.span.to(self.prev_span());
                        e = self.mk(ExprKind::MethodCall { recv: Box::new(e), name, args }, sp);
                    } else {
                        let sp = e.span.to(name.span);
                        e = self.mk(ExprKind::Field(Box::new(e), name), sp);
                    }
                }
                T::LParen => {
                    let args = self.args()?;
                    let sp = e.span.to(self.prev_span());
                    e = self.mk(ExprKind::Call { callee: Box::new(e), args }, sp);
                }
                T::LBracket => {
                    self.bump();
                    let saved = self.no_struct;
                    self.no_struct = false;
                    let idx = self.expr_range();
                    self.no_struct = saved;
                    let idx = idx?;
                    self.expect(T::RBracket)?;
                    let sp = e.span.to(self.prev_span());
                    e = self.mk(ExprKind::Index(Box::new(e), Box::new(idx)), sp);
                }
                T::Question => {
                    let sp = e.span.to(self.bump().span);
                    e = self.mk(ExprKind::Try(Box::new(e)), sp);
                }
                // postfix `x!` (no space before it) is `x.unwrap()`
                T::Bang if self.prev_span().hi == self.span().lo => {
                    let bsp = self.bump().span;
                    let sp = e.span.to(bsp);
                    let name = Ident { name: "unwrap".into(), span: bsp };
                    e = self.mk(ExprKind::MethodCall { recv: Box::new(e), name, args: vec![] }, sp);
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn str_parts(&mut self, pieces: Vec<StrPiece>) -> Vec<StrPart> {
        let mut out = vec![];
        for p in pieces {
            match p {
                StrPiece::Lit(s) => out.push(StrPart::Lit(s)),
                StrPiece::Expr(sp) => {
                    let text = &self.src[sp.lo as usize..sp.hi as usize];
                    let lexed = lex(text, self.file, sp.lo, self.diags);
                    let mut sub = Parser {
                        toks: lexed.tokens,
                        pos: 0,
                        src: self.src,
                        file: self.file,
                        ids: self.ids,
                        diags: self.diags,
                        no_struct: false,
                        is_std: self.is_std,
                        comments: &[],
                    };
                    match sub.expr() {
                        Ok(e) => {
                            sub.skip_nl();
                            if !sub.at(&T::Eof) {
                                let s2 = sub.span();
                                sub.diags.push(Diag::new("E006", s2, "unexpected text in interpolation").fix("\\{", Span::new(sp.file, sp.lo - 1, sp.lo)));
                            }
                            out.push(StrPart::Expr(e));
                        }
                        Err(()) => {
                            let e = Expr { id: self.ids.next(), kind: ExprKind::Err, span: sp };
                            out.push(StrPart::Expr(e));
                        }
                    }
                }
            }
        }
        out
    }

    fn primary(&mut self) -> PResult<Expr> {
        let lo = self.span();
        let t = self.peek().clone();
        match t {
            T::Int(n) => {
                self.bump();
                Ok(self.mk(ExprKind::Int(n), lo))
            }
            T::Float(f) => {
                self.bump();
                Ok(self.mk(ExprKind::Float(f), lo))
            }
            T::Byte(b) => {
                self.bump();
                Ok(self.mk(ExprKind::Byte(b), lo))
            }
            T::True | T::False => {
                self.bump();
                Ok(self.mk(ExprKind::Bool(t == T::True), lo))
            }
            T::Str(pieces) => {
                self.bump();
                let parts = self.str_parts(pieces);
                Ok(self.mk(ExprKind::Str(parts), lo))
            }
            T::Raw(s) => {
                self.bump();
                Ok(self.mk(ExprKind::Str(vec![StrPart::Lit(s)]), lo))
            }
            T::SelfKw => {
                self.bump();
                Ok(self.mk(ExprKind::SelfVal, lo))
            }
            T::LParen => {
                self.bump();
                if self.at(&T::RParen) {
                    let sp = lo.to(self.span());
                    self.diags.push(Diag::new(
                        "E003",
                        sp,
                        "`()` is not a value: a function returning nothing or `!E` succeeds by reaching its end (delete `Ok(())`/`return ()`)",
                    ));
                    self.bump();
                    return Ok(self.mk(ExprKind::Bool(true), sp));
                }
                let saved = self.no_struct;
                self.no_struct = false;
                let e = self.expr();
                self.no_struct = saved;
                let mut e = e?;
                if self.at(&T::Comma) {
                    let sp = self.span();
                    self.diags.push(Diag::new("E003", sp, "tuples do not exist in Keel; define a struct"));
                    return Err(());
                }
                self.expect(T::RParen)?;
                e.span = lo.to(self.prev_span());
                Ok(e)
            }
            T::LBracket => {
                self.bump();
                let saved = self.no_struct;
                self.no_struct = false;
                let mut elems = vec![];
                loop {
                    if self.at(&T::RBracket) {
                        break;
                    }
                    match self.expr() {
                        Ok(e) => elems.push(e),
                        Err(()) => {
                            self.no_struct = saved;
                            return Err(());
                        }
                    }
                    if elems.len() == 1 && self.eat(&T::Semi) {
                        // `[x; n]` is `Vec.fill(n, x)`
                        let n = self.expr();
                        self.no_struct = saved;
                        let n = n?;
                        self.expect(T::RBracket)?;
                        let sp = lo.to(self.prev_span());
                        let x = elems.pop().unwrap();
                        let recv = self.mk(ExprKind::TypePath { module: None, name: Ident { name: "Vec".into(), span: lo }, args: vec![], variant: None }, lo);
                        let name = Ident { name: "fill".into(), span: lo };
                        let args = vec![Arg { mode: Mode::Read, mode_span: None, expr: n }, Arg { mode: Mode::Read, mode_span: None, expr: x }];
                        return Ok(self.mk(ExprKind::MethodCall { recv: Box::new(recv), name, args }, sp));
                    }
                    if !self.eat(&T::Comma) {
                        break;
                    }
                }
                self.no_struct = saved;
                self.expect(T::RBracket)?;
                Ok(self.mk(ExprKind::VecLit(elems), lo.to(self.prev_span())))
            }
            T::LBrace => {
                let b = self.block()?;
                let sp = b.span;
                Ok(self.mk(ExprKind::Block(b), sp))
            }
            T::If => self.if_expr(),
            T::Match => {
                self.bump();
                let own = self.eat(&T::Own);
                let mutable = !own && self.eat(&T::Mut);
                let scrut = self.expr_ns()?;
                self.expect(T::LBrace)?;
                let saved = self.no_struct;
                self.no_struct = false;
                let mut arms = vec![];
                loop {
                    self.skip_nl();
                    if self.at(&T::RBrace) || self.at(&T::Eof) {
                        break;
                    }
                    let start = self.pos;
                    match self.arm() {
                        Ok(a) => {
                            arms.push(a);
                            self.eat(&T::Comma);
                            if !matches!(self.peek(), T::Newline | T::RBrace) {
                                self.err_expected("a newline between match arms", "");
                                self.sync_stmt();
                            }
                        }
                        Err(()) => {
                            if self.pos == start {
                                self.bump();
                            }
                            self.sync_stmt();
                        }
                    }
                }
                self.no_struct = saved;
                self.expect(T::RBrace)?;
                Ok(self.mk(ExprKind::Match { own, mutable, scrut: Box::new(scrut), arms }, lo.to(self.prev_span())))
            }
            T::View => {
                self.bump();
                let mutable = self.eat(&T::Mut);
                let bind = self.binder()?;
                self.expect(T::In)?;
                let saved = self.no_struct;
                self.no_struct = true;
                let src = self.expr_range();
                self.no_struct = saved;
                let src = src?;
                let body = self.block()?;
                Ok(self.mk(ExprKind::View { mutable, bind, src: Box::new(src), body }, lo.to(self.prev_span())))
            }
            T::Spawn => {
                self.bump();
                let e = self.postfix()?;
                let sp = lo.to(e.span);
                Ok(self.mk(ExprKind::Spawn(Box::new(e)), sp))
            }
            T::Unsafe => {
                self.bump();
                let body = self.block()?;
                let reason = if self.eat(&T::Reason) {
                    match self.peek().clone() {
                        T::Str(p) => {
                            self.bump();
                            Some(p.iter().map(|x| if let StrPiece::Lit(s) = x { s.clone() } else { String::new() }).collect())
                        }
                        T::Raw(s) => {
                            self.bump();
                            Some(s)
                        }
                        _ => {
                            self.err_expected("a reason string", "\"...\"");
                            return Err(());
                        }
                    }
                } else {
                    let sp = self.prev_span().end();
                    self.diags.push(Diag::new("E306", lo, "unsafe block needs reason \"...\"").fix(" reason \"TODO\"", sp));
                    None
                };
                Ok(self.mk(ExprKind::Unsafe { body, reason }, lo.to(self.prev_span())))
            }
            T::Return => {
                self.bump();
                let v = if self.starts_expr() && !self.at(&T::Else) { Some(Box::new(self.expr()?)) } else { None };
                Ok(self.mk(ExprKind::Return(v), lo.to(self.prev_span())))
            }
            T::Break => {
                self.bump();
                Ok(self.mk(ExprKind::Break, lo))
            }
            T::Continue => {
                self.bump();
                Ok(self.mk(ExprKind::Continue, lo))
            }
            T::Ident(name) => {
                // module-qualified type path: json.Json, http.Req{...}
                if *self.peek_at(1) == T::Dot && matches!(self.peek_at(2), T::TName(_)) && !is_prim(&name) {
                    let m = self.ident()?;
                    self.bump();
                    return self.type_path(Some(m));
                }
                self.bump();
                Ok(self.mk(ExprKind::Ident(name), lo))
            }
            T::TName(_) => self.type_path(None),
            T::Underscore => {
                self.bump();
                self.diags.push(Diag::new("E101", lo, "'_' can only be used in patterns and loop variables"));
                Ok(self.mk(ExprKind::Err, lo))
            }
            _ => {
                self.err_expected("an expression", "");
                Err(())
            }
        }
    }

    fn type_path(&mut self, module: Option<Ident>) -> PResult<Expr> {
        let lo = module.as_ref().map(|m| m.span).unwrap_or(self.span());
        let name = self.tname()?;
        let args = if self.at(&T::Lt) { self.targs_opt()? } else { vec![] };
        let mut variant = None;
        if *self.peek() == T::Dot && matches!(self.peek_at(1), T::TName(_)) {
            self.bump();
            variant = Some(self.tname()?);
        } else if *self.peek() == T::ColonColon && matches!(self.peek_at(1), T::TName(_)) {
            let sp = self.span();
            self.diags.push(Diag::new("E010", sp, "'::' is not used in Keel").fix(".", sp));
            self.bump();
            variant = Some(self.tname()?);
        }
        if variant.is_none() && self.at(&T::LBrace) && !self.no_struct {
            // struct literal
            self.bump();
            let mut fields = vec![];
            loop {
                self.skip_nl();
                if self.at(&T::RBrace) {
                    break;
                }
                let f = self.ident()?;
                let value = if self.eat(&T::Colon) {
                    self.skip_nl();
                    self.expr()?
                } else {
                    self.mk(ExprKind::Ident(f.name.clone()), f.span)
                };
                fields.push((f, value));
                if !self.eat(&T::Comma) && !self.at(&T::Newline) && !self.at(&T::RBrace) {
                    self.err_expected("',' or '}'", "");
                    return Err(());
                }
            }
            self.expect(T::RBrace)?;
            return Ok(self.mk(ExprKind::StructLit { module, name, args, fields }, lo.to(self.prev_span())));
        }
        Ok(self.mk(ExprKind::TypePath { module, name, args, variant }, lo.to(self.prev_span())))
    }

    fn if_expr(&mut self) -> PResult<Expr> {
        let lo = self.expect(T::If)?;
        let cond = self.expr_ns()?;
        let then = self.block()?;
        let els = if self.eat(&T::Else) {
            if self.at(&T::If) {
                Some(Box::new(self.if_expr()?))
            } else {
                let b = self.block()?;
                let sp = b.span;
                Some(Box::new(self.mk(ExprKind::Block(b), sp)))
            }
        } else {
            None
        };
        Ok(self.mk(ExprKind::If { cond: Box::new(cond), then, els }, lo.to(self.prev_span())))
    }

    fn arm(&mut self) -> PResult<Arm> {
        let lo = self.span();
        let pat = self.pattern()?;
        let guard = if self.eat(&T::If) { Some(self.expr()?) } else { None };
        if !self.eat(&T::FatArrow) {
            if self.at(&T::ThinArrow) || self.at(&T::Colon) {
                let sp = self.span();
                self.diags.push(Diag::new("E003", sp, "match arms use '=>'").fix("=>", sp));
                self.bump();
            } else {
                self.err_expected("'=>'", "=> ");
                return Err(());
            }
        }
        self.skip_nl();
        let e = self.expr()?;
        let body = if let Some(op) = self.assign_op() {
            self.bump();
            let value = self.expr()?;
            let sp = e.span.to(value.span);
            self.mk(ExprKind::AssignExpr { op, target: Box::new(e), value: Box::new(value) }, sp)
        } else {
            e
        };
        Ok(Arm { pat, guard, span: lo.to(body.span), body })
    }

    fn pattern(&mut self) -> PResult<Pat> {
        let first = self.pat1()?;
        if self.at(&T::Pipe) {
            let lo = first.span;
            let mut alts = vec![first];
            while self.eat(&T::Pipe) {
                alts.push(self.pat1()?);
            }
            let sp = lo.to(alts.last().unwrap().span);
            return Ok(Pat { id: self.ids.next(), kind: PatKind::Or(alts), span: sp });
        }
        Ok(first)
    }

    fn pat1(&mut self) -> PResult<Pat> {
        let lo = self.span();
        let kind = match self.peek().clone() {
            T::Underscore => {
                self.bump();
                PatKind::Wild
            }
            T::Ident(s) => {
                self.bump();
                PatKind::Bind(Ident { name: s, span: lo })
            }
            T::Int(n) => {
                self.bump();
                PatKind::Int(n as i128)
            }
            T::Minus => {
                self.bump();
                match self.peek().clone() {
                    T::Int(n) => {
                        self.bump();
                        PatKind::Int(-(n as i128))
                    }
                    _ => {
                        self.err_expected("a number", "");
                        return Err(());
                    }
                }
            }
            T::Byte(b) => {
                self.bump();
                PatKind::Byte(b)
            }
            T::Str(p) => {
                self.bump();
                if p.iter().any(|x| matches!(x, StrPiece::Expr(_))) {
                    self.diags.push(Diag::new("E006", lo, "patterns cannot interpolate"));
                }
                PatKind::Str(p.iter().map(|x| if let StrPiece::Lit(s) = x { s.clone() } else { String::new() }).collect())
            }
            T::Raw(s) => {
                self.bump();
                PatKind::Str(s)
            }
            T::True | T::False => {
                let b = self.bump().t == T::True;
                PatKind::Bool(b)
            }
            T::TName(_) => {
                let first = self.tname()?;
                let (enum_name, name) = if self.at(&T::Dot) || self.at(&T::ColonColon) {
                    if self.at(&T::ColonColon) {
                        let sp = self.span();
                        self.diags.push(Diag::new("E010", sp, "'::' is not used in Keel").fix(".", sp));
                    }
                    self.bump();
                    let v = self.tname()?;
                    (Some(first), v)
                } else {
                    (None, first)
                };
                let mut args = vec![];
                if self.eat(&T::LParen) {
                    loop {
                        if self.at(&T::RParen) {
                            break;
                        }
                        args.push(self.pattern()?);
                        if !self.eat(&T::Comma) {
                            break;
                        }
                    }
                    self.expect(T::RParen)?;
                }
                PatKind::Variant { enum_name, name, args }
            }
            _ => {
                self.err_expected("a pattern", "");
                return Err(());
            }
        };
        Ok(Pat { id: self.ids.next(), kind, span: lo.to(self.prev_span()) })
    }
}

pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(src: &str) -> (File, Vec<&'static str>) {
        let ids = IdGen::new();
        let mut d = Diags::default();
        let r = parse_file(src, 0, "m", false, &ids, &mut d);
        (r.file, d.list.iter().map(|d| d.code).collect())
    }
    #[test]
    fn reference_syntax() {
        let (f, errs) = parse(
            "fn load_user(id UserId, mut db Db) User !DbErr +db {\n  row := db.query(\"SELECT * FROM users WHERE id=?\", id)?\n  User.from_row(own row)\n}\n\nenum Shape { Circle(f64), Rect(f64, f64) }\n\nfn area(s Shape) f64 {\n  match s {\n    Circle(r) => 3.14159 * r * r\n    Rect(w, h) => w * h\n  }\n}\n",
        );
        assert!(errs.is_empty(), "{:?}", errs);
        assert_eq!(f.items.len(), 3);
        match &f.items[0].kind {
            ItemKind::Fn(fd) => {
                assert_eq!(fd.sig.params[1].mode, Mode::Mut);
                assert!(fd.sig.err.is_some());
                assert_eq!(fd.sig.effects[0].name, "db");
                assert_eq!(fd.body.stmts.len(), 1);
                assert!(fd.body.tail.is_some());
            }
            _ => panic!(),
        }
    }
    #[test]
    fn generics_and_methods() {
        let (f, errs) = parse("fn Stack<T>.push(mut self, own x T) +alloc { self.items.push(own x) }\nfn max<T: Ord>(a T, b T) T { if a > b { a } else { b } }\n");
        assert!(errs.is_empty(), "{:?}", errs);
        assert_eq!(f.items.len(), 2);
    }
    #[test]
    fn struct_literal_vs_block() {
        let (_, errs) = parse("fn f(x Point) bool { if x == Origin { true } else { false } }\nfn g() Point { Point{x: 1, y: 2} }\n");
        assert!(errs.is_empty(), "{:?}", errs);
    }
    #[test]
    fn generic_expr_disambiguation() {
        let (_, errs) = parse("fn f(a i64, b i64) bool { v := Vec<i64>.new()\n a < b }\n");
        assert!(errs.is_empty(), "{:?}", errs);
    }
    #[test]
    fn foreign_syntax_errors() {
        assert_eq!(parse("fn f() -> i64 { 1 }\n").1, vec!["E008"]);
        assert_eq!(parse("fn f(x: i64) i64 { x }\n").1, vec!["E009"]);
        assert_eq!(parse("fn f() { let x = 1 }\n").1, vec!["E007"]);
        assert_eq!(parse("fn f() { x := Shape::Circle(1.0) }\n").1, vec!["E010"]);
        assert_eq!(parse("fn f(v Vec<i64>) { g(&v) }\n").1, vec!["E011"]);
        assert_eq!(parse("fn f(a i64) bool { 1 < a < 3 }\n").1, vec!["E012"]);
        assert_eq!(parse("fn f() { x := 1..3 }\n").1, vec!["E013"]);
        assert_eq!(parse("fn f() !Error { Ok(()) }\n").1, vec!["E003"]);
    }
    #[test]
    fn recovery_reports_multiple_errors() {
        let (f, errs) = parse("fn a() { x := ) }\nfn b() { y := ] }\nfn c() i64 { 1 }\n");
        assert_eq!(errs.len(), 2, "{:?}", errs);
        assert_eq!(f.items.len(), 3);
    }
    #[test]
    fn match_arms_and_patterns() {
        let (_, errs) = parse("fn f(x ?i64) i64 {\n  match x {\n    Some(1) | Some(2) => 1\n    Some(n) if n > 5 => n\n    Some(_) => 0\n    None => return 0\n  }\n}\n");
        assert!(errs.is_empty(), "{:?}", errs);
    }
    #[test]
    fn contracts_and_tests() {
        let (f, errs) = parse("test \"x\" { assert 1 == 1 }\nadd requires a > 0\nStack.pop ensures result != None\n");
        assert!(errs.is_empty(), "{:?}", errs);
        assert_eq!(f.items.len(), 3);
    }
    #[test]
    fn interpolation_parses_expressions() {
        let (_, errs) = parse("fn f(n i64) Str +alloc { \"n = {n + 1} {g(\"x\")}\" }\n");
        assert!(errs.is_empty(), "{:?}", errs);
    }
    #[test]
    fn all_examples_parse() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples");
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "kl") {
                let src = std::fs::read_to_string(&p).unwrap();
                let (_, errs) = parse(&src);
                assert!(errs.is_empty(), "{}: {:?}", p.display(), errs);
            }
        }
    }
}
