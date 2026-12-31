//! What an application is before it runs: its first window and the files it reads.

use crate::rendering::RenderingConfig;
use rendrix_core::AssetProvider;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Files an application refers to by relative path: images, fonts, stylesheets, sounds.
#[derive(Clone, Default)]
pub struct Assets {
    /// Files compiled into the executable.
    pub packed: Arc<BTreeMap<String, Cow<'static, [u8]>>>,
    /// A directory to look in first, while developing.
    pub dir: Option<PathBuf>,
}

impl Assets {
    pub fn from_dir(dir: impl Into<PathBuf>) -> Assets {
        Assets { packed: Default::default(), dir: Some(dir.into()) }
    }

    pub fn provider(&self) -> Box<dyn AssetProvider> {
        Box::new(self.clone())
    }
}

impl AssetProvider for Assets {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        let path = path.split(['?', '#']).next().unwrap_or(path).trim_start_matches("./").trim_start_matches('/').replace('\\', "/");
        // A relative path may not leave the directory.
        let inside = !path.split('/').any(|part| part == "..");
        if let Some(bytes) = self.dir.as_ref().filter(|_| inside).and_then(|d| {
            let root = std::fs::canonicalize(d).ok()?;
            let resolved = std::fs::canonicalize(root.join(&path)).ok()?;
            resolved.starts_with(&root).then(|| std::fs::read(resolved).ok()).flatten()
        }) {
            return Some(bytes);
        }
        self.packed.get(&path).map(|b| b.to_vec())
    }
}

#[derive(Clone)]
pub struct AppSpec {
    pub name: String,
    /// Title of the first window; the name when empty.
    pub title: String,
    pub width: u32,
    pub height: u32,
    /// The document a view is shown in: `<html>` attributes, stylesheets and an empty body.
    pub html: String,
    pub assets: Assets,
    pub rendering: RenderingConfig,
}

impl Default for AppSpec {
    fn default() -> AppSpec {
        AppSpec { name: "app".into(), title: String::new(), width: 960, height: 640, html: document(&[], ""), assets: Assets::default(), rendering: Default::default() }
    }
}

impl AppSpec {
    /// An application that is nothing but a document.
    pub fn page(name: &str, html: &str) -> AppSpec {
        AppSpec { name: name.into(), html: html.into(), ..Default::default() }
    }

    pub fn window_title(&self) -> String {
        if self.title.is_empty() { self.name.clone() } else { self.title.clone() }
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;")
}

/// An empty document that uses `sheets` (paths of stylesheets) and then `css`.
pub fn document(sheets: &[String], css: &str) -> String {
    let links: String = sheets.iter().map(|s| format!("<link rel=\"stylesheet\" href=\"{}\">", escape(s))).collect();
    // `</style` cannot occur in valid CSS outside a string, where `<\/style` means the same.
    let css = css.replace("</style", "<\\/style");
    format!("<!doctype html><html><head>{links}<style>{css}</style></head><body></body></html>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assets_stay_inside_their_directory() {
        let dir = std::env::temp_dir().join(format!("rendrix-assets-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(dir.join("secret"), "s").unwrap();
        std::fs::write(dir.join("a/x.css"), "x").unwrap();
        let mut packed = BTreeMap::new();
        packed.insert("y.css".to_string(), Cow::Borrowed(&b"y"[..]));
        let a = Assets { packed: Arc::new(packed), dir: Some(dir.join("a")) };
        assert_eq!(a.read("./x.css?v=2").as_deref(), Some(&b"x"[..]));
        assert_eq!(a.read("/y.css").as_deref(), Some(&b"y"[..]));
        assert_eq!(a.read("../secret"), None);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("secret"), dir.join("a/link")).unwrap();
            assert_eq!(a.read("link"), None);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
