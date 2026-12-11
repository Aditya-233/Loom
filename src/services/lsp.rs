use crate::config::LspServerConfig;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub line: usize,
    pub col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub severity: DiagSeverity,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct CompletionItem {
    pub label: String,
    pub insert_text: String,
    pub is_snippet: bool,
    pub detail: Option<String>,
}

/// Expand an LSP snippet string (e.g. `vector<${1:Tp}>` or `func($1)`) into
/// `(expanded_text, cursor_byte_offset_within_expanded)`.
/// For a single placeholder (like `vector<${1:typename Tp}>`), the placeholder text is
/// cleared so the cursor lands cleanly at `vector<|>`.
pub fn expand_snippet(raw: &str) -> (String, usize) {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut first_tabstop: Option<usize> = None;
    let mut final_tabstop: Option<usize> = None;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if matches!(next, b'$' | b'}' | b'\\') {
                out.push(next as char);
                i += 2;
                continue;
            }
        }
        if bytes[i] == b'$' {
            if i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let num: usize = raw[i + 1..j].parse().unwrap_or(0);
                if num == 0 {
                    final_tabstop = Some(out.len());
                } else if first_tabstop.is_none() {
                    first_tabstop = Some(out.len());
                }
                i = j;
                continue;
            } else if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                // Find matching '}' handling nested braces
                let mut j = i + 2;
                let mut depth = 1usize;
                while j < bytes.len() && depth > 0 {
                    if bytes[j] == b'\\' && j + 1 < bytes.len() {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == b'{' {
                        depth += 1;
                    } else if bytes[j] == b'}' {
                        depth -= 1;
                    }
                    j += 1;
                }
                let inner = &raw[i + 2..j.saturating_sub(1)];
                let num_str: String = inner.chars().take_while(|c| c.is_ascii_digit()).collect();
                let num: usize = num_str.parse().unwrap_or(0);
                if num == 0 {
                    final_tabstop = Some(out.len());
                } else if first_tabstop.is_none() {
                    first_tabstop = Some(out.len());
                }
                // Intentionally leave placeholder empty so `vector<${1:Tp}>` -> `vector<|>`
                i = j;
                continue;
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    let cursor_offset = first_tabstop.or(final_tabstop).unwrap_or(out.len());
    (out, cursor_offset)
}

#[derive(Debug, Clone)]
pub struct TextEdit {
    pub start_line: usize,
    pub start_col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub new_text: String,
}

#[derive(Debug, Clone)]
pub enum LspEvent {
    Diagnostics {
        path: PathBuf,
        items: Vec<Diagnostic>,
    },
    Hover {
        text: String,
    },
    Definition {
        path: PathBuf,
        line: usize,
        col: usize,
    },
    Completions {
        items: Vec<CompletionItem>,
    },
    FormatEdits {
        path: PathBuf,
        edits: Vec<TextEdit>,
    },
    ServerInstalled { group: String },
    Status(String),
}

#[derive(Debug, Clone)]
enum PendingKind {
    Hover,
    Definition,
    Completion,
    Formatting(PathBuf),
}

struct LspServer {
    _child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: i64,
    pending_tx: Sender<(i64, PendingKind)>,
    opened_docs: HashMap<PathBuf, i64>,
}

impl LspServer {
    fn spawn(
        bin_path: &Path,
        cfg: &LspServerConfig,
        root: &Path,
        event_tx: Sender<LspEvent>,
    ) -> Result<Self, String> {
        let mut child = Command::new(bin_path)
            .args(&cfg.args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to spawn {}: {}", cfg.command, e))?;

        let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or("Missing LSP stdin")?));
        let stdout = child.stdout.take().ok_or("Missing LSP stdout")?;
        let (pending_tx, pending_rx) = mpsc::channel::<(i64, PendingKind)>();
        let stdin_for_reader = Arc::clone(&stdin);

        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut pending: HashMap<i64, PendingKind> = HashMap::new();
            loop {
                while let Ok((id, kind)) = pending_rx.try_recv() {
                    pending.insert(id, kind);
                }
                let Some(msg) = read_rpc_message(&mut reader) else {
                    break;
                };
                while let Ok((id, kind)) = pending_rx.try_recv() {
                    pending.insert(id, kind);
                }
                handle_incoming_rpc(msg, &mut pending, &event_tx, &stdin_for_reader);
            }
        });

        let mut server = Self {
            _child: child,
            stdin,
            next_id: 1,
            pending_tx,
            opened_docs: HashMap::new(),
        };

        let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let root_uri = path_to_uri(&canonical_root);
        let root_name = canonical_root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "workspace".into());
        let init_id = server.alloc_id();
        let _ = server.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": init_id,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "rootPath": canonical_root.to_string_lossy(),
                "rootUri": root_uri,
                "workspaceFolders": [{
                    "uri": root_uri,
                    "name": root_name
                }],
                "capabilities": {
                    "workspace": {
                        "configuration": true,
                        "workspaceFolders": true
                    },
                    "textDocument": {
                        "synchronization": { "didSave": true },
                        "completion": {
                            "completionItem": {
                                "snippetSupport": true,
                                "insertReplaceSupport": false
                            }
                        },
                        "hover": { "contentFormat": ["plaintext", "markdown"] },
                        "definition": {},
                        "formatting": {},
                        "publishDiagnostics": {
                            "relatedInformation": true
                        }
                    }
                }
            }
        }));
        let _ = server.send_raw(&json!({
            "jsonrpc": "2.0",
            "method": "initialized",
            "params": {}
        }));

        Ok(server)
    }

    fn alloc_id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn send_raw(&mut self, value: &Value) -> std::io::Result<()> {
        write_rpc_message(&self.stdin, value)
    }
}

fn write_rpc_message(stdin: &Arc<Mutex<ChildStdin>>, value: &Value) -> std::io::Result<()> {
    let body = value.to_string();
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    if let Ok(mut guard) = stdin.lock() {
        guard.write_all(header.as_bytes())?;
        guard.write_all(body.as_bytes())?;
        guard.flush()?;
    }
    Ok(())
}

/// Manages at most one lightweight stdio LSP server per language ID.
pub struct LspManager {
    configs: HashMap<String, LspServerConfig>,
    root: PathBuf,
    servers: HashMap<String, LspServer>,
    failed_langs: HashMap<String, String>,
    installing_groups: HashSet<String>,
    event_tx: Sender<LspEvent>,
    pub event_rx: Receiver<LspEvent>,
}

impl LspManager {
    pub fn new(configs: HashMap<String, LspServerConfig>, root: PathBuf) -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        Self {
            configs,
            root,
            servers: HashMap::new(),
            failed_langs: HashMap::new(),
            installing_groups: HashSet::new(),
            event_tx,
            event_rx,
        }
    }

    pub fn mark_installed(&mut self, group: &str) {
        self.installing_groups.remove(group);
        for lang in langs_for_group(group) {
            self.failed_langs.remove(*lang);
        }
    }

    fn ensure_server(&mut self, lang: &str) -> Option<&mut LspServer> {
        if self.failed_langs.contains_key(lang) {
            return None;
        }
        if !self.servers.contains_key(lang) {
            let cfg = self.configs.get(lang)?.clone();
            if !cfg.enabled {
                return None;
            }
            let Some(bin_path) = resolve_lsp_binary(lang, &cfg) else {
                // Zed-style on-demand auto-install into ~/.local/share/loom/lsp/
                if let Some(group) = lsp_group_for_lang(lang) {
                    if self.installing_groups.insert(group.to_string()) {
                        let tx = self.event_tx.clone();
                        let group_owned = group.to_string();
                        let cache_dir = loom_lsp_cache_dir();
                        thread::spawn(move || {
                            auto_install_lsp_group(&group_owned, &cache_dir, &tx);
                        });
                    }
                } else {
                    self.failed_langs
                        .insert(lang.to_string(), format!("{} not found", cfg.command));
                }
                return None;
            };
            match LspServer::spawn(&bin_path, &cfg, &self.root, self.event_tx.clone()) {
                Ok(srv) => {
                    let _ = self
                        .event_tx
                        .send(LspEvent::Status(format!("LSP: {} ready", cfg.command)));
                    self.servers.insert(lang.to_string(), srv);
                }
                Err(err) => {
                    self.failed_langs.insert(lang.to_string(), err);
                    return None;
                }
            }
        }
        self.servers.get_mut(lang)
    }

    pub fn did_open(&mut self, lang: &str, path: &Path, text: &str) {
        let Some(srv) = self.ensure_server(lang) else {
            return;
        };
        if srv.opened_docs.contains_key(path) {
            return;
        }
        srv.opened_docs.insert(path.to_path_buf(), 1);
        let _ = srv.send_raw(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": path_to_uri(path),
                    "languageId": lang,
                    "version": 1,
                    "text": text
                }
            }
        }));
    }

    pub fn did_change(&mut self, lang: &str, path: &Path, full_text: &str) {
        let Some(srv) = self.servers.get_mut(lang) else {
            return;
        };
        let ver = srv
            .opened_docs
            .entry(path.to_path_buf())
            .and_modify(|v| *v += 1)
            .or_insert(1);
        let version = *ver;
        let _ = srv.send_raw(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": path_to_uri(path), "version": version },
                "contentChanges": [{ "text": full_text }]
            }
        }));
    }

    pub fn did_save(&mut self, lang: &str, path: &Path) {
        let Some(srv) = self.servers.get_mut(lang) else {
            return;
        };
        let _ = srv.send_raw(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didSave",
            "params": {
                "textDocument": { "uri": path_to_uri(path) }
            }
        }));
    }

    pub fn request_hover(&mut self, lang: &str, path: &Path, line: usize, col: usize) {
        let Some(srv) = self.ensure_server(lang) else {
            return;
        };
        let id = srv.alloc_id();
        let _ = srv.pending_tx.send((id, PendingKind::Hover));
        let _ = srv.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": col }
            }
        }));
    }

    pub fn request_definition(&mut self, lang: &str, path: &Path, line: usize, col: usize) {
        let Some(srv) = self.ensure_server(lang) else {
            return;
        };
        let id = srv.alloc_id();
        let _ = srv.pending_tx.send((id, PendingKind::Definition));
        let _ = srv.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": col }
            }
        }));
    }

    pub fn request_completion(&mut self, lang: &str, path: &Path, line: usize, col: usize) {
        let Some(srv) = self.ensure_server(lang) else {
            return;
        };
        let id = srv.alloc_id();
        let _ = srv.pending_tx.send((id, PendingKind::Completion));
        let _ = srv.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "textDocument/completion",
            "params": {
                "textDocument": { "uri": path_to_uri(path) },
                "position": { "line": line, "character": col }
            }
        }));
    }

    pub fn request_formatting(
        &mut self,
        lang: &str,
        path: &Path,
        tab_size: usize,
        insert_spaces: bool,
    ) {
        let Some(srv) = self.ensure_server(lang) else {
            return;
        };
        let id = srv.alloc_id();
        let _ = srv
            .pending_tx
            .send((id, PendingKind::Formatting(path.to_path_buf())));
        let _ = srv.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "textDocument/formatting",
            "params": {
                "textDocument": { "uri": path_to_uri(path) },
                "options": {
                    "tabSize": tab_size,
                    "insertSpaces": insert_spaces
                }
            }
        }));
    }
}

fn read_rpc_message<R: BufRead>(reader: &mut R) -> Option<Value> {
    let mut content_len: Option<usize> = None;
    let mut header = String::new();
    loop {
        header.clear();
        let n = reader.read_line(&mut header).ok()?;
        if n == 0 {
            return None;
        }
        let line = header.trim();
        if line.is_empty() {
            break;
        }
        if let Some(val) = line
            .strip_prefix("Content-Length:")
            .or_else(|| line.strip_prefix("content-length:"))
        {
            content_len = val.trim().parse::<usize>().ok();
        }
    }
    let len = content_len?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

fn handle_incoming_rpc(
    msg: Value,
    pending: &mut HashMap<i64, PendingKind>,
    tx: &Sender<LspEvent>,
    stdin: &Arc<Mutex<ChildStdin>>,
) {
    if let Some(method) = msg.get("method").and_then(|v| v.as_str()) {
        // Server-initiated request (has both `method` and `id`) — must reply so LSPs don't stall
        if let Some(req_id) = msg.get("id") {
            let result = match method {
                "workspace/configuration" => {
                    let count = msg["params"]["items"]
                        .as_array()
                        .map_or(0, |a| a.len());
                    Value::Array(vec![Value::Null; count])
                }
                _ => Value::Null,
            };
            let _ = write_rpc_message(
                stdin,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": result
                }),
            );
            return;
        }

        if method == "textDocument/publishDiagnostics" {
            if let Some(params) = msg.get("params") {
                if let Some(uri) = params.get("uri").and_then(|v| v.as_str()) {
                    if let Some(path) = uri_to_path(uri) {
                        let mut items = Vec::new();
                        if let Some(arr) = params.get("diagnostics").and_then(|v| v.as_array()) {
                            for d in arr {
                                let line = d["range"]["start"]["line"].as_u64().unwrap_or(0) as usize;
                                let col = d["range"]["start"]["character"].as_u64().unwrap_or(0) as usize;
                                let end_line = d["range"]["end"]["line"].as_u64().unwrap_or(line as u64) as usize;
                                let end_col = d["range"]["end"]["character"].as_u64().unwrap_or((col + 1) as u64) as usize;
                                let sev = match d["severity"].as_u64().unwrap_or(1) {
                                    1 => DiagSeverity::Error,
                                    2 => DiagSeverity::Warning,
                                    _ => DiagSeverity::Info,
                                };
                                let message = d["message"].as_str().unwrap_or("").to_string();
                                if !items
                                    .iter()
                                    .any(|x: &Diagnostic| x.line == line && x.col == col && x.message == message)
                                {
                                    items.push(Diagnostic {
                                        line,
                                        col,
                                        end_line,
                                        end_col,
                                        severity: sev,
                                        message,
                                    });
                                }
                                if let Some(rel_arr) =
                                    d.get("relatedInformation").and_then(|v| v.as_array())
                                {
                                    for rel in rel_arr {
                                        let rel_uri = rel["location"]["uri"].as_str().unwrap_or("");
                                        if uri_to_path(rel_uri).as_ref() == Some(&path) {
                                            let rline = rel["location"]["range"]["start"]["line"]
                                                .as_u64()
                                                .unwrap_or(0)
                                                as usize;
                                            let rcol = rel["location"]["range"]["start"]["character"]
                                                .as_u64()
                                                .unwrap_or(0)
                                                as usize;
                                            let rend_line = rel["location"]["range"]["end"]["line"]
                                                .as_u64()
                                                .unwrap_or(rline as u64)
                                                as usize;
                                            let rend_col = rel["location"]["range"]["end"]["character"]
                                                .as_u64()
                                                .unwrap_or((rcol + 1) as u64)
                                                as usize;
                                            let rmsg = rel["message"].as_str().unwrap_or("").to_string();
                                            if !rmsg.is_empty()
                                                && !items.iter().any(|x: &Diagnostic| {
                                                    x.line == rline && x.message == rmsg
                                                })
                                            {
                                                items.push(Diagnostic {
                                                    line: rline,
                                                    col: rcol,
                                                    end_line: rend_line,
                                                    end_col: rend_col,
                                                    severity: DiagSeverity::Info,
                                                    message: rmsg,
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        let _ = tx.send(LspEvent::Diagnostics { path, items });
                    }
                }
            }
        }
        return;
    }

    if let Some(id) = msg.get("id").and_then(|v| v.as_i64()) {
        if let Some(kind) = pending.remove(&id) {
            let result = msg.get("result");
            match kind {
                PendingKind::Hover => {
                    if let Some(text) = result.and_then(extract_hover_text) {
                        let _ = tx.send(LspEvent::Hover { text });
                    }
                }
                PendingKind::Definition => {
                    if let Some((path, line, col)) = result.and_then(extract_definition) {
                        let _ = tx.send(LspEvent::Definition { path, line, col });
                    }
                }
                PendingKind::Completion => {
                    if let Some(items) = result.map(extract_completions) {
                        if !items.is_empty() {
                            let _ = tx.send(LspEvent::Completions { items });
                        }
                    }
                }
                PendingKind::Formatting(path) => {
                    if let Some(edits) = result.map(extract_text_edits) {
                        if !edits.is_empty() {
                            let _ = tx.send(LspEvent::FormatEdits { path, edits });
                        }
                    }
                }
            }
        }
    }
}

fn extract_hover_text(val: &Value) -> Option<String> {
    let contents = val.get("contents")?;
    if let Some(s) = contents.as_str() {
        return Some(s.to_string());
    }
    if let Some(s) = contents.get("value").and_then(|v| v.as_str()) {
        return Some(s.to_string());
    }
    if let Some(arr) = contents.as_array() {
        let joined: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .map(String::from)
                    .or_else(|| item.get("value").and_then(|v| v.as_str()).map(String::from))
            })
            .collect();
        if !joined.is_empty() {
            return Some(joined.join("\n"));
        }
    }
    None
}

fn extract_definition(val: &Value) -> Option<(PathBuf, usize, usize)> {
    let loc = if let Some(arr) = val.as_array() {
        arr.first()?
    } else {
        val
    };
    let uri = loc
        .get("uri")
        .or_else(|| loc.get("targetUri"))
        .and_then(|v| v.as_str())?;
    let range = loc
        .get("range")
        .or_else(|| loc.get("targetSelectionRange"))
        .or_else(|| loc.get("targetRange"))?;
    let line = range["start"]["line"].as_u64()? as usize;
    let col = range["start"]["character"].as_u64()? as usize;
    Some((uri_to_path(uri)?, line, col))
}

fn extract_completions(val: &Value) -> Vec<CompletionItem> {
    let arr = val
        .get("items")
        .and_then(|v| v.as_array())
        .or_else(|| val.as_array());
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .take(50)
        .filter_map(|item| {
            let label = item.get("label")?.as_str()?.trim_start_matches('•').trim().to_string();
            let raw_insert = item
                .get("textEdit")
                .and_then(|te| te.get("newText"))
                .and_then(|v| v.as_str())
                .or_else(|| item.get("insertText").and_then(|v| v.as_str()))
                .unwrap_or(&label)
                .to_string();
            let is_snippet = item
                .get("insertTextFormat")
                .and_then(|v| v.as_u64())
                == Some(2);
            let detail = item
                .get("detail")
                .and_then(|v| v.as_str())
                .map(String::from);
            Some(CompletionItem {
                label,
                insert_text: raw_insert,
                is_snippet,
                detail,
            })
        })
        .collect()
}

fn extract_text_edits(val: &Value) -> Vec<TextEdit> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|e| {
            let r = e.get("range")?;
            Some(TextEdit {
                start_line: r["start"]["line"].as_u64()? as usize,
                start_col: r["start"]["character"].as_u64()? as usize,
                end_line: r["end"]["line"].as_u64()? as usize,
                end_col: r["end"]["character"].as_u64()? as usize,
                new_text: e.get("newText")?.as_str()?.to_string(),
            })
        })
        .collect()
}

pub fn path_to_uri(path: &Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    format!("file://{}", abs.to_string_lossy())
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let stripped = uri.strip_prefix("file://")?;
    Some(PathBuf::from(stripped.replace("%20", " ")))
}


pub fn lsp_group_for_lang(lang: &str) -> Option<&'static str> {
    match lang {
        "c" | "cpp" => Some("clangd"),
        "python" => Some("pyright"),
        "javascript" | "typescript" | "tsx" => Some("ts"),
        "json" | "html" | "css" => Some("vscode-langservers"),
        _ => None,
    }
}

pub fn langs_for_group(group: &str) -> &'static [&'static str] {
    match group {
        "clangd" => &["c", "cpp"],
        "pyright" => &["python"],
        "ts" => &["javascript", "typescript", "tsx"],
        "vscode-langservers" => &["json", "html", "css"],
        _ => &[],
    }
}

pub fn loom_lsp_cache_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("loom").join("lsp");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("loom")
        .join("lsp")
}

fn which_in_path(cmd: &str) -> Option<PathBuf> {
    let p = Path::new(cmd);
    if p.is_absolute() && p.is_file() {
        return Some(p.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(cmd);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_cached_clangd(cache_dir: &Path) -> Option<PathBuf> {
    let base = cache_dir.join("clangd");
    let direct = base.join("bin").join("clangd");
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(&base).ok()?;
    for entry in entries.flatten() {
        let cand = entry.path().join("bin").join("clangd");
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn resolve_lsp_binary(lang: &str, cfg: &LspServerConfig) -> Option<PathBuf> {
    // 1. User-installed binary on $PATH (same precedence as Zed's check_if_user_installed)
    if let Some(found) = which_in_path(&cfg.command) {
        return Some(found);
    }
    // 2. Loom-managed local cache (~/.local/share/loom/lsp/...)
    let cache = loom_lsp_cache_dir();
    match lang {
        "c" | "cpp" => find_cached_clangd(&cache),
        "python" => {
            let p = cache.join("pyright/node_modules/.bin/pyright-langserver");
            p.is_file().then_some(p)
        }
        "javascript" | "typescript" | "tsx" => {
            let p = cache.join("ts/node_modules/.bin/typescript-language-server");
            p.is_file().then_some(p)
        }
        "json" => {
            let p = cache.join("vscode-langservers/node_modules/.bin/vscode-json-language-server");
            p.is_file().then_some(p)
        }
        "html" => {
            let p = cache.join("vscode-langservers/node_modules/.bin/vscode-html-language-server");
            p.is_file().then_some(p)
        }
        "css" => {
            let p = cache.join("vscode-langservers/node_modules/.bin/vscode-css-language-server");
            p.is_file().then_some(p)
        }
        _ => None,
    }
}

fn auto_install_lsp_group(group: &str, cache_dir: &Path, tx: &Sender<LspEvent>) {
    let _ = tx.send(LspEvent::Status(format!(
        "LSP: downloading {} (one-time)...",
        group
    )));
    let res = match group {
        "clangd" => install_clangd_from_github(cache_dir),
        "pyright" => install_npm_lsp(&cache_dir.join("pyright"), &["pyright"]),
        "ts" => install_npm_lsp(
            &cache_dir.join("ts"),
            &["typescript-language-server", "typescript"],
        ),
        "vscode-langservers" => install_npm_lsp(
            &cache_dir.join("vscode-langservers"),
            &["vscode-langservers-extracted"],
        ),
        _ => Err("unsupported LSP group".into()),
    };
    match res {
        Ok(()) => {
            let _ = tx.send(LspEvent::ServerInstalled {
                group: group.to_string(),
            });
        }
        Err(err) => {
            let _ = tx.send(LspEvent::Status(format!(
                "LSP auto-install ({}) failed: {}",
                group, err
            )));
        }
    }
}

/// Mirrors Zed's `crates/languages/src/c.rs`: fetch latest `clangd/clangd` GitHub release
/// for Linux/macOS and extract `clangd-{linux|mac}-{tag}.zip` into `~/.local/share/loom/lsp/clangd/`.
fn install_clangd_from_github(cache_dir: &Path) -> Result<(), String> {
    let os_suffix = match std::env::consts::OS {
        "macos" => "mac",
        "linux" => "linux",
        other => return Err(format!("unsupported OS: {}", other)),
    };
    let meta_out = Command::new("curl")
        .args([
            "-fsSL",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: loom-editor",
            "https://api.github.com/repos/clangd/clangd/releases/latest",
        ])
        .output()
        .map_err(|e| format!("curl required for clangd download: {}", e))?;
    if !meta_out.status.success() {
        return Err("failed to query clangd GitHub release".into());
    }
    let release: Value =
        serde_json::from_slice(&meta_out.stdout).map_err(|e| format!("bad JSON: {}", e))?;
    let tag = release["tag_name"]
        .as_str()
        .ok_or("missing tag_name in clangd release")?;
    let want_name = format!("clangd-{}-{}.zip", os_suffix, tag);
    let url = release["assets"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|a| a["name"].as_str() == Some(want_name.as_str()))
                .and_then(|a| a["browser_download_url"].as_str())
        })
        .ok_or_else(|| format!("release asset {} not found", want_name))?;

    let target_dir = cache_dir.join("clangd");
    std::fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
    let zip_path = target_dir.join(&want_name);

    let dl = Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&zip_path)
        .arg(url)
        .status()
        .map_err(|e| format!("curl download failed: {}", e))?;
    if !dl.success() {
        return Err("failed downloading clangd archive".into());
    }

    let unzip = Command::new("unzip")
        .args(["-qo"])
        .arg(&zip_path)
        .arg("-d")
        .arg(&target_dir)
        .status()
        .map_err(|e| format!("unzip required to extract clangd: {}", e))?;
    let _ = std::fs::remove_file(&zip_path);
    if !unzip.success() {
        return Err("failed extracting clangd archive".into());
    }
    if find_cached_clangd(cache_dir).is_none() {
        return Err("clangd binary missing after extraction".into());
    }
    Ok(())
}

fn install_npm_lsp(prefix_dir: &Path, packages: &[&str]) -> Result<(), String> {
    std::fs::create_dir_all(prefix_dir).map_err(|e| e.to_string())?;
    let mut cmd = Command::new("npm");
    cmd.args(["install", "--no-audit", "--no-fund", "--silent", "--prefix"])
        .arg(prefix_dir)
        .args(packages)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let out = cmd
        .output()
        .map_err(|e| format!("npm required for JS/Python/Web LSP auto-install: {}", e))?;
    if !out.status.success() {
        return Err("npm install exited with error".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippet_expands_vector_template_cursor() {
        let (text, off) = expand_snippet("vector<${1:typename Tp}>");
        assert_eq!(text, "vector<>");
        assert_eq!(off, 7);

        let (text2, off2) = expand_snippet("push_back($1)$0");
        assert_eq!(text2, "push_back()");
        assert_eq!(off2, 10);
    }
}
