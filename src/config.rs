use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: String,
    pub tab_size: usize,
    pub insert_spaces: bool,
    pub soft_wrap: bool,
    pub show_line_numbers: bool,
    pub auto_indent: bool,
    #[serde(default = "default_true")]
    pub format_on_save: bool,
    pub sidebar_width: u16,
    pub terminal_height_pct: u16,
    pub large_file_threshold_mb: u64,
    pub recovery_interval_secs: u64,
    pub restore_session: bool,
    pub lsp: HashMap<String, LspServerConfig>,
    #[serde(default)]
    pub extra_lsp: HashMap<String, Vec<LspServerConfig>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        let mut lsp = HashMap::new();
        lsp.insert(
            "c".into(),
            LspServerConfig {
                command: "clangd".into(),
                args: vec![],
                enabled: true,
            },
        );
        lsp.insert(
            "cpp".into(),
            LspServerConfig {
                command: "clangd".into(),
                args: vec![],
                enabled: true,
            },
        );
        lsp.insert(
            "python".into(),
            LspServerConfig {
                command: "pyright-langserver".into(),
                args: vec!["--stdio".into()],
                enabled: true,
            },
        );
        lsp.insert(
            "javascript".into(),
            LspServerConfig {
                command: "typescript-language-server".into(),
                args: vec!["--stdio".into()],
                enabled: true,
            },
        );
        lsp.insert(
            "typescript".into(),
            LspServerConfig {
                command: "typescript-language-server".into(),
                args: vec!["--stdio".into()],
                enabled: true,
            },
        );
        lsp.insert(
            "tsx".into(),
            LspServerConfig {
                command: "typescript-language-server".into(),
                args: vec!["--stdio".into()],
                enabled: true,
            },
        );
        lsp.insert(
            "json".into(),
            LspServerConfig {
                command: "vscode-json-language-server".into(),
                args: vec!["--stdio".into()],
                enabled: true,
            },
        );
        lsp.insert(
            "html".into(),
            LspServerConfig {
                command: "vscode-html-language-server".into(),
                args: vec!["--stdio".into()],
                enabled: true,
            },
        );
        lsp.insert(
            "css".into(),
            LspServerConfig {
                command: "vscode-css-language-server".into(),
                args: vec!["--stdio".into()],
                enabled: true,
            },
        );

        Self {
            theme: "tokyo-night".into(),
            tab_size: 4,
            insert_spaces: true,
            soft_wrap: false,
            show_line_numbers: true,
            auto_indent: true,
            format_on_save: true,
            sidebar_width: 28,
            terminal_height_pct: 30,
            large_file_threshold_mb: 16,
            recovery_interval_secs: 5,
            restore_session: true,
            lsp,
            extra_lsp: HashMap::new(),
        }
    }
}

impl Config {
    pub fn config_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("loom").join("config.toml"))
    }

    pub fn data_dir() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("loom")
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let Ok(content) = fs::read_to_string(&path) else {
            return Self::default();
        };
        toml::from_str(&content).unwrap_or_default()
    }

    pub fn large_file_threshold_bytes(&self) -> u64 {
        self.large_file_threshold_mb.saturating_mul(1024 * 1024)
    }
}
