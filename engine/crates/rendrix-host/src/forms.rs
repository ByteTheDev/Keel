//! What controls do by themselves: activation, submission, validation and pickers.

use crate::app::App;
use crate::events::{EventData, Signal};
use crate::host::DialogOptions;
use rendrix_dom::{Document, NodeId};

/// An open drop-down list or calendar. It is part of the document but not of the application's
/// view, so its clicks and keys never reach the application.
pub struct Picker {
    popup: NodeId,
    /// The control it sets.
    control: NodeId,
    kind: PickerKind,
}

enum PickerKind {
    List { options: Vec<NodeId>, items: Vec<NodeId>, active: usize },
    Calendar { year: i32, month: u32, days: Vec<NodeId>, active: usize, previous: NodeId, next: NodeId },
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn input_type(doc: &Document, n: NodeId) -> String {
    doc.get_attr(n, "type").unwrap_or("text").trim().to_ascii_lowercase()
}

fn is_button(doc: &Document, n: NodeId) -> Option<String> {
    match doc.tag(n)? {
        "button" => Some(match doc.get_attr(n, "type").unwrap_or("submit").to_ascii_lowercase().as_str() {
            t @ ("button" | "reset") => t.to_string(),
            _ => "submit".to_string(),
        }),
        "input" => Some(input_type(doc, n)).filter(|t| matches!(t.as_str(), "submit" | "reset" | "button")),
        _ => None,
    }
}

fn closest(doc: &Document, n: NodeId, selector: &str) -> Option<NodeId> {
    doc.closest(n, selector).ok().flatten()
}

fn all(doc: &Document, root: NodeId, selector: &str) -> Vec<NodeId> {
    doc.query_selector_all(root, selector).unwrap_or_default()
}

fn radio_group(doc: &Document, radio: NodeId) -> Vec<NodeId> {
    let Some(name) = doc.get_attr(radio, "name").filter(|n| !n.is_empty()) else { return vec![radio] };
    let scope = closest(doc, radio, "form").unwrap_or(doc.root());
    all(doc, scope, "input[type=radio]").into_iter().filter(|r| doc.get_attr(*r, "name") == Some(name)).collect()
}

fn leap(y: i32) -> bool {
    y % 4 == 0 && y % 100 != 0 || y % 400 == 0
}

/// Days in a month, counted from 1 for January.
fn month_days(year: i32, month: u32) -> u32 {
    match month {
        2 => 28 + leap(year) as u32,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 0 is Sunday (Sakamoto's method).
fn weekday(year: i32, month: u32, day: u32) -> u32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if month < 3 { year - 1 } else { year };
    (y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + T[month as usize - 1] + day as i32).rem_euclid(7) as u32
}

/// Year, month and day of a `YYYY-MM-DD` value.
fn parse_date(v: &str) -> Option<(i32, u32, u32)> {
    let p: Vec<&str> = v.split('-').collect();
    let [y, m, d] = p[..] else { return None };
    if (y.len(), m.len(), d.len()) != (4, 2, 2) {
        return None;
    }
    let (y, m, d) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    ((1..=12).contains(&m) && (1..=month_days(y, m)).contains(&d)).then_some((y, m, d))
}

/// Today's date in UTC.
fn today() -> (i32, u32, u32) {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400) as i64;
    let (mut year, mut left) = (1970, days);
    while left >= 365 + leap(year) as i64 {
        left -= 365 + leap(year) as i64;
        year += 1;
    }
    let mut month = 1;
    while left >= month_days(year, month) as i64 {
        left -= month_days(year, month) as i64;
        month += 1;
    }
    (year, month, left as u32 + 1)
}

fn is_email(s: &str) -> bool {
    let Some((name, host)) = s.split_once('@') else { return false };
    let plain = |p: &str| !p.is_empty() && !p.contains(|c: char| c.is_whitespace() || c == '@');
    plain(name) && plain(host) && host.rsplit_once('.').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
}

fn is_url(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once("://") else { return false };
    matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "ftp") && !rest.split(['/', '?', '#']).next().unwrap_or("").is_empty() && !s.contains(char::is_whitespace)
}

/// Why a control's value is not acceptable, in the words a browser uses, or `None` when it is.
/// An `data-error` attribute is a problem the application found itself.
pub fn validation_message(doc: &Document, n: NodeId) -> Option<String> {
    let attr = |name: &str| doc.get_attr(n, name);
    if let Some(custom) = attr("data-error").filter(|m| !m.is_empty()) {
        return Some(custom.to_string());
    }
    if attr("disabled").is_some() {
        return None;
    }
    let required = attr("required").is_some();
    let missing = || Some("Please fill out this field.".to_string());
    let invalid = || Some("Please enter a valid value.".to_string());
    let value = doc.value(n);
    let ty = match doc.tag(n)? {
        "select" => return (required && value.is_empty()).then(|| "Please select an item in the list.".to_string()),
        "textarea" => "textarea".to_string(),
        "input" => input_type(doc, n),
        _ => return None,
    };
    match ty.as_str() {
        "hidden" | "button" | "reset" | "submit" | "image" => return None,
        "checkbox" => return if required && !doc.is_checked(n) { missing() } else { None },
        "radio" => return if required && !radio_group(doc, n).iter().any(|r| doc.is_checked(*r)) { missing() } else { None },
        _ => {}
    }
    if value.is_empty() {
        return if required { missing() } else { None };
    }
    let number = matches!(ty.as_str(), "number" | "range");
    let parsed = value.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    match ty.as_str() {
        "email" => {
            let list = attr("multiple").is_some();
            let parts: Vec<&str> = if list { value.split(',').map(str::trim).filter(|s| !s.is_empty()).collect() } else { vec![value.trim()] };
            if parts.is_empty() || !parts.iter().all(|p| is_email(p)) {
                return Some("Please enter an email address.".to_string());
            }
        }
        "url" if !is_url(&value) => return Some("Please enter a URL.".to_string()),
        _ if number && parsed.is_none() => return invalid(),
        _ => {}
    }
    if let Some(pattern) = attr("pattern").filter(|_| matches!(ty.as_str(), "text" | "search" | "url" | "tel" | "email" | "password")) {
        if !regex_lite::Regex::new(&format!("^(?:{pattern})$")).is_ok_and(|r| r.is_match(&value)) {
            return Some(format!("Please match the requested format{}.", if pattern.is_empty() { String::new() } else { format!(": {pattern}") }));
        }
    }
    let length = value.chars().count();
    let limit = |name: &str| attr(name).and_then(|v| v.trim().parse::<usize>().ok());
    if let Some(max) = limit("maxlength").filter(|m| length > *m) {
        return Some(format!("Please shorten this text to {max} characters or less (you are currently using {length} characters)."));
    }
    if let Some(min) = limit("minlength").filter(|m| length < *m) {
        return Some(format!("Please lengthen this text to {min} characters or more (you are currently using {length} characters)."));
    }
    if let Some(v) = parsed.filter(|_| number) {
        let bound = |name: &str| attr(name).and_then(|b| b.trim().parse::<f64>().ok()).filter(|b| b.is_finite());
        if bound("min").is_some_and(|min| v < min) {
            return Some(format!("Value must be greater than or equal to {}.", attr("min").unwrap_or("")));
        }
        if bound("max").is_some_and(|max| v > max) {
            return Some(format!("Value must be less than or equal to {}.", attr("max").unwrap_or("")));
        }
        if let Some(step) = bound("step").filter(|s| *s > 0.0) {
            let steps = (v - bound("min").unwrap_or(0.0)) / step;
            if (steps - steps.round()).abs() > 1e-9 {
                return invalid();
            }
        }
    }
    None
}

/// Name and value of every control a form submits.
fn entries(doc: &Document, form: NodeId, submitter: Option<NodeId>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for n in all(doc, form, "input, select, textarea, button") {
        let Some(name) = doc.get_attr(n, "name").filter(|v| !v.is_empty()) else { continue };
        if doc.has_attr(n, "disabled") {
            continue;
        }
        let ty = input_type(doc, n);
        let mut push = |v: String| out.push((name.to_string(), v));
        match doc.tag(n) {
            _ if is_button(doc, n).is_some() => {
                if submitter == Some(n) {
                    push(doc.get_attr(n, "value").unwrap_or("").to_string());
                }
            }
            Some("input") if matches!(ty.as_str(), "checkbox" | "radio") => {
                if doc.is_checked(n) {
                    push(doc.get_attr(n, "value").unwrap_or("on").to_string());
                }
            }
            Some("select") if doc.has_attr(n, "multiple") => {
                for o in all(doc, n, "option[selected]") {
                    push(option_value(doc, o));
                }
            }
            _ => push(doc.value(n)),
        }
    }
    out
}

fn option_value(doc: &Document, o: NodeId) -> String {
    doc.get_attr(o, "value").map_or_else(|| doc.text_content(o).trim().to_string(), str::to_string)
}

impl App {
    /// A click with everything it activates.
    pub fn click(&mut self, target: NodeId, data: EventData) -> bool {
        // Checkboxes and radio buttons change before listeners hear of it, and change back if
        // one of them prevents the click.
        let (check, radio, disabled) = {
            let e = self.engine.borrow();
            let ty = if e.doc.tag(target) == Some("input") { input_type(&e.doc, target) } else { String::new() };
            (ty == "checkbox", ty == "radio", closest(&e.doc, target, "button, input, select, textarea").is_some_and(|c| e.doc.has_attr(c, "disabled")))
        };
        if disabled {
            return true;
        }
        let was = self.engine.borrow().doc.is_checked(target);
        let mut unchecked = Vec::new();
        if check || radio {
            let mut e = self.engine.borrow_mut();
            if radio {
                unchecked = radio_group(&e.doc, target).into_iter().filter(|r| *r != target && e.doc.is_checked(*r)).collect();
                for r in &unchecked {
                    e.doc.set_checked(*r, false);
                }
            }
            e.doc.set_checked(target, radio || !was);
        }
        let data = EventData { detail: data.detail, ..data };
        if !self.emit("click", target, data) {
            let mut e = self.engine.borrow_mut();
            if check || radio {
                e.doc.set_checked(target, was);
            }
            for r in unchecked {
                e.doc.set_checked(r, true);
            }
            return false;
        }
        if check || radio && !was {
            self.fire_input(target, None);
            self.fire_change(target);
        }
        self.activate(target);
        self.click_top_layer(target);
        true
    }

    fn activate(&mut self, target: NodeId) {
        enum Act {
            Submit(NodeId, NodeId),
            Reset(NodeId),
            Label(NodeId, bool),
            Link(String),
            Pick(NodeId),
            Nothing,
        }
        let act = {
            let e = self.engine.borrow();
            let doc = &e.doc;
            // A click on a button's content is a click on the button.
            let button = closest(doc, target, "button, input[type=submit], input[type=reset], input[type=button]");
            if let Some((b, kind)) = button.and_then(|b| Some((b, is_button(doc, b)?))) {
                match (closest(doc, b, "form"), kind.as_str()) {
                    (Some(f), "submit") => Act::Submit(f, b),
                    (Some(f), "reset") => Act::Reset(f),
                    _ => Act::Nothing,
                }
            } else if let Some(a) = closest(doc, target, "a[href]") {
                Act::Link(doc.get_attr(a, "href").unwrap_or("").to_string())
            } else if closest(doc, target, "select, input").is_some_and(|c| c == target && (doc.tag(c) == Some("select") || matches!(input_type(doc, c).as_str(), "date" | "file"))) {
                Act::Pick(target)
            } else if closest(doc, target, "input, select, textarea").is_some() {
                Act::Nothing
            } else if let Some(label) = closest(doc, target, "label") {
                let control = match doc.get_attr(label, "for") {
                    Some(id) => doc.get_element_by_id(id),
                    None => doc.query_selector(label, "input, select, textarea, button").ok().flatten(),
                };
                match control.filter(|c| !doc.has_attr(*c, "disabled")) {
                    Some(c) => Act::Label(c, doc.tag(c) == Some("input") && matches!(input_type(doc, c).as_str(), "checkbox" | "radio")),
                    None => Act::Nothing,
                }
            } else {
                Act::Nothing
            }
        };
        match act {
            Act::Submit(form, by) => self.submit(form, Some(by)),
            Act::Reset(form) => self.reset(form),
            Act::Label(control, true) => drop(self.click(control, EventData { detail: 1, ..Default::default() })),
            Act::Label(control, false) => self.set_focus(Some(control)),
            Act::Link(href) => self.follow(&href),
            Act::Pick(control) => self.open_picker(control),
            Act::Nothing => {}
        }
    }

    fn follow(&mut self, href: &str) {
        if let Some(id) = href.strip_prefix('#') {
            let target = self.engine.borrow().doc.get_element_by_id(id);
            if let Some(n) = target {
                self.scroll_into_view(n, "start", false);
            }
        } else if ["http://", "https://", "mailto:"].iter().any(|p| href.to_ascii_lowercase().starts_with(p)) {
            let result = self.host.borrow_mut().call("open_url", &[href.into()]);
            if let Err(e) = result {
                self.host.borrow_mut().error(e);
            }
        }
    }

    /// Submit `form` as `by` would: validate it, then tell its listeners. In a dialog form
    /// (`method="dialog"`) the dialog closes instead.
    pub fn submit(&mut self, form: NodeId, by: Option<NodeId>) {
        let (dialog, novalidate) = {
            let e = self.engine.borrow();
            let doc = &e.doc;
            let dialog = doc.get_attr(form, "method").is_some_and(|m| m.eq_ignore_ascii_case("dialog")).then(|| closest(doc, form, "dialog")).flatten();
            (dialog, doc.has_attr(form, "novalidate") || by.is_some_and(|b| doc.has_attr(b, "formnovalidate")))
        };
        if let Some(d) = dialog {
            let value = by.and_then(|b| self.engine.borrow().doc.get_attr(b, "value").map(str::to_string)).unwrap_or_default();
            self.close_dialog(d, &value);
            return;
        }
        if !novalidate && !self.report_validity(form) {
            return;
        }
        let fields = entries(&self.engine.borrow().doc, form, by);
        self.emit("submit", form, EventData { fields, ..Default::default() });
    }

    /// Enter in a single-line field submits its form.
    pub fn submit_form(&mut self, control: NodeId) {
        let form = closest(&self.engine.borrow().doc, control, "form");
        if let Some(f) = form {
            self.submit(f, None);
        }
    }

    /// Check every control of `form`; the first bad one gets focus and a message.
    /// Check a form, or one control, and show the first problem next to it.
    pub fn report_validity(&mut self, form: NodeId) -> bool {
        let bad: Vec<(NodeId, String)> = {
            let e = self.engine.borrow();
            let controls = match e.doc.tag(form) {
                Some("input" | "select" | "textarea") => vec![form],
                _ => all(&e.doc, form, "input, select, textarea"),
            };
            controls.into_iter().filter_map(|n| Some((n, validation_message(&e.doc, n)?))).collect()
        };
        let mut first = None;
        for (n, message) in bad.iter() {
            // A listener that prevents `invalid` shows the problem itself.
            if self.emit("invalid", *n, EventData { data: message.clone(), ..Default::default() }) && first.is_none() {
                first = Some((*n, message.clone()));
            }
        }
        if let Some((n, message)) = first {
            self.set_focus(Some(n));
            self.engine.borrow_mut().show_validation_bubble(n, message);
        }
        bad.is_empty()
    }

    pub fn reset(&mut self, form: NodeId) {
        if !self.emit("reset", form, EventData::default()) {
            return;
        }
        let mut e = self.engine.borrow_mut();
        for n in all(&e.doc, form, "input, textarea") {
            if e.doc.tag(n) == Some("textarea") {
                let text = e.doc.text_content(n);
                e.doc.set_form_value(n, &text);
            } else if matches!(input_type(&e.doc, n).as_str(), "checkbox" | "radio") {
                let on = e.doc.has_attr(n, "checked");
                e.doc.set_checked(n, on);
            } else {
                let value = e.doc.get_attr(n, "value").unwrap_or("").to_string();
                e.doc.set_form_value(n, &value);
            }
        }
    }

    // ----- pickers -----

    /// Show the chooser of a `<select>`, date or file input.
    pub fn open_picker(&mut self, control: NodeId) {
        let (tag, ty) = {
            let e = self.engine.borrow();
            if e.doc.has_attr(control, "disabled") {
                return;
            }
            (e.doc.tag(control).unwrap_or("").to_string(), input_type(&e.doc, control))
        };
        let again = self.picker.as_ref().is_some_and(|p| p.control == control);
        self.close_picker();
        self.set_focus(Some(control));
        match (tag.as_str(), ty.as_str()) {
            _ if again => {}
            ("select", _) => self.open_list(control),
            ("input", "date") => {
                let value = self.engine.borrow().doc.value(control);
                let (year, month, day) = parse_date(&value).unwrap_or_else(|| { let (y, m, _) = today(); (y, m, 1) });
                self.open_calendar(control, year, month, day as usize - 1);
            }
            ("input", "file") => self.open_file_dialog(control),
            _ => {}
        }
    }

    fn popup(&mut self, control: NodeId, role: &str, css: &str) -> Option<NodeId> {
        self.forget_freed();
        let mut e = self.engine.borrow_mut();
        let r = e.element_rect(control)?;
        let body = e.doc.body()?;
        let popup = e.doc.create_element("div");
        e.doc.set_attr(popup, "role", role);
        let (vw, vh) = e.viewport;
        // Below the control, or above it when there is more room there.
        let below = vh - r[1] - r[3];
        let place = if below < 160.0 && r[1] > below { format!("bottom:{}px;max-height:{}px", vh - r[1], r[1] - 8.0) } else { format!("top:{}px;max-height:{}px", r[1] + r[3], below - 8.0) };
        e.doc.set_attr(popup, "style", &format!("position:fixed;left:{}px;{place};z-index:2147483000;overflow-y:auto;box-sizing:border-box;border:1px solid light-dark(#8a8a8f,#5a5a60);border-radius:6px;box-shadow:0 6px 24px #0005;font:13px sans-serif;background:light-dark(#fff,#2a2a2e);color:light-dark(#111,#f2f2f2);{css}", r[0].min(vw - 60.0).max(0.0)));
        // A modal dialog is above everything in the body, so its pickers go inside it.
        let parent = e.doc.closest(control, "dialog, [popover]").ok().flatten().filter(|d| e.doc.is_modal(*d) || e.doc.is_popover_open(*d)).unwrap_or(body);
        e.doc.append_child(parent, popup).ok()
    }

    fn open_list(&mut self, control: NodeId) {
        let (options, labels, active, width) = {
            let e = self.engine.borrow();
            let options = all(&e.doc, control, "option");
            let labels: Vec<String> = options.iter().map(|o| e.doc.get_attr(*o, "label").map_or_else(|| e.doc.text_content(*o).trim().to_string(), str::to_string)).collect();
            let active = options.iter().position(|o| e.doc.has_attr(*o, "selected")).unwrap_or(0);
            (options, labels, active, e.element_rect(control).map_or(60.0, |r| r[2].max(60.0)))
        };
        if options.is_empty() {
            return;
        }
        let Some(popup) = self.popup(control, "listbox", &format!("min-width:{width}px;padding:4px")) else { return };
        self.next_id += 1;
        let id = format!("keel-list-{}", self.next_id);
        let mut items = Vec::new();
        {
            let mut e = self.engine.borrow_mut();
            let doc = &mut e.doc;
            doc.set_attr(popup, "id", &id);
            if let Some(label) = doc.get_attr(control, "aria-label").or(doc.get_attr(control, "name")).map(str::to_string) {
                doc.set_attr(popup, "aria-label", &label);
            }
            for (i, label) in labels.iter().enumerate() {
                let item = doc.create_element("div");
                doc.set_attr(item, "id", &format!("{id}-{i}"));
                doc.set_attr(item, "role", "option");
                if doc.has_attr(options[i], "disabled") {
                    doc.set_attr(item, "aria-disabled", "true");
                }
                doc.set_text_content(item, label);
                let _ = doc.append_child(popup, item);
                items.push(item);
            }
            doc.set_attr(control, "aria-expanded", "true");
            doc.set_attr(control, "aria-controls", &id);
        }
        self.picker = Some(Picker { popup, control, kind: PickerKind::List { options, items, active } });
        self.paint_list();
    }

    fn paint_list(&mut self) {
        let Some(Picker { control, kind: PickerKind::List { options, items, active }, .. }) = &self.picker else { return };
        let mut e = self.engine.borrow_mut();
        let doc = &mut e.doc;
        for (i, item) in items.iter().enumerate() {
            let chosen = doc.has_attr(options[i], "selected");
            doc.set_attr(*item, "aria-selected", if chosen { "true" } else { "false" });
            let off = doc.has_attr(options[i], "disabled");
            doc.set_attr(*item, "style", &format!("padding:4px 10px;border-radius:4px;cursor:pointer;white-space:nowrap;{}{}", if i == *active { "background:#0a6cff;color:#fff;" } else { "" }, if off { "opacity:.45" } else { "" }));
        }
        let current = doc.get_attr(items[*active], "id").unwrap_or("").to_string();
        doc.set_attr(*control, "aria-activedescendant", &current);
        let item = items[*active];
        drop(e);
        self.scroll_into_view(item, "nearest", false);
    }

    fn open_calendar(&mut self, control: NodeId, year: i32, month: u32, active: usize) {
        let Some(popup) = self.popup(control, "dialog", "padding:8px") else { return };
        let mut e = self.engine.borrow_mut();
        let current = parse_date(&e.doc.value(control));
        let doc = &mut e.doc;
        doc.set_attr(popup, "aria-label", "Choose a date");
        doc.set_attr(popup, "aria-modal", "true");
        let button = |doc: &mut Document, parent: NodeId, text: &str, label: &str, css: &str| {
            let b = doc.create_element("button");
            doc.set_attr(b, "type", "button");
            doc.set_attr(b, "aria-label", label);
            doc.set_attr(b, "style", &format!("width:30px;height:28px;padding:0;border:0;border-radius:5px;background:transparent;color:inherit;font:inherit;cursor:pointer;{css}"));
            doc.set_text_content(b, text);
            let _ = doc.append_child(parent, b);
            b
        };
        let head = doc.create_element("div");
        doc.set_attr(head, "style", "display:flex;align-items:center;justify-content:space-between");
        let _ = doc.append_child(popup, head);
        let previous = button(doc, head, "‹", "Previous month", "");
        let title = doc.create_element("div");
        doc.set_attr(title, "aria-live", "polite");
        doc.set_attr(title, "aria-atomic", "true");
        doc.set_attr(title, "style", "font-weight:600");
        doc.set_text_content(title, &format!("{} {year}", MONTHS[month as usize - 1]));
        let _ = doc.append_child(head, title);
        let next = button(doc, head, "›", "Next month", "");
        let grid = doc.create_element("div");
        doc.set_attr(grid, "role", "group");
        doc.set_attr(grid, "style", "display:grid;grid-template-columns:repeat(7,30px);gap:2px;margin-top:4px;text-align:center");
        let _ = doc.append_child(popup, grid);
        for name in ["S", "M", "T", "W", "T", "F", "S"] {
            let s = doc.create_element("span");
            doc.set_attr(s, "style", "opacity:.6;font-size:11px");
            doc.set_text_content(s, name);
            let _ = doc.append_child(grid, s);
        }
        for _ in 0..weekday(year, month, 1) {
            let s = doc.create_element("span");
            let _ = doc.append_child(grid, s);
        }
        let days: Vec<NodeId> = (1..=month_days(year, month))
            .map(|d| {
                let chosen = current == Some((year, month, d));
                let b = button(doc, grid, &d.to_string(), &format!("{d} {} {year}", MONTHS[month as usize - 1]), if chosen { "background:#0a6cff;color:#fff" } else { "" });
                if chosen {
                    doc.set_attr(b, "aria-current", "date");
                }
                b
            })
            .collect();
        doc.focus_modality_keyboard = true;
        let active = active.min(days.len() - 1);
        doc.set_focus(Some(days[active]));
        drop(e);
        self.picker = Some(Picker { popup, control, kind: PickerKind::Calendar { year, month, days, active, previous, next } });
    }

    /// Close the open picker, if any.
    pub fn close_picker(&mut self) {
        let Some(p) = self.picker.take() else { return };
        let mut e = self.engine.borrow_mut();
        let doc = &mut e.doc;
        let inside = doc.focused().is_some_and(|f| doc.contains(p.popup, f));
        if doc.is_alive(p.popup) {
            doc.remove(p.popup);
        }
        if doc.is_alive(p.control) {
            if inside {
                doc.set_focus(Some(p.control));
            }
            if doc.tag(p.control) == Some("select") {
                doc.set_attr(p.control, "aria-expanded", "false");
            }
            for a in ["aria-controls", "aria-activedescendant"] {
                doc.remove_attr(p.control, a);
            }
        }
    }

    pub(crate) fn dismiss_picker_outside(&mut self, target: NodeId) {
        let Some(p) = &self.picker else { return };
        let outside = {
            let e = self.engine.borrow();
            !e.doc.contains(p.popup, target) && target != p.control
        };
        if outside {
            self.close_picker();
        }
    }

    fn announce_choice(&mut self, control: NodeId) {
        self.fire_input(control, None);
        self.fire_change(control);
    }

    fn choose_option(&mut self, index: usize) {
        let Some(Picker { control, kind: PickerKind::List { options, .. }, .. }) = &self.picker else { return };
        let (control, options) = (*control, options.clone());
        let changed = {
            let mut e = self.engine.borrow_mut();
            if e.doc.has_attr(options[index], "disabled") {
                return;
            }
            let was = e.doc.value(control);
            for (i, o) in options.iter().enumerate() {
                if i == index {
                    e.doc.set_attr(*o, "selected", "");
                } else {
                    e.doc.remove_attr(*o, "selected");
                }
            }
            e.doc.value(control) != was
        };
        self.close_picker();
        if changed {
            self.announce_choice(control);
        }
    }

    fn choose_day(&mut self, index: usize) {
        let Some(Picker { control, kind: PickerKind::Calendar { year, month, .. }, .. }) = &self.picker else { return };
        let (control, value) = (*control, format!("{year:04}-{month:02}-{:02}", index + 1));
        self.engine.borrow_mut().doc.set_form_value(control, &value);
        self.close_picker();
        self.announce_choice(control);
    }

    fn turn_month(&mut self, by: i32) {
        let Some(Picker { control, kind: PickerKind::Calendar { year, month, active, .. }, .. }) = &self.picker else { return };
        let (control, active) = (*control, *active);
        let months = year * 12 + *month as i32 - 1 + by;
        self.close_picker();
        self.open_calendar(control, months.div_euclid(12), months.rem_euclid(12) as u32 + 1, active);
    }

    /// Give an open picker its input. Returns true when the event is dealt with.
    pub(crate) fn picker_event(&mut self, kind: &str, target: NodeId, data: &EventData) -> bool {
        let Some(p) = &self.picker else { return false };
        let inside = self.engine.borrow().doc.contains(p.popup, target);
        match kind {
            "click" if inside => {
                enum Hit {
                    Option(usize),
                    Day(usize),
                    Month(i32),
                    None,
                }
                let e = self.engine.borrow();
                let at = |list: &[NodeId]| list.iter().position(|n| e.doc.contains(*n, target));
                let hit = match &p.kind {
                    PickerKind::List { items, .. } => at(items).map_or(Hit::None, Hit::Option),
                    PickerKind::Calendar { days, previous, next, .. } => match (at(&[*previous, *next]), at(days)) {
                        (Some(i), _) => Hit::Month(i as i32 * 2 - 1),
                        (_, Some(i)) => Hit::Day(i),
                        _ => Hit::None,
                    },
                };
                drop(e);
                match hit {
                    Hit::Option(i) => self.choose_option(i),
                    Hit::Day(i) => self.choose_day(i),
                    Hit::Month(by) => self.turn_month(by),
                    Hit::None => {}
                }
                true
            }
            "keydown" => {
                let key = data.key.as_str();
                let (active, count, across) = match &p.kind {
                    PickerKind::List { active, items, .. } => (*active, items.len(), 1),
                    PickerKind::Calendar { active, days, .. } => (*active, days.len(), 7),
                };
                let calendar = across == 7;
                let next = match key {
                    "Escape" => {
                        self.close_picker();
                        return true;
                    }
                    "Tab" => {
                        self.close_picker();
                        return false;
                    }
                    "Enter" | " " => {
                        if calendar {
                            self.choose_day(active);
                        } else {
                            self.choose_option(active);
                        }
                        return true;
                    }
                    "ArrowDown" => active + across,
                    "ArrowUp" => active.saturating_sub(across),
                    "ArrowRight" if calendar => active + 1,
                    "ArrowLeft" if calendar => active.saturating_sub(1),
                    "PageDown" | "PageUp" if calendar => {
                        self.turn_month(if key == "PageDown" { 1 } else { -1 });
                        return true;
                    }
                    "Home" => 0,
                    "End" => count - 1,
                    _ => return !calendar || inside,
                }
                .min(count - 1);
                let mut focus = None;
                match &mut self.picker.as_mut().unwrap().kind {
                    PickerKind::List { active, .. } => *active = next,
                    PickerKind::Calendar { active, days, .. } => {
                        *active = next;
                        focus = Some(days[next]);
                    }
                }
                if focus.is_some() {
                    self.engine.borrow_mut().doc.set_focus(focus);
                } else {
                    self.paint_list();
                }
                true
            }
            "keyup" => true,
            _ => inside,
        }
    }

    fn open_file_dialog(&mut self, input: NodeId) {
        let (extensions, multiple) = {
            let e = self.engine.borrow();
            let accept = e.doc.get_attr(input, "accept").unwrap_or("");
            (accept.split(',').map(|s| s.trim().trim_start_matches('.').to_string()).filter(|s| !s.is_empty() && !s.contains('/')).collect::<Vec<_>>(), e.doc.has_attr(input, "multiple"))
        };
        self.next_id += 1;
        let name = format!("\u{1}file-{}", self.next_id);
        self.file_inputs.push((name.clone(), input));
        let filters = if extensions.is_empty() { Vec::new() } else { vec![("Accepted files".to_string(), extensions)] };
        self.host.borrow_mut().open_dialog(&name, DialogOptions { multiple, title: "Choose a file".into(), filters, ..Default::default() });
    }

    /// Take a dialog's answer that belongs to a file input.
    pub(crate) fn file_answer(&mut self, s: &Signal) -> bool {
        let Some(at) = self.file_inputs.iter().position(|(name, _)| *name == s.name) else { return s.name.starts_with('\u{1}') };
        let (_, input) = self.file_inputs.remove(at);
        if !s.files.is_empty() && self.engine.borrow().doc.is_alive(input) {
            self.engine.borrow_mut().doc.set_form_value(input, &s.files[0]);
            self.file_values.insert(input, s.files.clone());
            self.announce_choice(input);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(weekday(2024, 2, 29), 4);
        assert_eq!(weekday(2000, 1, 1), 6);
        assert_eq!(month_days(1900, 2), 28);
        assert_eq!(parse_date("2024-02-30"), None);
        assert_eq!(parse_date("2024-02-29"), Some((2024, 2, 29)));
        let (y, m, d) = today();
        assert!(y >= 2025 && (1..=12).contains(&m) && (1..=31).contains(&d));
    }

    #[test]
    fn every_constraint_has_its_message() {
        let check = |html: &str| {
            let doc = Document::parse(&format!("<form>{html}</form>"));
            let n = doc.query_selector(doc.root(), "input, textarea, select").unwrap().unwrap();
            validation_message(&doc, n).unwrap_or_default()
        };
        assert_eq!(check("<input required>"), "Please fill out this field.");
        assert_eq!(check("<input required value=x>"), "");
        assert_eq!(check("<input required disabled>"), "");
        assert_eq!(check("<input type=email value='a@b'>"), "Please enter an email address.");
        assert_eq!(check("<input type=email value='a@b.co'>"), "");
        assert_eq!(check("<input type=email multiple value='a@b.co, bad'>"), "Please enter an email address.");
        assert_eq!(check("<input type=url value='example'>"), "Please enter a URL.");
        assert_eq!(check("<input type=url value='https://example.com/x'>"), "");
        assert_eq!(check("<input pattern='[a-z]{3}' value='abcd'>"), "Please match the requested format: [a-z]{3}.");
        assert_eq!(check("<input pattern='[a-z]{3}' value='abc'>"), "");
        assert_eq!(check("<input maxlength=2 value='abc'>"), "Please shorten this text to 2 characters or less (you are currently using 3 characters).");
        assert_eq!(check("<textarea minlength=5>abc</textarea>"), "Please lengthen this text to 5 characters or more (you are currently using 3 characters).");
        assert_eq!(check("<input type=number min=3 value=2>"), "Value must be greater than or equal to 3.");
        assert_eq!(check("<input type=number max=3 value=4>"), "Value must be less than or equal to 3.");
        assert_eq!(check("<input type=number step=0.5 min=1 value=2.25>"), "Please enter a valid value.");
        assert_eq!(check("<input type=number step=0.1 value=0.3>"), "");
        assert_eq!(check("<input type=checkbox required>"), "Please fill out this field.");
        assert_eq!(check("<input type=radio name=a required><input type=radio name=a checked>"), "");
        assert_eq!(check("<select required><option value=''>Pick</option></select>"), "Please select an item in the list.");
        assert_eq!(check("<input value=x data-error='Taken'>"), "Taken");
    }
}
