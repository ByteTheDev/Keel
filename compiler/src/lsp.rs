//! Synchronous LSP over standard I/O. Never writes editor buffers to disk.
use keel::{
    ast::{Ident, ItemKind},
    diag::Diags,
    driver::{self, Checked, Input},
    lexer::{self, T},
    nav, parser, rename,
    span::Span,
};
use serde_json::{json, Value as Json};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, Write},
    path::PathBuf,
};

/// Reads one `Content-Length` framed JSON message; `None` at end of input.
pub(crate) fn frame(reader: &mut impl BufRead) -> io::Result<Option<Json>> {
    let mut len = None;
    let mut header = String::new();
    loop {
        header.clear();
        if reader.read_line(&mut header)? == 0 {
            return Ok(None);
        }
        if header.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = header.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                len = value.trim().parse::<usize>().ok();
            }
        }
    }
    let n = len
        .filter(|&n| n <= 64 * 1024 * 1024)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid LSP Content-Length"))?;
    let mut bytes = vec![0; n];
    reader.read_exact(&mut bytes)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

/// Writes one message with its `Content-Length` header.
pub(crate) fn send(out: &mut impl Write, msg: Json) -> io::Result<()> {
    let data = msg.to_string();
    write!(out, "Content-Length: {}\r\n\r\n{}", data.len(), data)?;
    out.flush()
}

fn position(s: &str, offset: u32) -> Json {
    let prefix = &s[..s.floor_char_boundary((offset as usize).min(s.len()))];
    let line = prefix.bytes().filter(|&b| b == b'\n').count();
    let col = prefix.rsplit('\n').next().unwrap().encode_utf16().count();
    json!({"line":line, "character":col})
}

fn range(s: &str, span: Span) -> Json {
    json!({"start":position(s, span.lo), "end":position(s, span.hi)})
}

fn path(uri: &str) -> Option<PathBuf> {
    let raw = uri.strip_prefix("file://")?;
    if !raw.starts_with('/') {
        return None;
    }
    let mut decoded = Vec::new();
    let mut bytes = raw.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hi = (bytes.next()? as char).to_digit(16)?;
            let lo = (bytes.next()? as char).to_digit(16)?;
            decoded.push((hi * 16 + lo) as u8);
        } else {
            decoded.push(b);
        }
    }
    let text = String::from_utf8(decoded).ok()?;
    #[cfg(windows)]
    let text = text.trim_start_matches('/').replace('/', "\\");
    Some(PathBuf::from(text))
}

fn uri_of(file: &str) -> Option<String> {
    if file.starts_with("file://") {
        return Some(file.into());
    }
    let full = std::fs::canonicalize(file).ok()?;
    let text = full.to_str()?;
    #[cfg(windows)]
    let text = &format!("/{}", text.trim_start_matches(r"\\?\").replace('\\', "/"));
    let mut uri = String::from("file://");
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~:".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    Some(uri)
}

/// Byte offset of an LSP position (UTF-16 columns).
fn offset(s: &str, at: &Json) -> Option<u32> {
    let mut start = 0;
    for _ in 0..at["line"].as_u64()? {
        start += s[start..].find('\n')? + 1;
    }
    let line = s[start..].split('\n').next()?;
    let mut col = at["character"].as_u64()? as usize;
    for (i, c) in line.char_indices() {
        if col < c.len_utf16() {
            return Some((start + i) as u32);
        }
        col -= c.len_utf16();
    }
    Some((start + line.len()) as u32)
}

fn lookup(checked: &[Checked], uri: &str, at: &Json) -> Option<(usize, nav::Hit)> {
    checked.iter().enumerate().find_map(|(i, c)| {
        let file = c.program.sm.files.iter().position(|f| f.path == uri)?;
        let at = offset(&c.program.sm.files[file].src, at)?;
        Some((i, nav::find(c, file as u32, at)?))
    })
}

fn hover(checked: &[Checked], uri: &str, at: &Json) -> Json {
    let Some((i, hit)) = lookup(checked, uri, at) else {
        return Json::Null;
    };
    let mut text = format!("```keel\n{}\n```", hit.text);
    if let Some(doc) = hit.doc {
        text.push_str(&format!("\n\n{doc}"));
    }
    let src = &checked[i].program.sm.file(hit.span.file).src;
    json!({"contents":{"kind":"markdown","value":text},"range":range(src,hit.span)})
}

/// Declarations in the standard library have no file on disk, so they have no location.
fn definition(checked: &[Checked], uri: &str, at: &Json) -> Json {
    lookup(checked, uri, at)
        .and_then(|(i, hit)| location(&checked[i], hit.def?))
        .unwrap_or(Json::Null)
}

fn location(c: &Checked, span: Span) -> Option<Json> {
    let f = c.program.sm.file(span.file);
    if f.is_std {
        return None;
    }
    Some(json!({"uri":uri_of(&f.path)?,"range":range(&f.src,span)}))
}

/// The sources containing `uri`, read afresh so that edits never use stale offsets of files
/// that changed on disk, with the index of `uri` in them and the byte offset of `at`.
fn cursor(docs: &Docs, project: Option<&str>, uri: &str, at: &Json) -> Option<(Vec<Input>, usize, u32)> {
    groups(docs, project).into_iter().find_map(|g| {
        let i = g.iter().position(|f| f.path == uri)?;
        let at = offset(&g[i].src, at)?;
        Some((g, i, at))
    })
}

/// A checked program and the source map id of its input `i`.
fn check(inputs: &[Input], i: usize) -> (Checked, u32) {
    let c = driver::check(inputs, &mut Diags::default());
    // the standard library comes first in the source map, then the inputs in order
    let file = (c.program.sm.files.len() - inputs.len() + i) as u32;
    (c, file)
}

fn references(docs: &Docs, project: Option<&str>, uri: &str, params: &Json) -> Json {
    let Some((inputs, i, at)) = cursor(docs, project, uri, &params["position"]) else {
        return Json::Array(vec![]);
    };
    let (c, file) = check(&inputs, i);
    let declaration = params["context"]["includeDeclaration"].as_bool().unwrap_or(false);
    nav::references(&c, file, at, declaration).into_iter().filter_map(|s| location(&c, s)).collect()
}

const NOTHING: &str = "nothing to rename here";

fn prepare_rename(docs: &Docs, project: Option<&str>, uri: &str, at: &Json) -> Result<Json, String> {
    let (inputs, i, at) = cursor(docs, project, uri, at).ok_or(NOTHING)?;
    let (c, file) = check(&inputs, i);
    let (span, name) = rename::prepare(&c, file, at)?;
    Ok(json!({"range":range(&c.program.sm.file(span.file).src,span),"placeholder":name}))
}

fn rename_edit(docs: &Docs, project: Option<&str>, uri: &str, params: &Json) -> Result<Json, String> {
    let (inputs, i, at) = cursor(docs, project, uri, &params["position"]).ok_or(NOTHING)?;
    let new = params["newName"].as_str().ok_or("missing newName")?;
    let mut changes: BTreeMap<String, Vec<Json>> = BTreeMap::new();
    for (input, span, text) in rename::rename(&inputs, i, at, new)? {
        let f = &inputs[input];
        let uri = uri_of(&f.path).ok_or_else(|| format!("cannot find {}", f.path))?;
        changes.entry(uri).or_default().push(json!({"range":range(&f.src,span),"newText":text}));
    }
    Ok(json!({"changes":changes}))
}

fn workspace_symbols(checked: &[Checked], query: &str) -> Json {
    let query = query.to_lowercase();
    let mut result = vec![];
    for c in checked {
        for f in &c.program.files {
            for item in &f.items {
                if let Some((id, kind)) = symbol(&item.kind)
                    .filter(|(id, _)| id.name.to_lowercase().contains(&query))
                {
                    if let Some(at) = location(c, id.span) {
                        result.push(
                            json!({"name":id.name,"kind":kind,"location":at,"containerName":f.module}),
                        );
                    }
                }
            }
        }
    }
    Json::Array(result)
}

fn folds(src: &str) -> Json {
    let mut open = vec![];
    let mut result = vec![];
    for t in lexer::lex(src, 0, 0, &mut Diags::default()).tokens {
        match t.t {
            T::LBrace | T::LBracket | T::LParen => open.push(t.span.lo),
            T::RBrace | T::RBracket | T::RParen => {
                let Some(lo) = open.pop() else { continue };
                let line = |at| src[..at as usize].bytes().filter(|&b| b == b'\n').count();
                let (start, end) = (line(lo), line(t.span.lo));
                if end > start + 1 {
                    result.push(json!({"startLine":start,"endLine":end - 1}));
                }
            }
            _ => {}
        }
    }
    Json::Array(result)
}

struct Document {
    text: String,
    version: Json,
    actions: Vec<Json>,
}

type Docs = BTreeMap<String, Document>;

/// The programs to check: the project, with open buffers in place of their files, and then
/// each open document outside it on its own.
fn groups(docs: &Docs, project: Option<&str>) -> Vec<Vec<Input>> {
    let mut inputs = match project {
        Some(dir) => driver::inputs_for(dir, true).unwrap_or_default(),
        None => vec![],
    };
    let mut standalone = vec![];
    for (uri, doc) in docs.iter() {
        let file = path(uri).and_then(|p| p.canonicalize().ok());
        if let Some(input) = inputs
            .iter_mut()
            .find(|i| file.is_some() && std::fs::canonicalize(&i.path).ok() == file)
        {
            input.src.clone_from(&doc.text);
            input.path.clone_from(uri);
        } else {
            standalone.push(uri.clone());
        }
    }
    let mut groups = vec![inputs];
    for uri in standalone {
        groups.push(vec![Input::new(&uri, &docs[&uri].text, "main", false)]);
    }
    groups.retain(|g| !g.is_empty());
    groups
}

/// Checks the project and every open document, publishes the diagnostics and returns the
/// checked programs for navigation requests.
fn diagnostics(
    docs: &mut Docs,
    project: Option<&str>,
    out: &mut impl Write,
) -> io::Result<Vec<Checked>> {
    let groups = groups(docs, project);
    let mut programs = vec![];
    let mut reports: BTreeMap<String, Vec<Json>> = BTreeMap::new();
    for doc in docs.values_mut() {
        doc.actions.clear();
    }
    for group in &groups {
        let mut diags = Diags::default();
        let checked = driver::check(group, &mut diags);
        for d in diags.sorted() {
            let uri = &checked.program.sm.file(d.span.file).path;
            let Some(doc) = docs.get_mut(uri) else {
                continue;
            };
            let diagnostic = json!({"range": range(&doc.text,d.span), "severity":1,
                "source":"keel","code":d.code,"message":d.msg});
            if let Some(fix) = d.fix.filter(|f| f.span.file == d.span.file) {
                let edit = json!({"range":range(&doc.text,fix.span),"newText":fix.edit});
                doc.actions.push(
                    json!({"title":format!("Keel {} — {}",d.code,d.msg),"kind":"quickfix",
                    "diagnostics":[diagnostic],"edit":{"changes":{(uri):[edit]}}}),
                );
            }
            reports.entry(uri.clone()).or_default().push(diagnostic);
        }
        programs.push(checked);
    }
    for (uri, doc) in docs {
        send(
            out,
            json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics",
            "params":{"uri":uri,"version":doc.version,"diagnostics":reports.remove(uri).unwrap_or_default()}}),
        )?;
    }
    Ok(programs)
}

fn symbol(kind: &ItemKind) -> Option<(&Ident, u8)> {
    Some(match kind {
        ItemKind::Fn(f) if f.sig.name.span.lo != f.sig.name.span.hi => (&f.sig.name, 12),
        ItemKind::Extern(f) => (&f.sig.name, 12),
        ItemKind::Struct(s) => (&s.name, 23),
        ItemKind::Enum(e) => (&e.name, 10),
        ItemKind::Const(c) => (&c.name, 14),
        ItemKind::Trait(t) => (&t.name, 11),
        _ => return None,
    })
}

fn symbols(src: &str) -> Json {
    let parsed = parser::parse_file(
        src,
        0,
        "main",
        false,
        &parser::IdGen::new(),
        &mut Diags::default(),
    );
    let mut result = vec![];
    for item in parsed.file.items {
        let Some((id, kind)) = symbol(&item.kind) else {
            continue;
        };
        result.push(json!({"name":id.name,"kind":kind,"range":range(src,item.span),"selectionRange":range(src,id.span)}));
    }
    Json::Array(result)
}

pub fn run(project: Option<&str>) -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut out = io::stdout().lock();
    let mut docs = Docs::new();
    let mut checked = vec![];
    let mut shutdown = false;
    while let Some(req) = frame(&mut input)? {
        let p = &req["params"];
        let text = &p["textDocument"];
        let uri = text["uri"].as_str().unwrap_or_default();
        let method = req["method"].as_str().unwrap_or_default();
        if method == "exit" {
            return if shutdown {
                Ok(())
            } else {
                Err(io::Error::other("exit before shutdown"))
            };
        }
        let result = match method {
            "initialize" => {
                json!({"capabilities":{"textDocumentSync":{"openClose":true,"change":1},
                "documentFormattingProvider":true,"documentSymbolProvider":true,"codeActionProvider":true,
                "hoverProvider":true,"definitionProvider":true,"referencesProvider":true,"renameProvider":{"prepareProvider":true},"workspaceSymbolProvider":true,"foldingRangeProvider":true},
                "serverInfo":{"name":"keel","version":env!("CARGO_PKG_VERSION")}})
            }
            "shutdown" => {
                shutdown = true;
                Json::Null
            }
            "textDocument/didOpen" | "textDocument/didChange" => {
                let next = if method.ends_with("Open") {
                    &text["text"]
                } else {
                    &p["contentChanges"][0]["text"]
                };
                if let Some(src) = next.as_str() {
                    docs.insert(
                        uri.into(),
                        Document {
                            text: src.into(),
                            version: text["version"].clone(),
                            actions: vec![],
                        },
                    );
                    checked = diagnostics(&mut docs, project, &mut out)?;
                }
                continue;
            }
            "textDocument/didClose" => {
                docs.remove(uri);
                send(
                    &mut out,
                    json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[]}}),
                )?;
                checked = diagnostics(&mut docs, project, &mut out)?;
                continue;
            }
            "textDocument/documentSymbol" => docs.get(uri).map_or(Json::Null, |d| symbols(&d.text)),
            "textDocument/hover" => hover(&checked, uri, &p["position"]),
            "textDocument/definition" => definition(&checked, uri, &p["position"]),
            "textDocument/references" => references(&docs, project, uri, p),
            "textDocument/prepareRename" | "textDocument/rename" => {
                let answer = if method.ends_with("prepareRename") {
                    prepare_rename(&docs, project, uri, &p["position"])
                } else {
                    rename_edit(&docs, project, uri, p)
                };
                match answer {
                    Ok(result) => result,
                    Err(message) => {
                        if let Some(id) = req.get("id") {
                            send(
                                &mut out,
                                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32803,"message":message}}),
                            )?;
                        }
                        continue;
                    }
                }
            }
            "textDocument/foldingRange" => docs.get(uri).map_or(Json::Null, |d| folds(&d.text)),
            "workspace/symbol" => {
                workspace_symbols(&checked, p["query"].as_str().unwrap_or_default())
            }
            "textDocument/formatting" => {
                let mut edits = vec![];
                if let Some(doc) = docs.get(uri) {
                    let s = &doc.text;
                    let mut d = Diags::default();
                    parser::parse_file(s, 0, "main", false, &parser::IdGen::new(), &mut d);
                    if !d.has_errors() {
                        if let Some(new) = keel::fmt::format(s).filter(|f| f != s) {
                            edits.push(json!({"range":range(s,Span::new(0,0,s.len() as u32)),"newText":new}));
                        }
                    }
                }
                Json::Array(edits)
            }
            "textDocument/codeAction" => {
                let requested = p["context"]["diagnostics"].as_array();
                let actions = docs
                    .get(uri)
                    .into_iter()
                    .flat_map(|doc| &doc.actions)
                    .filter(|a| {
                        requested.is_some_and(|ds| {
                            ds.iter().any(|d| {
                                d["code"] == a["diagnostics"][0]["code"]
                                    && d["range"] == a["diagnostics"][0]["range"]
                            })
                        })
                    })
                    .cloned()
                    .collect();
                Json::Array(actions)
            }
            _ => {
                if let Some(id) = req.get("id") {
                    send(
                        &mut out,
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}),
                    )?;
                }
                continue;
            }
        };
        if let Some(id) = req.get("id") {
            send(&mut out, json!({"jsonrpc":"2.0","id":id,"result":result}))?;
        }
    }
    Ok(())
}
