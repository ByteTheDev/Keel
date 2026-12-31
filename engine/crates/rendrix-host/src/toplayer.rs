//! The top layer: popovers, modal dialogs and disclosure widgets.

use crate::app::App;
use crate::events::EventData;
use rendrix_dom::NodeId;

fn state(open: bool) -> EventData {
    EventData { data: if open { "open" } else { "closed" }.into(), ..Default::default() }
}

impl App {
    /// `auto`, `manual` or `hint`, for an element that is a popover.
    fn popover_kind(&self, node: NodeId) -> Option<String> {
        let e = self.engine.borrow();
        let v = e.doc.get_attr(node, "popover")?.to_ascii_lowercase();
        Some(if v.is_empty() || v == "auto" { "auto".into() } else if v == "hint" { v } else { "manual".into() })
    }

    /// Open or close a popover. Returns whether it is open afterwards.
    pub fn set_popover(&mut self, node: NodeId, open: bool) -> bool {
        let was = self.engine.borrow().doc.is_popover_open(node);
        let Some(kind) = self.popover_kind(node).filter(|_| was != open) else { return was };
        if !self.emit("beforetoggle", node, state(open)) && open {
            return false;
        }
        if open {
            if kind == "auto" {
                let parent = self.engine.borrow().doc.parent(node);
                self.hide_auto_popovers(parent);
            }
            self.popovers.push(node);
        } else {
            self.popovers.retain(|n| *n != node);
        }
        self.engine.borrow_mut().doc.set_popover_open(node, open);
        self.emit("toggle", node, state(open));
        open
    }

    /// Close automatic popovers, except those around `keep`.
    pub(crate) fn hide_auto_popovers(&mut self, keep: Option<NodeId>) {
        for p in self.popovers.clone().into_iter().rev() {
            let stays = {
                let e = self.engine.borrow();
                !e.doc.is_connected(p) || keep.is_some_and(|k| e.doc.contains(p, k))
            };
            if !stays && self.popover_kind(p).as_deref() == Some("auto") {
                self.set_popover(p, false);
            }
        }
    }

    /// Open a `<dialog>` over everything else and move focus into it.
    pub fn show_modal(&mut self, node: NodeId) {
        {
            let mut e = self.engine.borrow_mut();
            if !e.doc.is_connected(node) || e.doc.is_modal(node) {
                return;
            }
            e.doc.set_attr(node, "open", "");
            e.doc.set_modal(node, true);
        }
        self.modals.push(node);
        let first = {
            let e = self.engine.borrow();
            let find = |s: &str| e.doc.query_selector(node, s).ok().flatten();
            find("[autofocus]").or_else(|| find("button, input, select, textarea, a[href], [tabindex]"))
        };
        if first.is_some() {
            self.set_focus(first);
        }
    }

    /// Close a dialog. Its `close` event carries `value`, the button that closed it.
    pub fn close_dialog(&mut self, node: NodeId, value: &str) {
        let returned_to = {
            let mut e = self.engine.borrow_mut();
            if !e.doc.has_attr(node, "open") {
                return;
            }
            e.doc.remove_attr(node, "open");
            e.doc.set_modal(node, false);
            // Focus goes back to what had it before the dialog took it.
            let inside = e.doc.focused().is_some_and(|f| e.doc.contains(node, f));
            inside.then(|| e.doc.focus_trail().iter().rev().copied().find(|n| e.doc.is_connected(*n) && !e.doc.contains(node, *n) && e.doc.is_focusable(*n)))
        };
        self.modals.retain(|n| *n != node);
        if let Some(to) = returned_to {
            self.set_focus(to);
        }
        self.emit("close", node, EventData { value: value.to_string(), data: value.to_string(), ..Default::default() });
    }

    /// Open or close a `<details>`; ones that share its `name` close.
    pub fn set_details(&mut self, node: NodeId, open: bool) {
        let others: Vec<NodeId> = {
            let e = self.engine.borrow();
            if e.doc.has_attr(node, "open") == open {
                return;
            }
            match e.doc.get_attr(node, "name").filter(|n| open && !n.is_empty()) {
                Some(name) => e.doc.query_selector_all(e.doc.root(), "details[open]").unwrap_or_default().into_iter().filter(|n| *n != node && e.doc.get_attr(*n, "name") == Some(name)).collect(),
                None => Vec::new(),
            }
        };
        for other in others {
            self.set_details(other, false);
        }
        {
            let mut e = self.engine.borrow_mut();
            if open {
                e.doc.set_attr(node, "open", "");
            } else {
                e.doc.remove_attr(node, "open");
            }
        }
        self.emit("toggle", node, state(open));
    }

    /// Escape closes the topmost automatic popover, else the topmost modal dialog.
    pub(crate) fn escape(&mut self) {
        if let Some(p) = self.popovers.iter().rev().copied().find(|p| self.popover_kind(*p).as_deref() == Some("auto")) {
            self.set_popover(p, false);
        } else if let Some(dialog) = self.modals.last().copied() {
            if self.emit("cancel", dialog, EventData::default()) {
                self.close_dialog(dialog, "");
            }
        }
    }

    /// What a click does to the top layer. Runs after the click's listeners.
    pub(crate) fn click_top_layer(&mut self, target: NodeId) {
        let (invoker, details) = {
            let e = self.engine.borrow();
            let doc = &e.doc;
            let invoker = doc.closest(target, "[popovertarget]").ok().flatten().and_then(|b| {
                let pop = doc.get_element_by_id(doc.get_attr(b, "popovertarget")?)?;
                Some((pop, doc.get_attr(b, "popovertargetaction").unwrap_or("toggle").to_ascii_lowercase()))
            });
            let details = doc.closest(target, "summary").ok().flatten().and_then(|s| doc.parent(s)).filter(|p| doc.tag(*p) == Some("details"));
            (invoker, details)
        };
        if let Some((pop, action)) = invoker.filter(|(p, _)| self.popover_kind(*p).is_some()) {
            let open = match action.as_str() {
                "show" => true,
                "hide" => false,
                _ => !self.engine.borrow().doc.is_popover_open(pop),
            };
            self.set_popover(pop, open);
            return;
        }
        if let Some(d) = details {
            let open = self.engine.borrow().doc.has_attr(d, "open");
            self.set_details(d, !open);
        }
        self.hide_auto_popovers(Some(target));
    }
}
