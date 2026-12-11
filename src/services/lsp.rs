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
    pub kind: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticToken {
    pub line: usize,
    pub col: usize,
    pub len: usize,
    pub token_type: String,
}

/// Expand an LSP snippet string (e.g. `vector<${1:Tp}>` or `min_element(${1:first}, ${2:last})`)
/// into `(expanded_text, cursor_byte_offset_within_expanded)`.
/// Placeholders are cleared AND comma separators between empty placeholders are collapsed,
/// so `min_element(${1:a}, ${2:b}, ${3:c})` becomes `min_element()` with cursor at `min_element(|)`.
pub fn expand_snippet(raw: &str) -> (String, usize) {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut first_tabstop: Option<usize> = None;
    let mut final_tabstop: Option<usize> = None;
    let mut last_was_placeholder = false;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if matches!(next, b'$' | b'}' | b'\\') {
                out.push(next as char);
                last_was_placeholder = false;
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
                last_was_placeholder = true;
                i = j;
                continue;
            } else if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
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
                last_was_placeholder = true;
                i = j;
                continue;
            }
        }

        // Collapse `, ` separators between stripped placeholders so `fun(${1:a}, ${2:b})` -> `fun()`
        if last_was_placeholder && bytes[i] == b',' {
            let mut k = i + 1;
            while k < bytes.len() && matches!(bytes[k], b' ' | b'\t') {
                k += 1;
            }
            if k < bytes.len() && matches!(bytes[k], b'$' | b')' | b'>' | b']') {
                i = k;
                continue;
            }
        }

        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        if !ch.is_ascii_whitespace() {
            last_was_placeholder = false;
        }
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
        server: String,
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
    SemanticTokens {
        path: PathBuf,
        tokens: Vec<SemanticToken>,
    },
    ServerInstalled {
        group: String,
    },
    Status(String),
}

#[derive(Debug, Clone)]
enum PendingKind {
    Initialize,
    Hover,
    Definition,
    Completion,
    Formatting(PathBuf),
    SemanticTokens(PathBuf),
}

struct LspServer {
    name: String,
    _child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: i64,
    pending_tx: Sender<(i64, PendingKind)>,
    opened_docs: HashMap<PathBuf, i64>,
    semantic_legend: Arc<Mutex<Vec<String>>>,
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
        let semantic_legend = Arc::new(Mutex::new(Vec::<String>::new()));
        let legend_for_reader = Arc::clone(&semantic_legend);
        let server_name = cfg.command.clone();
        let server_name_for_reader = server_name.clone();
        let python_venv = if server_name == "pyright-langserver" {
            detect_python_venv(root).map(|p| p.to_string_lossy().to_string())
        } else {
            None
        };
        let python_venv_for_reader = python_venv.clone();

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
                handle_incoming_rpc(
                    msg,
                    &server_name_for_reader,
                    &mut pending,
                    &event_tx,
                    &stdin_for_reader,
                    &legend_for_reader,
                    python_venv_for_reader.as_deref(),
                );
            }
        });

        let mut server = Self {
            name: server_name,
            _child: child,
            stdin,
            next_id: 1,
            pending_tx,
            opened_docs: HashMap::new(),
            semantic_legend,
        };

        let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let root_uri = path_to_uri(&canonical_root);
        let root_name = canonical_root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "workspace".into());
        let init_id = server.alloc_id();
        let _ = server.pending_tx.send((init_id, PendingKind::Initialize));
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
                "initializationOptions": {
                    "provideFormatter": true
                },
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
                        "hover": { "contentFormat": ["markdown", "plaintext"] },
                        "definition": {},
                        "formatting": {},
                        "publishDiagnostics": {
                            "relatedInformation": true
                        },
                        "semanticTokens": {
                            "dynamicRegistration": false,
                            "requests": {
                                "range": false,
                                "full": { "delta": false }
                            },
                            "tokenTypes": [
                                "namespace", "type", "class", "enum", "interface", "struct",
                                "typeParameter", "parameter", "variable", "property", "enumMember",
                                "event", "function", "method", "macro", "keyword", "modifier",
                                "comment", "string", "number", "regexp", "operator", "decorator"
                            ],
                            "tokenModifiers": [
                                "declaration", "definition", "readonly", "static", "deprecated",
                                "abstract", "async", "modification", "documentation", "defaultLibrary"
                            ],
                            "formats": ["relative"],
                            "overlappingTokenSupport": false,
                            "multilineTokenSupport": false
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
        if let Some(ref py_path) = python_venv {
            let _ = server.send_raw(&json!({
                "jsonrpc": "2.0",
                "method": "workspace/didChangeConfiguration",
                "params": {
                    "settings": {
                        "python": {
                            "pythonPath": py_path
                        }
                    }
                }
            }));
        }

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

    fn supports_semantic_tokens(&self) -> bool {
        self.semantic_legend
            .lock()
            .map(|g| !g.is_empty())
            .unwrap_or(false)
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

/// Manages one or more lightweight stdio LSP servers per language ID (Zed-style multi-server).
pub struct LspManager {
    configs: HashMap<String, Vec<LspServerConfig>>,
    root: PathBuf,
    servers: HashMap<String, Vec<LspServer>>,
    failed_servers: HashSet<String>,
    installing_groups: HashSet<String>,
    event_tx: Sender<LspEvent>,
    pub event_rx: Receiver<LspEvent>,
}

impl LspManager {
    pub fn new(
        primary_configs: HashMap<String, LspServerConfig>,
        extra_configs: HashMap<String, Vec<LspServerConfig>>,
        root: PathBuf,
    ) -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        let mut configs: HashMap<String, Vec<LspServerConfig>> = HashMap::new();
        for (lang, cfg) in primary_configs {
            let mut list = vec![cfg];
            // Add Zed-style companion servers per language (only active if installed or auto-installable)
            for companion in default_companion_servers(&lang) {
                if !list.iter().any(|c| c.command == companion.command) {
                    list.push(companion);
                }
            }
            if let Some(extras) = extra_configs.get(&lang) {
                for ex in extras {
                    if !list.iter().any(|c| c.command == ex.command) {
                        list.push(ex.clone());
                    }
                }
            }
            configs.insert(lang, list);
        }
        Self {
            configs,
            root,
            servers: HashMap::new(),
            failed_servers: HashSet::new(),
            installing_groups: HashSet::new(),
            event_tx,
            event_rx,
        }
    }

    pub fn has_server(&self, lang: &str) -> bool {
        self.servers.get(lang).map_or(false, |v| !v.is_empty())
    }

    pub fn mark_installed(&mut self, group: &str) {
        self.installing_groups.remove(group);
        for lang in langs_for_group(group) {
            if let Some(cfgs) = self.configs.get(*lang) {
                for cfg in cfgs {
                    self.failed_servers.remove(&format!("{}:{}", lang, cfg.command));
                }
            }
        }
    }

    fn ensure_servers(&mut self, lang: &str) -> Option<&mut Vec<LspServer>> {
        let cfgs = self.configs.get(lang)?.clone();
        let entry = self.servers.entry(lang.to_string()).or_default();

        for (idx, cfg) in cfgs.iter().enumerate() {
            if !cfg.enabled {
                continue;
            }
            if entry.iter().any(|s| s.name == cfg.command) {
                continue;
            }
            let fail_key = format!("{}:{}", lang, cfg.command);
            if self.failed_servers.contains(&fail_key) {
                continue;
            }

            let Some(bin_path) = resolve_lsp_binary(&cfg.command) else {
                // Only auto-install primary servers or known npm companion servers (eslint)
                let is_primary = idx == 0;
                if let Some(group) = lsp_group_for_command(&cfg.command) {
                    if is_primary
                        || cfg.command == "vscode-eslint-language-server"
                        || cfg.command == "ruff"
                    {
                        if self.installing_groups.insert(group.to_string()) {
                            let tx = self.event_tx.clone();
                            let group_owned = group.to_string();
                            let cache_dir = loom_lsp_cache_dir();
                            thread::spawn(move || {
                                auto_install_lsp_group(&group_owned, &cache_dir, &tx);
                            });
                        }
                    } else {
                        self.failed_servers.insert(fail_key);
                    }
                } else {
                    self.failed_servers.insert(fail_key);
                }
                continue;
            };

            match LspServer::spawn(&bin_path, cfg, &self.root, self.event_tx.clone()) {
                Ok(srv) => {
                    entry.push(srv);
                }
                Err(_) => {
                    self.failed_servers.insert(fail_key);
                }
            }
        }

        if entry.is_empty() {
            return None;
        }
        let names: Vec<&str> = entry.iter().map(|s| s.name.as_str()).collect();
        if names.len() == 1 && entry[0].opened_docs.is_empty() {
            let _ = self
                .event_tx
                .send(LspEvent::Status(format!("LSP: {} ready", names[0])));
        } else if names.len() > 1 && entry.iter().any(|s| s.opened_docs.is_empty()) {
            let _ = self
                .event_tx
                .send(LspEvent::Status(format!("LSP: {} ready", names.join(" + "))));
        }
        Some(entry)
    }

    pub fn did_open(&mut self, lang: &str, path: &Path, text: &str) {
        let Some(srvs) = self.ensure_servers(lang) else {
            return;
        };
        let uri = path_to_uri(path);
        for srv in srvs.iter_mut() {
            if srv.opened_docs.contains_key(path) {
                continue;
            }
            srv.opened_docs.insert(path.to_path_buf(), 1);
            let _ = srv.send_raw(&json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": uri,
                        "languageId": lang,
                        "version": 1,
                        "text": text
                    }
                }
            }));
        }
    }

    pub fn did_change(&mut self, lang: &str, path: &Path, full_text: &str) {
        let Some(srvs) = self.servers.get_mut(lang) else {
            return;
        };
        let uri = path_to_uri(path);
        for srv in srvs.iter_mut() {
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
                    "textDocument": { "uri": uri, "version": version },
                    "contentChanges": [{ "text": full_text }]
                }
            }));
        }
    }

    pub fn did_save(&mut self, lang: &str, path: &Path) {
        let Some(srvs) = self.servers.get_mut(lang) else {
            return;
        };
        let uri = path_to_uri(path);
        for srv in srvs.iter_mut() {
            let _ = srv.send_raw(&json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didSave",
                "params": {
                    "textDocument": { "uri": uri }
                }
            }));
        }
    }

    pub fn request_hover(&mut self, lang: &str, path: &Path, line: usize, col: usize) {
        let Some(srvs) = self.ensure_servers(lang) else {
            return;
        };
        let uri = path_to_uri(path);
        for srv in srvs.iter_mut() {
            let id = srv.alloc_id();
            let _ = srv.pending_tx.send((id, PendingKind::Hover));
            let _ = srv.send_raw(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "textDocument/hover",
                "params": {
                    "textDocument": { "uri": uri },
                    "position": { "line": line, "character": col }
                }
            }));
        }
    }

    pub fn request_definition(&mut self, lang: &str, path: &Path, line: usize, col: usize) {
        let Some(srvs) = self.ensure_servers(lang) else {
            return;
        };
        let uri = path_to_uri(path);
        for srv in srvs.iter_mut() {
            let id = srv.alloc_id();
            let _ = srv.pending_tx.send((id, PendingKind::Definition));
            let _ = srv.send_raw(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "textDocument/definition",
                "params": {
                    "textDocument": { "uri": uri },
                    "position": { "line": line, "character": col }
                }
            }));
        }
    }

    pub fn request_completion(&mut self, lang: &str, path: &Path, line: usize, col: usize) {
        let Some(srvs) = self.ensure_servers(lang) else {
            return;
        };
        let uri = path_to_uri(path);
        // Primary server provides completions first (avoids duplicate spam from linters like ruff/eslint)
        if let Some(srv) = srvs.first_mut() {
            let id = srv.alloc_id();
            let _ = srv.pending_tx.send((id, PendingKind::Completion));
            let _ = srv.send_raw(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "textDocument/completion",
                "params": {
                    "textDocument": { "uri": uri },
                    "position": { "line": line, "character": col }
                }
            }));
        }
    }

    pub fn request_formatting(
        &mut self,
        lang: &str,
        path: &Path,
        tab_size: usize,
        insert_spaces: bool,
    ) {
        let Some(srvs) = self.ensure_servers(lang) else {
            return;
        };
        let uri = path_to_uri(path);
        // Prefer formatter companion (e.g. ruff for Python) if present, else primary server
        let target_idx = srvs
            .iter()
            .position(|s| s.name == "ruff")
            .unwrap_or(0);
        if let Some(srv) = srvs.get_mut(target_idx) {
            let id = srv.alloc_id();
            let _ = srv
                .pending_tx
                .send((id, PendingKind::Formatting(path.to_path_buf())));
            let _ = srv.send_raw(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "textDocument/formatting",
                "params": {
                    "textDocument": { "uri": uri },
                    "options": {
                        "tabSize": tab_size,
                        "insertSpaces": insert_spaces
                    }
                }
            }));
        }
    }

    pub fn request_semantic_tokens(&mut self, lang: &str, path: &Path) {
        let Some(srvs) = self.servers.get_mut(lang) else {
            return;
        };
        let uri = path_to_uri(path);
        for srv in srvs.iter_mut() {
            if !srv.supports_semantic_tokens() {
                continue;
            }
            let id = srv.alloc_id();
            let _ = srv
                .pending_tx
                .send((id, PendingKind::SemanticTokens(path.to_path_buf())));
            let _ = srv.send_raw(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "textDocument/semanticTokens/full",
                "params": {
                    "textDocument": { "uri": uri }
                }
            }));
            break;
        }
    }
}

fn default_companion_servers(lang: &str) -> Vec<LspServerConfig> {
    match lang {
        "python" => vec![LspServerConfig {
            command: "ruff".into(),
            args: vec!["server".into()],
            enabled: true,
        }],
        "javascript" | "typescript" | "tsx" => vec![
            LspServerConfig {
                command: "vscode-eslint-language-server".into(),
                args: vec!["--stdio".into()],
                enabled: true,
            },
            LspServerConfig {
                command: "tailwindcss-language-server".into(),
                args: vec!["--stdio".into()],
                enabled: true,
            },
        ],
        "html" | "css" => vec![LspServerConfig {
            command: "tailwindcss-language-server".into(),
            args: vec!["--stdio".into()],
            enabled: true,
        }],
        _ => Vec::new(),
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
        if let Some(rest) = line.strip_prefix("Content-Length:") {
            content_len = rest.trim().parse::<usize>().ok();
        }
    }
    let len = content_len?;
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn handle_incoming_rpc(
    msg: Value,
    server_name: &str,
    pending: &mut HashMap<i64, PendingKind>,
    tx: &Sender<LspEvent>,
    stdin: &Arc<Mutex<ChildStdin>>,
    semantic_legend: &Arc<Mutex<Vec<String>>>,
    python_venv: Option<&str>,
) {
    // Handle server-initiated requests (both "id" and "method" present)
    if let (Some(req_id), Some(method)) = (msg.get("id"), msg.get("method").and_then(|v| v.as_str()))
    {
        match method {
            "workspace/configuration" => {
                let items = msg
                    .pointer("/params/items")
                    .and_then(|v| v.as_array());
                let results: Vec<Value> = if let Some(arr) = items {
                    arr.iter()
                        .map(|it| {
                            let section = it.get("section").and_then(|v| v.as_str()).unwrap_or("");
                            if server_name == "pyright-langserver" {
                                let analysis = json!({ "useLibraryCodeForTypes": true });
                                if section == "python" {
                                    if let Some(py) = python_venv {
                                        return json!({ "pythonPath": py, "analysis": analysis });
                                    }
                                    return json!({ "analysis": analysis });
                                } else if section == "python.analysis" {
                                    return analysis;
                                } else if section.is_empty() {
                                    if let Some(py) = python_venv {
                                        return json!({ "python": { "pythonPath": py, "analysis": analysis } });
                                    }
                                    return json!({ "python": { "analysis": analysis } });
                                }
                            }
                            json!({})
                        })
                        .collect()
                } else {
                    vec![json!({})]
                };
                let _ = write_rpc_message(
                    stdin,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": results
                    }),
                );
            }
            "client/registerCapability"
            | "client/unregisterCapability"
            | "window/workDoneProgress/create"
            | "workspace/semanticTokens/refresh" => {
                let _ = write_rpc_message(
                    stdin,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": Value::Null
                    }),
                );
            }
            _ => {
                let _ = write_rpc_message(
                    stdin,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": Value::Null
                    }),
                );
            }
        }
        return;
    }

    if let Some(method) = msg.get("method").and_then(|v| v.as_str()) {
        if method == "textDocument/publishDiagnostics" {
            if let Some(params) = msg.get("params") {
                if let Some(uri) = params.get("uri").and_then(|v| v.as_str()) {
                    if let Some(path) = uri_to_path(uri) {
                        let mut items = Vec::new();
                        if let Some(arr) = params.get("diagnostics").and_then(|v| v.as_array()) {
                            for d in arr {
                                let range = &d["range"];
                                let line = range["start"]["line"].as_u64().unwrap_or(0) as usize;
                                let col =
                                    range["start"]["character"].as_u64().unwrap_or(0) as usize;
                                let end_line =
                                    range["end"]["line"].as_u64().unwrap_or(line as u64) as usize;
                                let end_col =
                                    range["end"]["character"].as_u64().unwrap_or(col as u64)
                                        as usize;
                                let sev = match d["severity"].as_u64().unwrap_or(1) {
                                    1 => DiagSeverity::Error,
                                    2 => DiagSeverity::Warning,
                                    _ => DiagSeverity::Info,
                                };
                                let message =
                                    d["message"].as_str().unwrap_or("").to_string();
                                items.push(Diagnostic {
                                    line,
                                    col,
                                    end_line,
                                    end_col,
                                    severity: sev,
                                    message,
                                });
                                if let Some(rel_arr) =
                                    d.get("relatedInformation").and_then(|v| v.as_array())
                                {
                                    for rel in rel_arr {
                                        let rel_uri = rel
                                            .pointer("/location/uri")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("");
                                        if uri_to_path(rel_uri).as_ref() == Some(&path) {
                                            let rr = &rel["location"]["range"];
                                            let rline =
                                                rr["start"]["line"].as_u64().unwrap_or(0) as usize;
                                            let rcol = rr["start"]["character"]
                                                .as_u64()
                                                .unwrap_or(0)
                                                as usize;
                                            let rend_line = rr["end"]["line"]
                                                .as_u64()
                                                .unwrap_or(rline as u64)
                                                as usize;
                                            let rend_col = rr["end"]["character"]
                                                .as_u64()
                                                .unwrap_or(rcol as u64)
                                                as usize;
                                            let rmsg = rel["message"]
                                                .as_str()
                                                .unwrap_or("")
                                                .to_string();
                                            if !rmsg.is_empty() {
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
                        let _ = tx.send(LspEvent::Diagnostics {
                            server: server_name.to_string(),
                            path,
                            items,
                        });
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
                PendingKind::Initialize => {
                    if let Some(types) = result
                        .and_then(|r| r.pointer("/capabilities/semanticTokensProvider/legend/tokenTypes"))
                        .and_then(|v| v.as_array())
                    {
                        let legend: Vec<String> = types
                            .iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect();
                        if let Ok(mut guard) = semantic_legend.lock() {
                            *guard = legend;
                        }
                    }
                }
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
                    let edits = result.map(extract_text_edits).unwrap_or_default();
                    let _ = tx.send(LspEvent::FormatEdits { path, edits });
                }
                PendingKind::SemanticTokens(path) => {
                    if let Some(data) = result
                        .and_then(|r| r.get("data"))
                        .and_then(|v| v.as_array())
                    {
                        let nums: Vec<u32> = data
                            .iter()
                            .filter_map(|v| v.as_u64().map(|n| n as u32))
                            .collect();
                        let legend = semantic_legend
                            .lock()
                            .map(|g| g.clone())
                            .unwrap_or_default();
                        let tokens = decode_semantic_tokens(&nums, &legend);
                        let _ = tx.send(LspEvent::SemanticTokens { path, tokens });
                    }
                }
            }
        }
    }
}

pub fn decode_semantic_tokens(data: &[u32], legend: &[String]) -> Vec<SemanticToken> {
    let mut out = Vec::with_capacity(data.len() / 5);
    let mut line = 0usize;
    let mut col = 0usize;
    for chunk in data.chunks_exact(5) {
        let delta_line = chunk[0] as usize;
        let delta_col = chunk[1] as usize;
        let len = chunk[2] as usize;
        let type_idx = chunk[3] as usize;
        if delta_line > 0 {
            line += delta_line;
            col = delta_col;
        } else {
            col += delta_col;
        }
        if len > 0 {
            if let Some(tname) = legend.get(type_idx) {
                out.push(SemanticToken {
                    line,
                    col,
                    len,
                    token_type: tname.clone(),
                });
            }
        }
    }
    out
}

fn extract_hover_text(val: &Value) -> Option<String> {
    let contents = val.get("contents")?;
    if let Some(s) = contents.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(s) = contents.get("value").and_then(|v| v.as_str()) {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(arr) = contents.as_array() {
        let joined: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .map(String::from)
                    .or_else(|| item.get("value").and_then(|v| v.as_str()).map(String::from))
            })
            .filter(|s| !s.trim().is_empty())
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
            let label = item
                .get("label")?
                .as_str()?
                .trim_start_matches('•')
                .trim()
                .to_string();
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
            let kind = item.get("kind").and_then(|v| v.as_u64());
            Some(CompletionItem {
                label,
                insert_text: raw_insert,
                is_snippet,
                detail,
                kind,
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

pub fn lsp_group_for_command(cmd: &str) -> Option<&'static str> {
    match cmd {
        "clangd" => Some("clangd"),
        "pyright-langserver" => Some("pyright"),
        "ruff" => Some("ruff"),
        "typescript-language-server" => Some("ts"),
        "vscode-json-language-server"
        | "vscode-html-language-server"
        | "vscode-css-language-server"
        | "vscode-eslint-language-server" => Some("vscode-langservers"),
        _ => None,
    }
}

pub fn langs_for_group(group: &str) -> &'static [&'static str] {
    match group {
        "clangd" => &["c", "cpp"],
        "pyright" => &["python"],
        "ruff" => &["python"],
        "ts" => &["javascript", "typescript", "tsx"],
        "vscode-langservers" => &["json", "html", "css", "javascript", "typescript", "tsx"],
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

fn resolve_lsp_binary(cmd: &str) -> Option<PathBuf> {
    if let Some(found) = which_in_path(cmd) {
        return Some(found);
    }
    let cache = loom_lsp_cache_dir();
    match cmd {
        "clangd" => find_cached_clangd(&cache),
        "pyright-langserver" => {
            let p = cache.join("pyright/node_modules/.bin/pyright-langserver");
            p.is_file().then_some(p)
        }
        "ruff" => find_cached_ruff(&cache),
        "typescript-language-server" => {
            let p = cache.join("ts/node_modules/.bin/typescript-language-server");
            p.is_file().then_some(p)
        }
        "vscode-json-language-server"
        | "vscode-html-language-server"
        | "vscode-css-language-server"
        | "vscode-eslint-language-server" => {
            let p = cache
                .join("vscode-langservers/node_modules/.bin")
                .join(cmd);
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
        "ruff" => install_ruff_from_github(cache_dir),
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

/// Auto-detect a Python virtual environment (`.venv`, `venv`, `.env`, or `$VIRTUAL_ENV`)
/// walking upward from the workspace root so `pyright-langserver` resolves installed packages.
pub fn detect_python_venv(root: &Path) -> Option<PathBuf> {
    if let Ok(venv) = std::env::var("VIRTUAL_ENV") {
        if !venv.is_empty() {
            for bin in ["bin/python", "bin/python3"] {
                let cand = PathBuf::from(&venv).join(bin);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    let mut cur = Some(std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()));
    while let Some(dir) = cur {
        for name in [".venv", "venv", ".env"] {
            for bin in ["bin/python", "bin/python3"] {
                let cand = dir.join(name).join(bin);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        cur = dir.parent().map(|p| p.to_path_buf());
    }
    None
}

fn find_cached_ruff(cache_dir: &Path) -> Option<PathBuf> {
    let base = cache_dir.join("ruff");
    let direct = base.join("ruff");
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(&base).ok()?;
    for entry in entries.flatten() {
        let cand = entry.path().join("ruff");
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Auto-install `ruff` from `astral-sh/ruff` GitHub releases into `~/.local/share/loom/lsp/ruff/`.
fn install_ruff_from_github(cache_dir: &Path) -> Result<(), String> {
    let target_triple = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        (os, arch) => return Err(format!("unsupported platform {}-{}", os, arch)),
    };
    let meta_out = Command::new("curl")
        .args([
            "-fsSL",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: loom-editor",
            "https://api.github.com/repos/astral-sh/ruff/releases/latest",
        ])
        .output()
        .map_err(|e| format!("curl required for ruff download: {}", e))?;
    if !meta_out.status.success() {
        return Err("failed to query ruff GitHub release".into());
    }
    let release: Value =
        serde_json::from_slice(&meta_out.stdout).map_err(|e| format!("bad JSON: {}", e))?;
    let want_name = format!("ruff-{}.tar.gz", target_triple);
    let url = release["assets"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|a| a["name"].as_str() == Some(want_name.as_str()))
                .and_then(|a| a["browser_download_url"].as_str())
        })
        .ok_or_else(|| format!("release asset {} not found", want_name))?;

    let target_dir = cache_dir.join("ruff");
    std::fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
    let tar_path = target_dir.join(&want_name);

    let dl = Command::new("curl")
        .args(["-fsSL", "-o"])
        .arg(&tar_path)
        .arg(url)
        .status()
        .map_err(|e| format!("curl download failed: {}", e))?;
    if !dl.success() {
        return Err("failed downloading ruff archive".into());
    }

    let untar = Command::new("tar")
        .args(["-xzf"])
        .arg(&tar_path)
        .args(["-C"])
        .arg(&target_dir)
        .status()
        .map_err(|e| format!("tar required to extract ruff: {}", e))?;
    let _ = std::fs::remove_file(&tar_path);
    if !untar.success() {
        return Err("failed extracting ruff archive".into());
    }
    if find_cached_ruff(cache_dir).is_none() {
        return Err("ruff binary missing after extraction".into());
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

        // Multi-argument function snippet must collapse `, , ` into `()`
        let (text3, off3) = expand_snippet("min_element(${1:first}, ${2:last}, ${3:comp})");
        assert_eq!(text3, "min_element()");
        assert_eq!(off3, 12);

        let (text4, off4) = expand_snippet("vector<${1:typename Tp}, ${2:typename Alloc}>");
        assert_eq!(text4, "vector<>");
        assert_eq!(off4, 7);
    }

    #[test]
    fn decodes_lsp_semantic_tokens_deltas() {
        let legend = vec!["variable".into(), "function".into(), "type".into()];
        let data = vec![
            5, 2, 6, 2, 0, // line 5, col 2, len 6, type
            0, 12, 1, 0, 0, // line 5, col 14, len 1, variable
            2, 4, 5, 1, 0, // line 7, col 4, len 5, function
        ];
        let toks = decode_semantic_tokens(&data, &legend);
        assert_eq!(toks.len(), 3);
        assert_eq!(toks[0], SemanticToken { line: 5, col: 2, len: 6, token_type: "type".into() });
        assert_eq!(toks[1], SemanticToken { line: 5, col: 14, len: 1, token_type: "variable".into() });
        assert_eq!(toks[2], SemanticToken { line: 7, col: 4, len: 5, token_type: "function".into() });
    }

    #[test]
    fn detects_dot_venv_in_parent_directory() {
        let base = std::env::temp_dir().join("loom_test_venv_detect");
        let _ = std::fs::remove_dir_all(&base);
        let sub = base.join("nested/sub");
        let bin = base.join(".venv/bin");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let py = bin.join("python");
        std::fs::write(&py, "#!/bin/sh\n").unwrap();
        let found = detect_python_venv(&sub);
        assert!(found.is_some());
        assert!(found.unwrap().ends_with(".venv/bin/python"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
