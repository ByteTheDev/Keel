//! What runs an application: a loop that hands out events one at a time and takes views back.
//!
//! The application owns the loop. It asks for the [`Next`] thing to do, updates its state for an
//! event, or builds a view when all events are handled. Nothing calls back into it.

use crate::session::Session;
use rendrix_host::{Delivery, VNode};

#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    Event(Delivery),
    /// Every event is handled: build the view and [`Shell::commit`] it.
    Commit,
    Quit,
}

pub trait Shell {
    /// Wait for something to do.
    fn next(&mut self) -> Result<Next, String>;
    /// Show `view`. Elements called `window` open further windows, wherever they are in it.
    fn commit(&mut self, view: VNode);
    /// The window the last event came from, or the first one.
    fn session(&mut self) -> Option<&mut Session>;
}

/// A further window a view asks for.
#[derive(Debug, Clone)]
pub struct ChildWindow {
    pub key: String,
    pub title: String,
    pub size: (u32, u32),
    /// Its content, as the `body` of its document.
    pub view: VNode,
}

/// Take the `window` elements out of a view.
pub fn take_windows(view: &mut VNode) -> Vec<ChildWindow> {
    let mut out = Vec::new();
    collect(view, &mut out);
    out
}

fn collect(node: &mut VNode, out: &mut Vec<ChildWindow>) {
    if node.kids.iter().any(|k| k.tag == "window") {
        let kids = std::mem::take(&mut node.kids);
        for mut kid in kids {
            if kid.tag != "window" {
                node.kids.push(kid);
                continue;
            }
            collect(&mut kid, out);
            let mut take = |name: &str| kid.attrs.iter().position(|a| a.0 == name).map(|i| kid.attrs.remove(i).1);
            let title = take("title").unwrap_or_default();
            let mut side = |name: &str, or: u32| take(name).and_then(|v| v.trim().parse::<f64>().ok()).map_or(or, |v| v.clamp(80.0, 16384.0) as u32);
            let size = (side("width", 640), side("height", 480));
            let key = if kid.key.is_empty() { format!("window-{}", out.len()) } else { std::mem::take(&mut kid.key) };
            kid.tag = "body".into();
            out.push(ChildWindow { key, title, size, view: kid });
        }
    }
    for kid in &mut node.kids {
        collect(kid, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_taken_out_of_the_view() {
        let mut child = VNode::element("window");
        child.key = "prefs".into();
        child.attrs = vec![("title".into(), "Settings".into()), ("width".into(), "300".into()), ("class".into(), "dark".into())];
        child.kids = vec![VNode::text("hi")];
        let mut section = VNode::element("section");
        section.kids = vec![VNode::text("a"), child, VNode::text("b")];
        let mut root = VNode::element("div");
        root.kids = vec![section];
        let w = take_windows(&mut root);
        assert_eq!(root.kids[0].kids.len(), 2);
        assert_eq!((w[0].key.as_str(), w[0].title.as_str(), w[0].size), ("prefs", "Settings", (300, 480)));
        assert_eq!(w[0].view.tag, "body");
        assert_eq!(w[0].view.attrs, vec![("class".to_string(), "dark".to_string())]);
    }
}
