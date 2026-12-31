//! The accessibility tree: an AccessKit snapshot built from the document after layout.
//! Bounds are physical pixels (`rect × scale`).

use crate::host::Host;
use rendrix_dom::NodeId;

/// Window root id. DOM node ids start at 0, so DOM nodes are offset by one.
pub fn node_id(dom: NodeId) -> accesskit::NodeId {
    accesskit::NodeId((dom as u64).wrapping_add(1))
}

fn role_from_aria(role: &str) -> Option<accesskit::Role> {
    use accesskit::Role as R;
    Some(match role {
        "button" => R::Button,
        "link" => R::Link,
        "checkbox" => R::CheckBox,
        "radio" => R::RadioButton,
        "textbox" => R::TextInput,
        "searchbox" => R::SearchInput,
        "combobox" => R::ComboBox,
        "listbox" => R::ListBox,
        "option" => R::ListBoxOption,
        "heading" => R::Heading,
        "img" => R::Image,
        "presentation" | "none" => R::GenericContainer,
        "dialog" => R::Dialog,
        "alertdialog" => R::AlertDialog,
        "alert" => R::Alert,
        "status" => R::Status,
        "progressbar" => R::ProgressIndicator,
        "slider" => R::Slider,
        "switch" => R::Switch,
        "tab" => R::Tab,
        "tablist" => R::TabList,
        "tabpanel" => R::TabPanel,
        "menu" => R::Menu,
        "menubar" => R::MenuBar,
        "menuitem" => R::MenuItem,
        "menuitemcheckbox" => R::MenuItemCheckBox,
        "menuitemradio" => R::MenuItemRadio,
        "form" => R::Form,
        "group" => R::Group,
        "region" => R::Region,
        "navigation" => R::Navigation,
        "main" => R::Main,
        "complementary" => R::Complementary,
        "banner" => R::Banner,
        "contentinfo" => R::ContentInfo,
        "search" => R::Search,
        "table" => R::Table,
        "row" => R::Row,
        "cell" | "gridcell" => R::Cell,
        "columnheader" => R::ColumnHeader,
        "rowheader" => R::RowHeader,
        "list" => R::List,
        "listitem" => R::ListItem,
        _ => return None,
    })
}

fn role_for(tag: &str, input_type: Option<&str>) -> accesskit::Role {
    use accesskit::Role as R;
    match tag {
        "button" => R::Button,
        "a" => R::Link,
        "input" => match input_type.unwrap_or("text") {
            "checkbox" => R::CheckBox,
            "radio" => R::RadioButton,
            "button" | "submit" | "reset" | "image" => R::Button,
            "password" => R::PasswordInput,
            "email" => R::EmailInput,
            "number" => R::NumberInput,
            "url" => R::UrlInput,
            "tel" => R::PhoneNumberInput,
            "search" => R::SearchInput,
            "date" => R::DateInput,
            "time" => R::TimeInput,
            "month" => R::MonthInput,
            "week" => R::WeekInput,
            "datetime-local" => R::DateTimeInput,
            "range" => R::Slider,
            "file" | "color" | "hidden" => R::GenericContainer,
            _ => R::TextInput,
        },
        "textarea" => R::MultilineTextInput,
        "select" => R::ComboBox,
        "option" => R::MenuListOption,
        "img" => R::Image,
        "label" => R::Label,
        "form" => R::Form,
        "ul" | "ol" | "dl" => R::List,
        "li" | "dt" | "dd" => R::ListItem,
        "table" => R::Table,
        "tr" => R::Row,
        "td" | "th" => R::Cell,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => R::Heading,
        "p" | "pre" => R::Paragraph,
        "blockquote" => R::Blockquote,
        "code" => R::Code,
        "em" => R::Emphasis,
        "strong" => R::Strong,
        "abbr" => R::Abbr,
        "article" => R::Article,
        "aside" => R::Complementary,
        "section" => R::Section,
        "header" => R::Header,
        "footer" => R::Footer,
        "main" => R::Main,
        "nav" => R::Navigation,
        "dialog" => R::Dialog,
        "video" => R::Video,
        "audio" => R::Audio,
        "canvas" => R::Canvas,
        _ => R::GenericContainer,
    }
}

fn is_skipped_subtree(tag: &str) -> bool {
    matches!(tag, "head" | "script" | "style" | "template" | "noscript" | "meta" | "link" | "title")
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// An `aria-*` boolean: `"true"`, `"false"`, or (for a bare attribute) true.
fn aria_bool(doc: &rendrix_dom::Document, id: NodeId, name: &str) -> Option<bool> {
    match doc.get_attr(id, name)?.trim().to_ascii_lowercase().as_str() {
        "true" | "" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// An `aria-*` toggle with the ARIA tri-state (`checked`/`pressed` are true|false|mixed).
fn aria_toggled(doc: &rendrix_dom::Document, id: NodeId, name: &str) -> Option<accesskit::Toggled> {
    match doc.get_attr(id, name)?.trim().to_ascii_lowercase().as_str() {
        "true" => Some(accesskit::Toggled::True),
        "false" => Some(accesskit::Toggled::False),
        "mixed" => Some(accesskit::Toggled::Mixed),
        _ => None,
    }
}

/// An `aria-*` relation that has to be resolved to node ids after the walk.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rel {
    LabelledBy,
    DescribedBy,
    Controls,
    ActiveDescendant,
}

/// Accessible name: `aria-label` → `aria-labelledby` → `<label>`/`alt`/`title` → text content.
fn name_for(doc: &rendrix_dom::Document, id: NodeId, tag: &str, labels_by_for: &std::collections::HashMap<String, NodeId>) -> Option<String> {
    if let Some(label) = doc.get_attr(id, "aria-label").filter(|s| !s.trim().is_empty()) {
        return Some(truncate(label.trim(), 500));
    }
    if let Some(ids) = doc.get_attr(id, "aria-labelledby") {
        let mut parts = Vec::new();
        for part in ids.split_whitespace() {
            if let Some(n) = doc.get_element_by_id(part) {
                let t = doc.text_content(n);
                if !t.trim().is_empty() {
                    parts.push(t.trim().to_string());
                }
            }
        }
        if !parts.is_empty() {
            return Some(truncate(&parts.join(" "), 500));
        }
    }
    // <label for=id> (O(1) pre-indexed) or a wrapping <label>.
    if matches!(tag, "input" | "textarea" | "select" | "button") {
        if let Some(el_id) = doc.get_attr(id, "id") {
            if let Some(&label_node) = labels_by_for.get(el_id) {
                let t = doc.text_content(label_node);
                if !t.trim().is_empty() {
                    return Some(truncate(t.trim(), 500));
                }
            }
        }
        let mut p = doc.parent(id);
        while let Some(n) = p {
            if doc.tag(n) == Some("label") {
                let t = doc.text_content(n);
                if !t.trim().is_empty() {
                    return Some(truncate(t.trim(), 500));
                }
                break;
            }
            p = doc.parent(n);
        }
    }
    if tag == "img" {
        if let Some(alt) = doc.get_attr(id, "alt") {
            return Some(truncate(alt, 500));
        }
    }
    if matches!(tag, "a" | "button" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "label" | "option") {
        let t = doc.text_content(id);
        if !t.trim().is_empty() {
            return Some(truncate(t.trim(), 500));
        }
    }
    if let Some(title) = doc.get_attr(id, "title").filter(|s| !s.trim().is_empty()) {
        return Some(truncate(title.trim(), 500));
    }
    None
}

/// Build a full AccessKit tree update for the current document.
pub fn build_tree(host: &Host) -> accesskit::TreeUpdate {
    use accesskit::{Action, AriaCurrent, HasPopup, Invalid, Live, Node, NodeId as AId, Rect, Role, Toggled, TreeInfo, TreeUpdate};
    let engine = host.engine.borrow();
    let doc = &engine.doc;
    let scale = engine.scale.max(0.001);
    let mut nodes: Vec<(AId, Node)> = Vec::new();
    let mut kids: std::collections::HashMap<u64, Vec<AId>> = std::collections::HashMap::new();
    // Accesskit ids present in this update; children of anything else hang off the window root.
    let mut included: std::collections::HashSet<u64> = std::collections::HashSet::new();
    // `aria-*` relations, applied once every node id in this update is known.
    let mut relations: Vec<(AId, Rel, Vec<AId>)> = Vec::new();
    // Pre-index `<label for="...">` in a single O(N) pass so `name_for` is O(1) per control.
    let mut labels_by_for: std::collections::HashMap<String, NodeId> = std::collections::HashMap::new();
    // Window root.
    let root_aid = AId(0);
    included.insert(root_aid.0);
    let root_dom = doc.document_element().unwrap_or_else(|| doc.root());
    for n in doc.depth_first(root_dom) {
        if doc.tag(n) == Some("label") {
            if let Some(target) = doc.get_attr(n, "for") {
                labels_by_for.entry(target.to_string()).or_insert(n);
            }
        }
    }
    let mut root = Node::new(Role::Window);
    root.set_label(&host.app_name);
    nodes.push((root_aid, root));

    // Explicit DFS stack skips `aria-hidden`/`hidden`/skipped subtrees in O(N) without
    // allocating `doc.event_path(n)` for every node × every hidden subtree.
    let mut stack: Vec<NodeId> = vec![root_dom];
    while let Some(n) = stack.pop() {
        let Some(tag) = doc.tag(n).map(str::to_string) else {
            // Text node: expose non-blank text as a run so static content is readable.
            let t = doc.text_content(n);
            if t.trim().is_empty() {
                continue;
            }
            let aid = node_id(n);
            let mut node = Node::new(Role::TextRun);
            node.set_value(truncate(&t, 2000));
            // Text nodes have no hit rect of their own; expose the nearest element
            // ancestor's bounds (per-character geometry is follow-up work).
            let mut pr = None;
            let mut q = doc.parent(n);
            while let Some(a) = q {
                pr = engine.element_rect(a);
                if pr.is_some() {
                    break;
                }
                q = doc.parent(a);
            }
            if let Some(r) = pr {
                node.set_bounds(Rect::new((r[0] * scale) as f64, (r[1] * scale) as f64, ((r[0] + r[2]) * scale) as f64, ((r[1] + r[3]) * scale) as f64));
            }
            // Nearest included ancestor (the direct parent may be skipped, e.g. `hidden`).
            let mut key = u64::MAX;
            let mut p = doc.parent(n);
            while let Some(a) = p {
                if included.contains(&node_id(a).0) {
                    key = node_id(a).0;
                    break;
                }
                p = doc.parent(a);
            }
            kids.entry(key).or_default().push(aid);
            included.insert(aid.0);
            nodes.push((aid, node));
            continue;
        };
        if is_skipped_subtree(&tag) || doc.has_attr(n, "hidden") || doc.get_attr(n, "aria-hidden") == Some("true") {
            continue;
        }
        // Push children in reverse order so DFS visits them in document order.
        let ch_start = stack.len();
        stack.extend(doc.children(n));
        stack[ch_start..].reverse();
        let input_type = if tag == "input" { doc.get_attr(n, "type").map(|t| t.to_ascii_lowercase()) } else { None };
        let mut role = match doc.get_attr(n, "role") {
            Some(r) => role_from_aria(&r.to_ascii_lowercase()).unwrap_or_else(|| role_for(&tag, input_type.as_deref())),
            None => role_for(&tag, input_type.as_deref()),
        };
        if tag == "a" && doc.get_attr(n, "href").is_none() && role == Role::Link {
            role = Role::GenericContainer;
        }
        // An image with an empty `alt` is decorative and must not be announced.
        if tag == "img" && doc.get_attr(n, "alt").is_some_and(|a| a.trim().is_empty()) {
            role = Role::GenericContainer;
        }
        let aid = node_id(n);
        let mut node = Node::new(role);
        node.set_html_tag(&tag);
        if let Some(id_attr) = doc.get_attr(n, "id") {
            node.set_html_id(id_attr);
            node.set_author_id(id_attr);
        }
        if let Some(name) = name_for(doc, n, &tag, &labels_by_for) {
            node.set_label(name);
        }
        let level = doc
            .get_attr(n, "aria-level")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .or_else(|| tag.strip_prefix('h').filter(|l| l.len() == 1).and_then(|l| l.parse::<usize>().ok()))
            .filter(|l| (1..=6).contains(l));
        if let Some(level) = level {
            node.set_level(level - 1);
        }
        // Relations reference other nodes: collect the targets now, resolve them to ids that
        // are actually in this update after the walk (a reference to a hidden node must drop).
        for (attr, kind) in [
            ("aria-labelledby", Rel::LabelledBy),
            ("aria-describedby", Rel::DescribedBy),
            ("aria-controls", Rel::Controls),
            ("aria-activedescendant", Rel::ActiveDescendant),
        ] {
            if let Some(ids) = doc.get_attr(n, attr) {
                let targets: Vec<AId> = ids.split_whitespace().filter_map(|t| doc.get_element_by_id(t)).map(node_id).collect();
                if !targets.is_empty() {
                    relations.push((aid, kind, targets));
                }
            }
        }
        let described = doc
            .get_attr(n, "aria-describedby")
            .map(|ids| {
                ids.split_whitespace()
                    .filter_map(|t| doc.get_element_by_id(t))
                    .map(|t| doc.text_content(t).trim().to_string())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|s| !s.trim().is_empty())
            .or_else(|| doc.get_attr(n, "aria-description").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string));
        if let Some(d) = described {
            node.set_description(truncate(&d, 500));
        }
        if matches!(role, Role::TextInput | Role::MultilineTextInput | Role::PasswordInput | Role::EmailInput | Role::NumberInput | Role::UrlInput | Role::SearchInput) {
            node.set_value(truncate(&doc.value(n), 2000));
            if let Some(ph) = doc.get_attr(n, "placeholder").filter(|s| !s.is_empty()) {
                node.set_placeholder(ph);
            }
            node.add_action(Action::SetValue);
        }
        if matches!(role, Role::Cell | Role::ColumnHeader | Role::RowHeader) {
            let span = |name: &str| doc.get_attr(n, name).and_then(|v| v.trim().parse::<usize>().ok()).filter(|v| *v > 1);
            if let Some(v) = span("colspan") {
                node.set_column_span(v);
            }
            if let Some(v) = span("rowspan") {
                node.set_row_span(v);
            }
        }
        if let Some(r) = doc.range_state(n) {
            node.set_numeric_value(r.value);
            node.set_min_numeric_value(r.min);
            node.set_max_numeric_value(r.max.max(r.min));
            node.set_numeric_value_step(r.arrow_step());
            node.set_numeric_value_jump(r.page_step());
            if let Some(t) = doc.get_attr(n, "aria-valuetext") {
                node.set_value(t);
            }
            if !doc.has_attr(n, "disabled") {
                node.add_action(Action::Increment);
                node.add_action(Action::Decrement);
                node.add_action(Action::SetValue);
            }
        }
        if tag == "a" {
            if let Some(href) = doc.get_attr(n, "href") {
                node.set_url(href);
            }
        }
        // State the author declared with ARIA wins over what the element's own markup implies.
        if let Some(t) = aria_toggled(doc, n, "aria-checked").or_else(|| aria_toggled(doc, n, "aria-pressed")) {
            node.set_toggled(t);
        } else if matches!(role, Role::CheckBox | Role::RadioButton | Role::Switch | Role::MenuItemCheckBox | Role::MenuItemRadio) {
            node.set_toggled(Toggled::from(doc.is_checked(n)));
        }
        if let Some(sel) = aria_bool(doc, n, "aria-selected") {
            node.set_selected(sel);
        } else if tag == "option" {
            node.set_selected(doc.has_attr(n, "selected"));
        }
        if let Some(expanded) = aria_bool(doc, n, "aria-expanded") {
            node.set_expanded(expanded);
        }
        let disabled = doc.get_attr(n, "disabled").is_some() || aria_bool(doc, n, "aria-disabled") == Some(true);
        if disabled {
            node.set_disabled();
        }
        if doc.get_attr(n, "required").is_some() || aria_bool(doc, n, "aria-required") == Some(true) {
            node.set_required();
        }
        match doc.get_attr(n, "aria-invalid").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("grammar") => node.set_invalid(Invalid::Grammar),
            Some("spelling") => node.set_invalid(Invalid::Spelling),
            Some("false") | None => {}
            Some(_) => node.set_invalid(Invalid::True),
        }
        // Live regions: `aria-live`, with the implicit values of the live roles.
        let live = match doc.get_attr(n, "aria-live").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("polite") => Some(Live::Polite),
            Some("assertive") => Some(Live::Assertive),
            Some("off") => None,
            _ => match role {
                Role::Alert | Role::AlertDialog => Some(Live::Assertive),
                Role::Status | Role::ProgressIndicator => Some(Live::Polite),
                _ => None,
            },
        };
        if let Some(live) = live {
            node.set_live(live);
        }
        if let Some(v) = doc.get_attr(n, "aria-setsize").and_then(|v| v.trim().parse::<usize>().ok()) {
            node.set_size_of_set(v);
        }
        if let Some(v) = doc.get_attr(n, "aria-posinset").and_then(|v| v.trim().parse::<usize>().ok()) {
            node.set_position_in_set(v);
        }
        let current = match doc.get_attr(n, "aria-current").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("page") => Some(AriaCurrent::Page),
            Some("step") => Some(AriaCurrent::Step),
            Some("location") => Some(AriaCurrent::Location),
            Some("date") => Some(AriaCurrent::Date),
            Some("time") => Some(AriaCurrent::Time),
            Some("true") | Some("") => Some(AriaCurrent::True),
            _ => None,
        };
        if let Some(current) = current {
            node.set_aria_current(current);
        }
        let popup = match doc.get_attr(n, "aria-haspopup").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("listbox") => Some(HasPopup::Listbox),
            Some("tree") => Some(HasPopup::Tree),
            Some("grid") => Some(HasPopup::Grid),
            Some("dialog") => Some(HasPopup::Dialog),
            Some("true") | Some("menu") | Some("") => Some(HasPopup::Menu),
            _ => None,
        };
        if let Some(popup) = popup {
            node.set_has_popup(popup);
        }
        if doc.is_focusable(n) {
            node.add_action(Action::Focus);
        }
        if !disabled
            && matches!(
                role,
                Role::Button
                    | Role::Link
                    | Role::CheckBox
                    | Role::RadioButton
                    | Role::Switch
                    | Role::Tab
                    | Role::MenuItem
                    | Role::MenuItemCheckBox
                    | Role::MenuItemRadio
                    | Role::MenuListOption
                    | Role::ListBoxOption
            )
        {
            node.add_action(Action::Click);
        }
        if let Some(r) = engine.element_rect(n) {
            node.set_bounds(Rect::new((r[0] * scale) as f64, (r[1] * scale) as f64, ((r[0] + r[2]) * scale) as f64, ((r[1] + r[3]) * scale) as f64));
        }
        if let Some(p) = doc.parent(n) {
            let mut key = u64::MAX;
            let mut a = Some(p);
            while let Some(x) = a {
                if included.contains(&node_id(x).0) {
                    key = node_id(x).0;
                    break;
                }
                a = doc.parent(x);
            }
            kids.entry(key).or_default().push(aid);
        } else {
            kids.entry(u64::MAX).or_default().push(aid);
        }
        included.insert(aid.0);
        nodes.push((aid, node));
    }
    // Attach children lists (document order preserved by the depth-first walk).
    for (aid, node) in nodes.iter_mut() {
        if let Some(k) = kids.remove(&aid.0) {
            node.set_children(k);
        }
    }
    // Top-level nodes hang off the window root.
    if let Some(top) = kids.remove(&u64::MAX) {
        if let Some((_, node)) = nodes.iter_mut().find(|(id, _)| *id == root_aid) {
            let mut k: Vec<AId> = node.children().to_vec();
            k.extend(top);
            node.set_children(k);
        }
    }
    // Relations reference ids that must exist in this update; drop the ones that do not
    // (the target is hidden, removed, or outside the window).
    if !relations.is_empty() {
        let index: std::collections::HashMap<u64, usize> = nodes.iter().enumerate().map(|(i, (id, _))| (id.0, i)).collect();
        for (aid, kind, targets) in relations {
            let targets: Vec<AId> = targets.into_iter().filter(|t| included.contains(&t.0)).collect();
            if targets.is_empty() {
                continue;
            }
            let Some(i) = index.get(&aid.0).copied() else { continue };
            let node = &mut nodes[i].1;
            match kind {
                Rel::LabelledBy => node.set_labelled_by(targets),
                Rel::DescribedBy => node.set_described_by(targets),
                Rel::Controls => node.set_controls(targets),
                Rel::ActiveDescendant => node.set_active_descendant(targets[0]),
            }
        }
    }
    // A live validation bubble is part of the tree: an `alert` carrying the message the
    // bubble shows, parented to the control it is anchored to. Without this the message would
    // exist only as pixels. The control it belongs to is marked invalid as well.
    if let Some((control, message)) = host.engine.borrow().validation_bubble() {
        let mut alert = Node::new(Role::Alert);
        alert.set_label(message.to_string());
        alert.set_live(Live::Assertive);
        if let Some((id, node)) = nodes.iter_mut().find(|(id, _)| id.0 == node_id(control).0) {
            let _ = id;
            node.set_invalid(Invalid::True);
        }
        let aid = AId(u64::MAX - 1);
        let parent = AId(node_id(control).0);
        let attached = match nodes.iter_mut().find(|(id, _)| *id == parent) {
            Some((_, node)) => {
                let mut k = node.children().to_vec();
                k.push(aid);
                node.set_children(k);
                true
            }
            None => false,
        };
        if !attached {
            if let Some((_, root)) = nodes.iter_mut().find(|(id, _)| *id == root_aid) {
                let mut k = root.children().to_vec();
                k.push(aid);
                root.set_children(k);
            }
        }
        nodes.push((aid, alert));
    }
    let focus = doc.focused().map(node_id).unwrap_or(root_aid);
    let mut tree = TreeInfo::new(root_aid);
    tree.toolkit_name = Some("Rendrix".to_string());
    tree.toolkit_version = Some(env!("CARGO_PKG_VERSION").to_string());
    TreeUpdate { nodes, tree: Some(tree), tree_id: accesskit::TreeId::ROOT, focus }
}

/// The tree from the last push, kept by the window so the next push can be a diff.
pub struct TreeCache {
    nodes: Vec<(accesskit::NodeId, accesskit::Node)>,
    focus: accesskit::NodeId,
}

/// Rebuild the tree and return only what changed since the previous push: nodes whose
/// properties differ, and the focus. `None` when nothing changed, so a repaint that does not
/// touch semantics sends nothing to the platform. Node removals need no entry of their own:
/// the parent whose child list changed is emitted, and the platform drops what it no longer
/// reaches.
pub fn update(host: &Host, cache: &mut Option<TreeCache>) -> Option<accesskit::TreeUpdate> {
    use accesskit::{NodeId as AId, Node};
    let full = build_tree(host);
    let Some(previous) = cache.as_ref() else {
        *cache = Some(TreeCache { nodes: full.nodes.clone(), focus: full.focus });
        return Some(full);
    };
    let before: std::collections::HashMap<u64, &Node> = previous.nodes.iter().map(|(id, node)| (id.0, node)).collect();
    let changed: Vec<(AId, Node)> = full.nodes.iter().filter(|(id, node)| before.get(&id.0).is_none_or(|old| *old != node)).cloned().collect();
    let focus_changed = previous.focus != full.focus;
    *cache = Some(TreeCache { nodes: full.nodes.clone(), focus: full.focus });
    if changed.is_empty() && !focus_changed {
        return None;
    }
    Some(accesskit::TreeUpdate { nodes: changed, tree: None, tree_id: accesskit::TreeId::ROOT, focus: full.focus })
}

/// Compact JSON snapshot of the tree (`[{id, role, name}]`) for headless tests and the
/// `a11y_snapshot` host op. Not the screen-reader path — that uses `build_tree`.
pub fn snapshot_json(host: &Host) -> String {
    let update = build_tree(host);
    let mut names: std::collections::HashMap<u64, String> = std::collections::HashMap::new();
    let mut roles: std::collections::HashMap<u64, String> = std::collections::HashMap::new();
    for (id, node) in &update.nodes {
        roles.insert(id.0, format!("{:?}", node.role()));
        if let Some(label) = node.label() {
            names.insert(id.0, label.to_string());
        } else if let Some(value) = node.value() {
            if !value.trim().is_empty() {
                names.insert(id.0, value.chars().take(60).collect());
            }
        }
    }
    let items: Vec<serde_json::Value> = update
        .nodes
        .iter()
        .map(|(id, node)| {
            serde_json::json!({
                "id": id.0,
                "role": roles.get(&id.0).cloned().unwrap_or_default(),
                "name": names.get(&id.0).cloned().unwrap_or_default(),
                "children": node.children().iter().map(|c| c.0).collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::to_string(&items).unwrap_or_default()
}
