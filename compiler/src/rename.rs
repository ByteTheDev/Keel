//! Plans a rename, refusing any that could change what the program means.
use crate::diag::Diags;
use crate::driver::{self, Checked, Input};
use crate::lexer::{self, StrPiece, T};
use crate::map::HashMap;
use crate::nav::{self, Occ, Sym};
use crate::span::Span;

/// The name at byte `at` of file `file`, if it may be renamed.
fn target<'a>(c: &Checked, occs: &'a [Occ], file: u32, at: u32) -> Result<&'a Occ, String> {
    let o = nav::occurrence_at(occs, file, at).ok_or("nothing to rename here: this is not a name declared in your files")?;
    let name = &o.name;
    let p = &c.program;
    if name == "self" {
        return Err("'self' is a keyword and cannot be renamed".into());
    }
    match o.sym {
        Sym::Other => return Err(format!("'{name}' is a module or built in, and cannot be renamed")),
        Sym::Def(s) => {
            let f = p.sm.file(s.file);
            if f.is_std {
                return Err(format!("'{name}' belongs to the standard library"));
            }
            if f.path.replace('\\', "/").contains("/vendor/") {
                return Err(format!("'{name}' belongs to a vendored package"));
            }
            if let Some(d) = p.fns.iter().find(|d| d.span == s) {
                if d.abi.is_some() {
                    return Err(format!("'{name}' is a C function; its name must match the C symbol"));
                }
                if d.name == "main" && d.module == "main" && d.owner_name.is_none() {
                    return Err("'main' is the entry point and cannot be renamed".into());
                }
            }
        }
        Sym::Local(_) => {}
    }
    if !occs.iter().any(|x| x.sym == o.sym && x.decl) || !nav::written(c, o) {
        return Err(format!("'{name}' has no declaration in your files"));
    }
    Ok(o)
}

/// The span and current text of the name to rename.
pub fn prepare(c: &Checked, file: u32, at: u32) -> Result<(Span, String), String> {
    let occs = nav::occurrences(c);
    target(c, &occs, file, at).map(|o| (o.span, o.name.clone()))
}

/// `new` must be one identifier of the same class as `old` (`IDENT` or `TNAME`).
fn valid(old: &str, new: &str) -> Result<(), String> {
    let upper = old.starts_with(|c: char| c.is_ascii_uppercase());
    let mut diags = Diags::default();
    let tokens = lexer::lex(new, 0, 0, &mut diags).tokens;
    let whole = tokens.first().is_some_and(|t| t.span.lo == 0 && t.span.hi as usize == new.len());
    let ok = whole
        && !diags.has_errors()
        && match tokens.first().map(|t| &t.t) {
            Some(T::Ident(_)) => !upper && crate::resolve::prim_ty(new).is_none(),
            Some(T::TName(_)) => upper,
            _ => false,
        };
    if ok {
        Ok(())
    } else if upper {
        Err(format!("'{new}' is not a valid name here: types and variants start with an uppercase letter"))
    } else {
        Err(format!("'{new}' is not a valid name here: it must start with a lowercase letter or '_' and not be a keyword"))
    }
}

/// Every token spelled `name` in `src[lo..hi]`, including inside string interpolations.
fn tokens_named(src: &str, file: u32, lo: u32, hi: u32, name: &str, out: &mut Vec<Span>) {
    let tokens = lexer::lex(&src[lo as usize..hi as usize], file, lo, &mut Diags::default()).tokens;
    for t in tokens {
        match t.t {
            T::Ident(n) | T::TName(n) if n == name => out.push(t.span),
            T::Str(pieces) => {
                for p in pieces {
                    if let StrPiece::Expr(s) = p {
                        tokens_named(src, file, s.lo, s.hi, name, out);
                    }
                }
            }
            _ => {}
        }
    }
}

/// For each name, the first name that means the same: unchanged by a harmless rename.
fn meaning(occs: &[Occ]) -> Vec<Option<usize>> {
    let mut first = HashMap::default();
    occs.iter().enumerate().map(|(i, o)| (o.sym != Sym::Other).then(|| *first.entry(o.sym).or_insert(i))).collect()
}

fn check(inputs: &[Input]) -> (Checked, Vec<&'static str>) {
    let mut diags = Diags::default();
    let c = driver::check(inputs, &mut diags);
    (c, diags.list.iter().map(|d| d.code).collect())
}

/// The replacements that rename the name at byte `at` of `inputs[input]` to `new`,
/// as (input index, span, text).
pub fn rename(inputs: &[Input], input: usize, at: u32, new: &str) -> Result<Vec<(usize, Span, String)>, String> {
    let (c, errors) = check(inputs);
    let p = &c.program;
    // the standard library comes first in the source map, then the inputs in order
    let std_files = p.sm.files.len() - inputs.len();
    let occs = nav::occurrences(&c);
    let t = target(&c, &occs, (std_files + input) as u32, at)?;
    let (sym, old) = (t.sym, t.name.clone());
    valid(&old, new)?;
    if new == old {
        return Ok(vec![]);
    }
    let place = |s: Span| {
        let f = p.sm.file(s.file);
        format!("{}:{}", f.path, f.line_col(s.lo).0)
    };

    for (i, inp) in inputs.iter().enumerate() {
        let mut found = vec![];
        tokens_named(&inp.src, (std_files + i) as u32, 0, inp.src.len() as u32, &old, &mut found);
        if let Some(s) = found.into_iter().find(|s| !occs.iter().any(|o| o.span == *s)) {
            return Err(format!("cannot rename safely: '{old}' at {} could not be resolved; fix the errors first", place(s)));
        }
    }

    let mut edits = vec![];
    for o in occs.iter().filter(|o| o.sym == sym) {
        if !nav::written(&c, o) {
            return Err(format!("cannot rename '{old}': {} calls it without writing its name", place(o.span)));
        }
        // `Point{x}` is both the field and the local `x`: keep the other one's name
        let shared = occs.iter().find(|x| x.span == o.span && x.sym != sym);
        let text = match (shared, sym) {
            (Some(_), Sym::Local(_)) => format!("{old}: {new}"),
            (Some(_), _) => format!("{new}: {old}"),
            (None, _) => new.to_string(),
        };
        edits.push((o.span.file as usize - std_files, o.span, text));
    }

    let mut renamed = inputs.to_vec();
    let mut order: Vec<&(usize, Span, String)> = edits.iter().collect();
    order.sort_by_key(|(i, s, _)| (*i, std::cmp::Reverse(s.lo)));
    for (i, s, text) in order {
        renamed[*i].src.replace_range(s.lo as usize..s.hi as usize, text);
    }
    let (after, new_errors) = check(&renamed);
    let mut left = errors;
    let breaks = new_errors.iter().find(|code| match left.iter().position(|e| e == *code) {
        Some(i) => {
            left.swap_remove(i);
            false
        }
        None => true,
    });
    if let Some(code) = breaks {
        return Err(format!("cannot rename '{old}' to '{new}': the program would no longer check ({code})"));
    }
    if meaning(&occs) != meaning(&nav::occurrences(&after)) {
        return Err(format!("cannot rename '{old}' to '{new}': it would change what some names refer to"));
    }
    Ok(edits)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renames the name just after `@` to `new`; returns every file afterwards.
    fn run(files: &[(&str, &str)], new: &str) -> Result<Vec<String>, String> {
        let mut cursor = None;
        let mut inputs: Vec<Input> = files
            .iter()
            .enumerate()
            .map(|(i, (module, src))| {
                if let Some(at) = src.find('@') {
                    cursor = Some((i, at as u32));
                }
                Input::new(&format!("{module}.kl"), &src.replace('@', ""), module, false)
            })
            .collect();
        let (i, at) = cursor.unwrap();
        let mut edits = rename(&inputs, i, at, new)?;
        edits.sort_by_key(|(i, s, _)| (*i, std::cmp::Reverse(s.lo)));
        for (i, s, text) in edits {
            inputs[i].src.replace_range(s.lo as usize..s.hi as usize, &text);
        }
        Ok(inputs.into_iter().map(|i| i.src).collect())
    }

    fn one(src: &str, new: &str) -> Result<String, String> {
        run(&[("main", src)], new).map(|mut v| v.remove(0))
    }

    fn refused(src: &str, new: &str, why: &str) {
        let got = one(src, new).unwrap_err();
        assert!(got.contains(why), "{src:?} -> {new}: {got}");
    }

    #[test]
    fn edits_only_the_identifiers_of_one_binding() {
        let src = "fn main() {\n  @x := 1\n  if true {\n    x := 2\n    print(x)\n  }\n  print(\"x = {x}\") // x\n}\n";
        let want = "fn main() {\n  y := 1\n  if true {\n    x := 2\n    print(x)\n  }\n  print(\"x = {y}\") // x\n}\n";
        assert_eq!(one(src, "y").unwrap(), want);
    }

    #[test]
    fn crosses_modules_and_updates_contracts() {
        let shop = "struct Item { price int }\nfn @taxed(it Item) int { it.price * 2 }\ntaxed requires it.price > 0\n";
        let main = "fn taxed() int { 0 }\nfn main() {\n  print(shop.taxed(shop.Item{price: 1}) + taxed())\n}\n";
        // contracts belong in a test file; the E502 here must not block the rename
        let got = run(&[("shop", shop), ("main", main)], "with_tax").unwrap();
        assert_eq!(got[0], shop.replace('@', "").replace("taxed", "with_tax"));
        assert_eq!(got[1], main.replace("shop.taxed", "shop.with_tax"));
    }

    #[test]
    fn keeps_the_other_side_of_a_field_shorthand() {
        let src = "struct P { @x int }\nfn main() {\n  x := 1\n  print(P{x}.x + x)\n}\n";
        assert_eq!(one(src, "wide").unwrap(), "struct P { wide int }\nfn main() {\n  x := 1\n  print(P{wide: x}.wide + x)\n}\n");
        let src = "struct P { x int }\nfn main() {\n  @x := 1\n  print(P{x}.x + x)\n}\n";
        assert_eq!(one(src, "n").unwrap(), "struct P { x int }\nfn main() {\n  n := 1\n  print(P{x: n}.x + n)\n}\n");
    }

    #[test]
    fn refuses_what_has_no_user_declaration() {
        refused("fn main() { @print(1) }\n", "show", "standard library");
        refused("fn main() { print(math.@sqrt(4.0)) }\n", "root", "standard library");
        refused("fn main() { print(@math.sqrt(4.0)) }\n", "m", "module or built in");
        refused("fn f(x @int) {}\nfn main() {}\n", "num", "module or built in");
        refused("@fn main() {}\n", "f", "nothing to rename");
        refused("fn main() {\n  x := @true\n}\n", "y", "nothing to rename");
        refused("fn main() { print(\"@hi\") }\n", "y", "nothing to rename");
        refused("// @hi\nfn main() {}\n", "y", "nothing to rename");
        refused("struct P {}\nfn P.f(@self) {}\nfn main() {}\n", "me", "keyword");
        refused("fn @main() {}\n", "start", "entry point");
        refused("extern \"c\" fn @abs(x i32) i32 +unsafe\nfn main() {}\n", "a", "C function");
    }

    #[test]
    fn refuses_invalid_names() {
        let var = "fn main() {\n  @x := 1\n  print(x)\n}\n";
        for bad in ["Big", "1x", "a b", "a.b", "", "_", "for", "int", "y // z", " y", "\"y\""] {
            refused(var, bad, "not a valid name");
        }
        assert!(one(var, "_y2").is_ok());
        for src in ["struct @P {}\nfn main() {}\n", "enum E { @A }\nfn main() {}\n"] {
            refused(src, "low", "uppercase");
            assert!(one(src, "New").is_ok());
        }
    }

    #[test]
    fn refuses_collisions_and_capture() {
        refused("fn main() {\n  @a := 1\n  b := 2\n  print(a + b)\n}\n", "b", "no longer check");
        refused("fn @f() {}\nfn g() {}\nfn main() { f() }\n", "g", "no longer check");
        // the caller's local would take over the call, and both are ints
        let src = "fn @one() int { 1 }\nfn other() int { 2 }\nfn main() {\n  two := other\n  print(one() + two())\n}\n";
        refused(src, "two", "change what some names refer to");
        // `a.n` would start to mean the other module
        let a = "fn @f() {}\n";
        let main = "fn main() {\n  g := 1\n  a.f()\n  print(g)\n}\n";
        assert!(run(&[("a", a), ("main", main)], "g").is_ok());
        // a user method takes precedence over the built-in one
        refused("struct P {}\nfn Vec<T>.@size(self) int { 0 }\nfn main() {\n  v := [1]\n  print(v.size() + v.len())\n}\n", "len", "change what some names refer to");
    }

    #[test]
    fn refuses_unwritten_calls_and_broken_trait_bounds() {
        let src = "struct B {}\nfn B.@contains(self, x int) bool { x == 0 }\nfn main() {\n  print(0 in B{})\n}\n";
        refused(src, "has", "without writing its name");
        let src = "trait Named { fn name(self) Str }\nstruct P {}\nfn P.@name(self) Str { \"p\" }\nfn f<T: Named>(x T) Str { x.name() }\nfn main() { print(f(P{})) }\n";
        refused(src, "title", "no longer check");
    }

    #[test]
    fn errors_elsewhere_are_allowed_but_unresolved_uses_are_not() {
        let src = "fn @f() int { 1 }\nfn main() {\n  x := f() + true\n}\n";
        assert_eq!(one(src, "g").unwrap(), "fn g() int { 1 }\nfn main() {\n  x := g() + true\n}\n");
        // typeck does not run after a syntax error, so the method call is unknown
        let src = "struct P {}\nfn P.@f(self) {}\nfn main() { P{}.f() }\nfn broken( {\n";
        refused(src, "g", "could not be resolved");
    }
}
