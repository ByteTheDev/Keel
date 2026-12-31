//! Selector AST, parsing, specificity and right-to-left matching.
//!
//! Matching is generic over [`SelectorElement`], so the DOM (or any tree) can be matched without
//! this crate knowing about it.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementState {
    Hover,
    Active,
    Focus,
    FocusVisible,
    FocusWithin,
    Disabled,
    Checked,
    Open,
    PopoverOpen,
    Modal,
}

pub trait SelectorElement: Sized + Clone {
    /// Stable numeric identity (DOM node id). Defaults to 0 for lightweight test mocks,
    /// which therefore do not participate in container queries.
    fn node_id(&self) -> u64 {
        0
    }
    fn tag(&self) -> &str;
    fn id(&self) -> Option<&str>;
    fn has_class(&self, class: &str) -> bool;
    fn attr(&self, name: &str) -> Option<&str>;
    /// Pre-split class list, when the implementor caches it (avoids re-splitting the
    /// `class` attribute on every candidate lookup). Defaults to `None`, which falls
    /// back to splitting `attr("class")`.
    fn classes(&self) -> Option<&[String]> {
        None
    }
    fn parent_element(&self) -> Option<Self>;
    fn prev_sibling_element(&self) -> Option<Self>;
    fn next_sibling_element(&self) -> Option<Self>;
    /// Direct element children, for `:has()` (default: none; DOM overrides).
    fn child_elements(&self) -> Vec<Self> {
        Vec::new()
    }
    /// All element descendants, derived from [`child_elements`](Self::child_elements).
    fn descendant_elements(&self) -> Vec<Self> {
        let mut out = Vec::new();
        let mut stack = self.child_elements();
        while let Some(n) = stack.pop() {
            out.push(n.clone());
            stack.extend(n.child_elements());
        }
        out
    }
    fn has_state(&self, state: ElementState) -> bool;
    fn is_root(&self) -> bool;
    fn is_empty(&self) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AttrOp {
    Exists,
    Equals,
    Includes,  // ~=
    DashMatch, // |=
    Prefix,    // ^=
    Suffix,    // $=
    Substring, // *=
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttrSelector {
    pub name: String,
    pub op: AttrOp,
    pub value: String,
    pub case_insensitive: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HasSelector {
    /// Leading combinator of the relative selector: `None` = descendant,
    /// `Some(Child)` = `>`, `Some(NextSibling)` = `+`, `Some(SubsequentSibling)` = `~`.
    pub combinator: Option<Combinator>,
    pub selector: Selector,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PseudoClass {
    Hover,
    Active,
    Focus,
    FocusVisible,
    FocusWithin,
    Disabled,
    Enabled,
    Checked,
    Open,
    PopoverOpen,
    Modal,
    Root,
    Empty,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    NthChild(i32, i32),
    NthLastChild(i32, i32),
    NthOfType(i32, i32),
    Not(Vec<Selector>),
    Is(Vec<Selector>),
    Where(Vec<Selector>),
    Has(Vec<HasSelector>),
    /// Recognised but never matching (e.g. `:visited`, `:link` is treated as `a[href]`).
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PseudoElement {
    Before,
    After,
    Backdrop,
    Placeholder,
    Selection,
    Other,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Compound {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub extra_ids: Vec<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSelector>,
    pub pseudos: Vec<PseudoClass>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Selector {
    /// Leftmost compound first; the last compound is the subject.
    pub compounds: Vec<Compound>,
    /// `combinators[i]` joins `compounds[i]` and `compounds[i + 1]`.
    pub combinators: Vec<Combinator>,
    pub pseudo_element: Option<PseudoElement>,
    pub specificity: (u32, u32, u32),
}

impl Selector {
    pub fn parse_list(input: &str) -> Vec<Selector> {
        split_top_level(input, ',')
            .iter()
            .filter_map(|s| Selector::parse(s.trim()))
            .collect()
    }

    pub fn parse(input: &str) -> Option<Selector> {
        let chars: Vec<char> = input.trim().chars().collect();
        if chars.is_empty() {
            return None;
        }
        let mut i = 0;
        let mut compounds = Vec::new();
        let mut combinators = Vec::new();
        let mut pseudo_element = None;
        let mut spec = (0u32, 0u32, 0u32);
        loop {
            let (compound, pe, next, s) = parse_compound(&chars, i)?;
            if pe.is_some() {
                pseudo_element = pe;
            }
            spec.0 += s.0;
            spec.1 += s.1;
            spec.2 += s.2;
            compounds.push(compound);
            i = next;
            // combinator
            let mut saw_space = false;
            while i < chars.len() && chars[i].is_whitespace() {
                saw_space = true;
                i += 1;
            }
            if i >= chars.len() {
                break;
            }
            let comb = match chars[i] {
                '>' => {
                    i += 1;
                    Combinator::Child
                }
                '+' => {
                    i += 1;
                    Combinator::NextSibling
                }
                '~' => {
                    i += 1;
                    Combinator::SubsequentSibling
                }
                _ if saw_space => Combinator::Descendant,
                _ => return None,
            };
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            if i >= chars.len() {
                return None;
            }
            combinators.push(comb);
        }
        Some(Selector { compounds, combinators, pseudo_element, specificity: spec })
    }

    pub fn matches<E: SelectorElement>(&self, el: &E) -> bool {
        if self.pseudo_element.is_some() {
            return false;
        }
        self.matches_subject(el)
    }

    /// Match ignoring the pseudo-element (used to find the originating element of `::before`).
    pub fn matches_subject<E: SelectorElement>(&self, el: &E) -> bool {
        self.match_from(self.compounds.len() - 1, el)
    }

    fn match_from<E: SelectorElement>(&self, idx: usize, el: &E) -> bool {
        if !compound_matches(&self.compounds[idx], el) {
            return false;
        }
        if idx == 0 {
            return true;
        }
        match self.combinators[idx - 1] {
            Combinator::Child => el.parent_element().is_some_and(|p| self.match_from(idx - 1, &p)),
            Combinator::Descendant => {
                let mut cur = el.parent_element();
                while let Some(p) = cur {
                    if self.match_from(idx - 1, &p) {
                        return true;
                    }
                    cur = p.parent_element();
                }
                false
            }
            Combinator::NextSibling => el.prev_sibling_element().is_some_and(|p| self.match_from(idx - 1, &p)),
            Combinator::SubsequentSibling => {
                let mut cur = el.prev_sibling_element();
                while let Some(p) = cur {
                    if self.match_from(idx - 1, &p) {
                        return true;
                    }
                    cur = p.prev_sibling_element();
                }
                false
            }
        }
    }
    fn match_from_scoped<E: SelectorElement>(&self, idx: usize, el: &E, scope_id: u64, leading: Option<Combinator>) -> bool {
        if !compound_matches(&self.compounds[idx], el) {
            return false;
        }
        if idx == 0 {
            return match leading {
                None | Some(Combinator::Descendant) => is_strict_descendant_of(el, scope_id),
                Some(Combinator::Child) => el.parent_element().is_some_and(|p| p.node_id() == scope_id),
                Some(Combinator::NextSibling) => el.prev_sibling_element().is_some_and(|p| p.node_id() == scope_id),
                Some(Combinator::SubsequentSibling) => is_following_sibling_of(el, scope_id),
            };
        }
        match self.combinators[idx - 1] {
            Combinator::Child => el.parent_element().is_some_and(|p| self.match_from_scoped(idx - 1, &p, scope_id, leading)),
            Combinator::Descendant => {
                let mut cur = el.parent_element();
                while let Some(p) = cur {
                    if p.node_id() == scope_id && matches!(leading, None | Some(Combinator::Descendant | Combinator::Child)) {
                        break;
                    }
                    if self.match_from_scoped(idx - 1, &p, scope_id, leading) {
                        return true;
                    }
                    cur = p.parent_element();
                }
                false
            }
            Combinator::NextSibling => el.prev_sibling_element().is_some_and(|p| self.match_from_scoped(idx - 1, &p, scope_id, leading)),
            Combinator::SubsequentSibling => {
                let mut cur = el.prev_sibling_element();
                while let Some(p) = cur {
                    if p.node_id() == scope_id && matches!(leading, Some(Combinator::NextSibling | Combinator::SubsequentSibling)) {
                        break;
                    }
                    if self.match_from_scoped(idx - 1, &p, scope_id, leading) {
                        return true;
                    }
                    cur = p.prev_sibling_element();
                }
                false
            }
        }
    }
}

fn is_strict_descendant_of<E: SelectorElement>(el: &E, ancestor_id: u64) -> bool {
    if ancestor_id == 0 {
        return true;
    }
    let mut cur = el.parent_element();
    while let Some(p) = cur {
        if p.node_id() == ancestor_id {
            return true;
        }
        cur = p.parent_element();
    }
    false
}

fn is_following_sibling_of<E: SelectorElement>(el: &E, prev_id: u64) -> bool {
    if prev_id == 0 {
        return true;
    }
    let mut cur = el.prev_sibling_element();
    while let Some(p) = cur {
        if p.node_id() == prev_id {
            return true;
        }
        cur = p.prev_sibling_element();
    }
    false
}

fn eq_str(a: &str, b: &str, ci: bool) -> bool {
    if ci { a.eq_ignore_ascii_case(b) } else { a == b }
}

fn starts_with_str(hay: &str, needle: &str, ci: bool) -> bool {
    if !ci {
        return hay.starts_with(needle);
    }
    hay.len() >= needle.len() && hay.as_bytes()[..needle.len()].eq_ignore_ascii_case(needle.as_bytes())
}

fn ends_with_str(hay: &str, needle: &str, ci: bool) -> bool {
    if !ci {
        return hay.ends_with(needle);
    }
    hay.len() >= needle.len() && hay.as_bytes()[hay.len() - needle.len()..].eq_ignore_ascii_case(needle.as_bytes())
}

fn contains_str(hay: &str, needle: &str, ci: bool) -> bool {
    if !ci {
        return hay.contains(needle);
    }
    if needle.is_empty() {
        return true;
    }
    let nb = needle.as_bytes();
    hay.as_bytes().windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
}

fn compound_matches<E: SelectorElement>(c: &Compound, el: &E) -> bool {
    if let Some(tag) = &c.tag {
        if !el.tag().eq_ignore_ascii_case(tag) {
            return false;
        }
    }
    if let Some(id) = &c.id {
        if el.id() != Some(id.as_str()) {
            return false;
        }
    }
    for id in &c.extra_ids {
        if el.id() != Some(id.as_str()) {
            return false;
        }
    }
    if !c.classes.iter().all(|cl| el.has_class(cl)) {
        return false;
    }
    for a in &c.attrs {
        let Some(v) = el.attr(&a.name) else { return false };
        if a.op == AttrOp::Exists {
            continue;
        }
        let want = a.value.as_str();
        let ci = a.case_insensitive;
        let ok = match a.op {
            AttrOp::Exists => true,
            AttrOp::Equals => eq_str(v, want, ci),
            AttrOp::Includes => v.split_whitespace().any(|w| eq_str(w, want, ci)),
            AttrOp::DashMatch => {
                eq_str(v, want, ci)
                    || (v.len() > want.len()
                        && v.as_bytes()[want.len()] == b'-'
                        && starts_with_str(v, want, ci))
            }
            AttrOp::Prefix => !want.is_empty() && starts_with_str(v, want, ci),
            AttrOp::Suffix => !want.is_empty() && ends_with_str(v, want, ci),
            AttrOp::Substring => !want.is_empty() && contains_str(v, want, ci),
        };
        if !ok {
            return false;
        }
    }
    c.pseudos.iter().all(|p| pseudo_matches(p, el))
}

fn sibling_position<E: SelectorElement>(el: &E, of_type: bool, from_end: bool) -> i32 {
    let mut n = 1;
    let mut cur = if from_end { el.next_sibling_element() } else { el.prev_sibling_element() };
    while let Some(s) = cur {
        if !of_type || s.tag().eq_ignore_ascii_case(el.tag()) {
            n += 1;
        }
        cur = if from_end { s.next_sibling_element() } else { s.prev_sibling_element() };
    }
    n
}

fn nth_matches(a: i32, b: i32, pos: i32) -> bool {
    if a == 0 {
        return pos == b;
    }
    let diff = pos - b;
    diff % a == 0 && diff / a >= 0
}

fn pseudo_matches<E: SelectorElement>(p: &PseudoClass, el: &E) -> bool {
    match p {
        PseudoClass::Hover => el.has_state(ElementState::Hover),
        PseudoClass::Active => el.has_state(ElementState::Active),
        PseudoClass::Focus => el.has_state(ElementState::Focus),
        PseudoClass::FocusVisible => el.has_state(ElementState::FocusVisible),
        PseudoClass::FocusWithin => el.has_state(ElementState::FocusWithin) || el.has_state(ElementState::Focus),
        PseudoClass::Disabled => el.has_state(ElementState::Disabled),
        PseudoClass::Enabled => {
            matches!(el.tag(), "button" | "input" | "select" | "textarea") && !el.has_state(ElementState::Disabled)
        }
        PseudoClass::Checked => el.has_state(ElementState::Checked),
        PseudoClass::Open => el.has_state(ElementState::Open),
        PseudoClass::PopoverOpen => el.has_state(ElementState::PopoverOpen),
        PseudoClass::Modal => el.has_state(ElementState::Modal),
        PseudoClass::Root => el.is_root(),
        PseudoClass::Empty => el.is_empty(),
        PseudoClass::FirstChild => el.prev_sibling_element().is_none(),
        PseudoClass::LastChild => el.next_sibling_element().is_none(),
        PseudoClass::OnlyChild => el.prev_sibling_element().is_none() && el.next_sibling_element().is_none(),
        PseudoClass::FirstOfType => sibling_position(el, true, false) == 1,
        PseudoClass::LastOfType => sibling_position(el, true, true) == 1,
        PseudoClass::NthChild(a, b) => nth_matches(*a, *b, sibling_position(el, false, false)),
        PseudoClass::NthLastChild(a, b) => nth_matches(*a, *b, sibling_position(el, false, true)),
        PseudoClass::NthOfType(a, b) => nth_matches(*a, *b, sibling_position(el, true, false)),
        PseudoClass::Not(list) => !list.iter().any(|s| s.matches(el)),
        PseudoClass::Is(list) | PseudoClass::Where(list) => list.iter().any(|s| s.matches(el)),
        PseudoClass::Has(list) => list.iter().any(|h| has_matches(h, el)),
        PseudoClass::Never => false,
    }
}

fn has_matches<E: SelectorElement>(h: &HasSelector, el: &E) -> bool {
    if h.selector.pseudo_element.is_some() {
        return false;
    }
    let scope_id = el.node_id();
    let multi = h.selector.compounds.len() > 1;
    let subject_idx = h.selector.compounds.len() - 1;
    let test = |cand: &E| -> bool {
        if scope_id != 0 {
            h.selector.match_from_scoped(subject_idx, cand, scope_id, h.combinator)
        } else {
            h.selector.matches(cand)
        }
    };
    let dfs_any = |roots: Vec<E>| -> bool {
        let mut stack = roots;
        while let Some(n) = stack.pop() {
            if test(&n) {
                return true;
            }
            stack.extend(n.child_elements());
        }
        false
    };
    match h.combinator {
        None | Some(Combinator::Descendant) => dfs_any(el.child_elements()),
        Some(Combinator::Child) => {
            if multi {
                dfs_any(el.child_elements())
            } else {
                el.child_elements().iter().any(|c| compound_matches(&h.selector.compounds[0], c))
            }
        }
        Some(Combinator::NextSibling) => {
            let Some(s) = el.next_sibling_element() else { return false };
            if multi {
                dfs_any(vec![s])
            } else {
                compound_matches(&h.selector.compounds[0], &s)
            }
        }
        Some(Combinator::SubsequentSibling) => {
            let mut cur = el.next_sibling_element();
            while let Some(s) = cur {
                if multi {
                    if dfs_any(vec![s.clone()]) {
                        return true;
                    }
                } else if compound_matches(&h.selector.compounds[0], &s) {
                    return true;
                }
                cur = s.next_sibling_element();
            }
            false
        }
    }
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_' || !c.is_ascii()
}

fn read_ident(chars: &[char], mut i: usize) -> (String, usize) {
    let mut s = String::new();
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            s.push(chars[i + 1]);
            i += 2;
        } else if is_ident_char(c) {
            s.push(c);
            i += 1;
        } else {
            break;
        }
    }
    (s, i)
}

type CompoundParse = (Compound, Option<PseudoElement>, usize, (u32, u32, u32));

fn parse_compound(chars: &[char], mut i: usize) -> Option<CompoundParse> {
    let mut c = Compound::default();
    let mut pe = None;
    let mut spec = (0u32, 0u32, 0u32);
    let start = i;
    while i < chars.len() {
        match chars[i] {
            '*' => i += 1,
            '#' => {
                let (name, n) = read_ident(chars, i + 1);
                if name.is_empty() {
                    return None;
                }
                if c.id.is_none() {
                    c.id = Some(name);
                } else {
                    c.extra_ids.push(name);
                }
                spec.0 += 1;
                i = n;
            }
            '.' => {
                let (name, n) = read_ident(chars, i + 1);
                if name.is_empty() {
                    return None;
                }
                c.classes.push(name);
                spec.1 += 1;
                i = n;
            }
            '[' => {
                let mut quote: Option<char> = None;
                let mut escaped = false;
                let mut close = None;
                let mut j = i + 1;
                while j < chars.len() {
                    let ch = chars[j];
                    if let Some(q) = quote {
                        if escaped {
                            escaped = false;
                        } else if ch == '\\' {
                            escaped = true;
                        } else if ch == q {
                            quote = None;
                        }
                    } else if ch == '"' || ch == '\'' {
                        quote = Some(ch);
                    } else if ch == ']' {
                        close = Some(j);
                        break;
                    }
                    j += 1;
                }
                let close = close?;
                let body: String = chars[i + 1..close].iter().collect();
                c.attrs.push(parse_attr(&body)?);
                spec.1 += 1;
                i = close + 1;
            }
            ':' => {
                let double = chars.get(i + 1) == Some(&':');
                let (name, mut n) = read_ident(chars, i + if double { 2 } else { 1 });
                let name = name.to_ascii_lowercase();
                let mut arg: Option<String> = None;
                if chars.get(n) == Some(&'(') {
                    let mut depth = 0;
                    let mut j = n;
                    while j < chars.len() {
                        if chars[j] == '(' {
                            depth += 1;
                        } else if chars[j] == ')' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        j += 1;
                    }
                    if j >= chars.len() {
                        return None;
                    }
                    arg = Some(chars[n + 1..j].iter().collect());
                    n = j + 1;
                }
                i = n;
                if double || matches!(name.as_str(), "before" | "after" | "first-line" | "first-letter") {
                    pe = Some(match name.as_str() {
                        "before" => PseudoElement::Before,
                        "after" => PseudoElement::After,
                        "backdrop" => PseudoElement::Backdrop,
                        "placeholder" => PseudoElement::Placeholder,
                        "selection" => PseudoElement::Selection,
                        _ => PseudoElement::Other,
                    });
                    spec.2 += 1;
                    continue;
                }
                let pc = match (name.as_str(), arg) {
                    ("hover", None) => PseudoClass::Hover,
                    ("active", None) => PseudoClass::Active,
                    ("focus", None) => PseudoClass::Focus,
                    ("focus-visible", None) => PseudoClass::FocusVisible,
                    ("focus-within", None) => PseudoClass::FocusWithin,
                    ("disabled", None) => PseudoClass::Disabled,
                    ("enabled", None) => PseudoClass::Enabled,
                    ("checked", None) => PseudoClass::Checked,
                    ("open", None) => PseudoClass::Open,
                    ("popover-open", None) => PseudoClass::PopoverOpen,
                    ("modal", None) => PseudoClass::Modal,
                    ("root", None) => PseudoClass::Root,
                    ("empty", None) => PseudoClass::Empty,
                    ("first-child", None) => PseudoClass::FirstChild,
                    ("last-child", None) => PseudoClass::LastChild,
                    ("only-child", None) => PseudoClass::OnlyChild,
                    ("first-of-type", None) => PseudoClass::FirstOfType,
                    ("last-of-type", None) => PseudoClass::LastOfType,
                    ("nth-child", Some(a)) => {
                        let (x, y) = parse_nth(&a)?;
                        PseudoClass::NthChild(x, y)
                    }
                    ("nth-last-child", Some(a)) => {
                        let (x, y) = parse_nth(&a)?;
                        PseudoClass::NthLastChild(x, y)
                    }
                    ("nth-of-type", Some(a)) => {
                        let (x, y) = parse_nth(&a)?;
                        PseudoClass::NthOfType(x, y)
                    }
                    ("not", Some(a)) => {
                        let parts = split_top_level(&a, ',');
                        if parts.is_empty() {
                            return None;
                        }
                        let mut list = Vec::with_capacity(parts.len());
                        for p in &parts {
                            list.push(Selector::parse(p.trim())?);
                        }
                        let m = list.iter().map(|s| s.specificity).max().unwrap_or_default();
                        spec = (spec.0 + m.0, spec.1 + m.1, spec.2 + m.2);
                        c.pseudos.push(PseudoClass::Not(list));
                        continue;
                    }
                    ("is", Some(a)) | ("matches", Some(a)) => {
                        let list = Selector::parse_list(&a);
                        let m = list.iter().map(|s| s.specificity).max().unwrap_or_default();
                        spec = (spec.0 + m.0, spec.1 + m.1, spec.2 + m.2);
                        c.pseudos.push(PseudoClass::Is(list));
                        continue;
                    }
                    ("where", Some(a)) => {
                        c.pseudos.push(PseudoClass::Where(Selector::parse_list(&a)));
                        continue;
                    }
                    ("has", Some(a)) => {
                        let list = parse_has(&a)?;
                        let m = list.iter().map(|h| h.selector.specificity).max().unwrap_or_default();
                        spec = (spec.0 + m.0, spec.1 + m.1, spec.2 + m.2);
                        c.pseudos.push(PseudoClass::Has(list));
                        continue;
                    }
                    ("link", None) | ("any-link", None) => {
                        c.attrs.push(AttrSelector {
                            name: "href".into(),
                            op: AttrOp::Exists,
                            value: String::new(),
                            case_insensitive: false,
                        });
                        spec.1 += 1;
                        continue;
                    }
                    _ => PseudoClass::Never,
                };
                spec.1 += 1;
                c.pseudos.push(pc);
            }
            ch if is_ident_char(ch) || ch == '\\' => {
                let (name, n) = read_ident(chars, i);
                c.tag = Some(name.to_ascii_lowercase());
                spec.2 += 1;
                i = n;
            }
            _ => break,
        }
    }
    if i == start {
        return None;
    }
    Some((c, pe, i, spec))
}

fn parse_attr(body: &str) -> Option<AttrSelector> {
    let chars: Vec<char> = body.trim().chars().collect();
    if chars.is_empty() {
        return None;
    }
    let (name, mut i) = read_ident(&chars, 0);
    if name.is_empty() {
        return None;
    }
    let name = name.to_ascii_lowercase();
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    if i >= chars.len() {
        return Some(AttrSelector { name, op: AttrOp::Exists, value: String::new(), case_insensitive: false });
    }
    let op = match (chars[i], chars.get(i + 1).copied()) {
        ('~', Some('=')) => { i += 2; AttrOp::Includes }
        ('|', Some('=')) => { i += 2; AttrOp::DashMatch }
        ('^', Some('=')) => { i += 2; AttrOp::Prefix }
        ('$', Some('=')) => { i += 2; AttrOp::Suffix }
        ('*', Some('=')) => { i += 2; AttrOp::Substring }
        ('=', _) => { i += 1; AttrOp::Equals }
        _ => return None,
    };
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    if i >= chars.len() {
        return None;
    }
    let mut value = String::new();
    if chars[i] == '"' || chars[i] == '\'' {
        let q = chars[i];
        i += 1;
        let mut closed = false;
        while i < chars.len() {
            if chars[i] == '\\' && i + 1 < chars.len() {
                value.push(chars[i + 1]);
                i += 2;
            } else if chars[i] == q {
                i += 1;
                closed = true;
                break;
            } else {
                value.push(chars[i]);
                i += 1;
            }
        }
        if !closed {
            return None;
        }
    } else {
        while i < chars.len() && !chars[i].is_whitespace() {
            if chars[i] == '\\' && i + 1 < chars.len() {
                value.push(chars[i + 1]);
                i += 2;
            } else {
                value.push(chars[i]);
                i += 1;
            }
        }
    }
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    let mut ci = false;
    if i < chars.len() {
        match chars[i] {
            'i' | 'I' if i + 1 == chars.len() => ci = true,
            's' | 'S' if i + 1 == chars.len() => {}
            _ => return None,
        }
    }
    Some(AttrSelector { name, op, value, case_insensitive: ci })
}

/// Parse the `an+b` microsyntax.
pub fn parse_nth(arg: &str) -> Option<(i32, i32)> {
    let s: String = arg.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
    match s.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    if let Some(npos) = s.find('n') {
        let a = match &s[..npos] {
            "" | "+" => 1,
            "-" => -1,
            t => t.parse().ok()?,
        };
        let rest = &s[npos + 1..];
        let b = if rest.is_empty() { 0 } else { rest.parse().ok()? };
        Some((a, b))
    } else {
        Some((0, s.parse().ok()?))
    }
}

/// Parse `:has()` arguments as relative selectors: `[> | + | ~]? <selector>` per comma part.
fn parse_has(arg: &str) -> Option<Vec<HasSelector>> {
    let parts = split_top_level(arg, ',');
    if parts.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for p in parts {
        let t = p.trim();
        if t.is_empty() {
            return None;
        }
        let (comb, rest) = match t.chars().next() {
            Some('>') => (Some(Combinator::Child), t[1..].trim()),
            Some('+') => (Some(Combinator::NextSibling), t[1..].trim()),
            Some('~') => (Some(Combinator::SubsequentSibling), t[1..].trim()),
            _ => (None, t),
        };
        if rest.is_empty() {
            return None;
        }
        let sel = Selector::parse(rest)?;
        out.push(HasSelector { combinator: comb, selector: sel });
    }
    (!out.is_empty()).then_some(out)
}

/// Split on `sep` ignoring separators inside (), [] and quotes.
pub fn split_top_level(input: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut cur = String::new();
    for c in input.chars() {
        if let Some(q) = quote {
            cur.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            '(' | '[' => {
                depth += 1;
                cur.push(c);
            }
            ')' | ']' => {
                depth -= 1;
                cur.push(c);
            }
            c if c == sep && depth == 0 => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specificity() {
        let s = Selector::parse("div.a#b:hover > span::before").unwrap();
        assert_eq!(s.specificity, (1, 2, 3));
        assert_eq!(s.pseudo_element, Some(PseudoElement::Before));
        assert_eq!(Selector::parse(":not(.a, #b)").unwrap().specificity, (1, 0, 0));
        assert_eq!(Selector::parse(":where(#a)").unwrap().specificity, (0, 0, 0));
    }

    #[test]
    fn nth() {
        assert_eq!(parse_nth("2n+1"), Some((2, 1)));
        assert_eq!(parse_nth("odd"), Some((2, 1)));
        assert_eq!(parse_nth("-n+3"), Some((-1, 3)));
        assert_eq!(parse_nth("4"), Some((0, 4)));
        assert!(nth_matches(2, 1, 3) && !nth_matches(2, 1, 4));
        assert!(nth_matches(-1, 3, 2) && !nth_matches(-1, 3, 4));
    }

    #[test]
    fn list_splitting_respects_parens() {
        assert_eq!(Selector::parse_list("a:not(.x, .y), b > c").len(), 2);
    }

    #[test]
    fn attribute_forms() {
        let s = Selector::parse("input[type=\"text\" i][data-x^=ab]").unwrap();
        assert_eq!(s.compounds[0].attrs.len(), 2);
        assert!(s.compounds[0].attrs[0].case_insensitive);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Selector::parse("> a").is_none());
        assert!(Selector::parse("a >").is_none());
        assert!(Selector::parse("").is_none());
    }

    /// Minimal element tree for `:has()` matching tests.
    #[derive(Clone)]
    struct HasEl {
        tree: std::rc::Rc<Vec<HasNode>>,
        idx: usize,
    }
    struct HasNode {
        tag: &'static str,
        id: Option<&'static str>,
        class: Option<&'static str>,
        parent: Option<usize>,
        children: Vec<usize>,
        prev: Option<usize>,
        next: Option<usize>,
    }
    impl SelectorElement for HasEl {
        fn tag(&self) -> &str {
            self.tree[self.idx].tag
        }
        fn id(&self) -> Option<&str> {
            self.tree[self.idx].id
        }
        fn has_class(&self, c: &str) -> bool {
            self.tree[self.idx].class.is_some_and(|cl| cl.split_whitespace().any(|x| x == c))
        }
        fn attr(&self, name: &str) -> Option<&str> {
            match name {
                "class" => self.tree[self.idx].class,
                "id" => self.tree[self.idx].id,
                _ => None,
            }
        }
        fn parent_element(&self) -> Option<Self> {
            self.tree[self.idx].parent.map(|p| HasEl { tree: self.tree.clone(), idx: p })
        }
        fn prev_sibling_element(&self) -> Option<Self> {
            self.tree[self.idx].prev.map(|p| HasEl { tree: self.tree.clone(), idx: p })
        }
        fn next_sibling_element(&self) -> Option<Self> {
            self.tree[self.idx].next.map(|p| HasEl { tree: self.tree.clone(), idx: p })
        }
        fn child_elements(&self) -> Vec<Self> {
            self.tree[self.idx].children.iter().map(|c| HasEl { tree: self.tree.clone(), idx: *c }).collect()
        }
        fn has_state(&self, _: ElementState) -> bool {
            false
        }
        fn is_root(&self) -> bool {
            self.tree[self.idx].parent.is_none()
        }
        fn is_empty(&self) -> bool {
            self.tree[self.idx].children.is_empty()
        }
    }

    fn has_tree() -> Vec<HasEl> {
        // <div id=a><span id=b class=x></span><p id=c></p></div><div id=d></div>
        // a children: b, c (siblings); d sibling of a.
        let nodes = vec![
            HasNode { tag: "div", id: Some("a"), class: None, parent: None, children: vec![1, 2], prev: None, next: Some(3) },
            HasNode { tag: "span", id: Some("b"), class: Some("x"), parent: Some(0), children: vec![], prev: None, next: Some(2) },
            HasNode { tag: "p", id: Some("c"), class: None, parent: Some(0), children: vec![], prev: Some(1), next: None },
            HasNode { tag: "div", id: Some("d"), class: None, parent: None, children: vec![], prev: Some(0), next: None },
        ];
        let rc = std::rc::Rc::new(nodes);
        (0..4).map(|i| HasEl { tree: rc.clone(), idx: i }).collect()
    }

    #[test]
    fn has_specificity_takes_max_argument() {
        assert_eq!(Selector::parse("div:has(.a)").unwrap().specificity, (0, 1, 1));
        assert_eq!(Selector::parse(":has(#a, .b)").unwrap().specificity, (1, 0, 0));
        assert_eq!(Selector::parse("div:has(> .a)").unwrap().specificity, (0, 1, 1));
        assert_eq!(Selector::parse(":where(:has(.a))").unwrap().specificity, (0, 0, 0), ":where() zeroes even :has()");
    }

    #[test]
    fn has_matches_descendants_and_combinators() {
        let els = has_tree();
        let (a, b, _c, d) = (&els[0], &els[1], &els[2], &els[3]);
        assert!(Selector::parse("div:has(.x)").unwrap().matches(a));
        assert!(!Selector::parse("div:has(.x)").unwrap().matches(d));
        assert!(!Selector::parse("div:has(.x)").unwrap().matches(b), ":has() does not match self");
        assert!(Selector::parse("div:has(> span)").unwrap().matches(a));
        assert!(Selector::parse("div:has(> p)").unwrap().matches(a));
        assert!(!Selector::parse("div:has(> div)").unwrap().matches(a));
        assert!(Selector::parse("span:has(+ p)").unwrap().matches(b), "adjacent sibling");
        assert!(!Selector::parse("p:has(+ span)").unwrap().matches(&els[2]));
        assert!(Selector::parse("span:has(~ p)").unwrap().matches(b));
        assert!(Selector::parse("div:has(span.x)").unwrap().matches(a));
        assert!(!Selector::parse("div:has(span.y)").unwrap().matches(a));
        // Multiple selectors: any match wins.
        assert!(Selector::parse("div:has(.missing, .x)").unwrap().matches(a));
        // Universal: matches elements with any element descendant.
        assert!(Selector::parse("div:has(*)").unwrap().matches(a));
        assert!(!Selector::parse("div:has(*)").unwrap().matches(d));
    }
}
