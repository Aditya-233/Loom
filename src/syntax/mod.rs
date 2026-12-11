pub mod edit_helpers;

use crate::theme::Theme;
use ratatui::style::Color;
use std::collections::HashMap;
use std::path::Path;
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

pub const HIGHLIGHT_NAMES: &[&str] = &[
    "attribute",
    "attribute.builtin",
    "attribute.jsx",
    "attribute.special",
    "boolean",
    "charset",
    "comment",
    "concept",
    "constant",
    "constant.builtin",
    "constant.macro",
    "constructor",
    "delimiter",
    "embedded",
    "escape",
    "function",
    "function.builtin",
    "function.call",
    "function.decorator",
    "function.decorator.call",
    "function.definition",
    "function.kwargs",
    "function.method",
    "function.method.call",
    "function.method.constructor",
    "function.special",
    "import",
    "keyframes",
    "keyword",
    "keyword.control",
    "keyword.declaration",
    "keyword.definition",
    "keyword.import",
    "keyword.operator",
    "keyword.operator.regex",
    "keyword.preproc",
    "label",
    "media",
    "module",
    "namespace",
    "number",
    "operator",
    "operator.spaceship",
    "preproc",
    "property",
    "property.json_key",
    "property.name",
    "punctuation",
    "punctuation.bracket",
    "punctuation.bracket.html",
    "punctuation.bracket.jsx",
    "punctuation.delimiter",
    "punctuation.delimiter.html",
    "punctuation.delimiter.jsx",
    "punctuation.special",
    "selector.class",
    "selector.id",
    "selector.pseudo",
    "string",
    "string.doc",
    "string.escape",
    "string.regex",
    "string.special",
    "string.special.key",
    "supports",
    "tag",
    "tag.component.jsx",
    "tag.doctype",
    "tag.error",
    "tag.jsx",
    "text.jsx",
    "type",
    "type.builtin",
    "type.class",
    "type.class.builtin",
    "type.class.call",
    "type.class.definition",
    "type.class.inheritance",
    "type.name",
    "type.unit",
    "variable",
    "variable.builtin",
    "variable.parameter",
    "variable.special",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LanguageId {
    C,
    Cpp,
    Python,
    JavaScript,
    TypeScript,
    Tsx,
    Json,
    Html,
    Css,
}

impl LanguageId {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "c" | "h" => Some(Self::C),
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Some(Self::Cpp),
            "py" | "pyi" | "pyw" => Some(Self::Python),
            "js" | "mjs" | "cjs" | "jsx" => Some(Self::JavaScript),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "json" | "jsonc" => Some(Self::Json),
            "html" | "htm" => Some(Self::Html),
            "css" => Some(Self::Css),
            _ => None,
        }
    }

    pub fn lsp_id(self) -> &'static str {
        match self {
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Python => "python",
            Self::JavaScript => "javascript",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::Json => "json",
            Self::Html => "html",
            Self::Css => "css",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::C => "C",
            Self::Cpp => "C++",
            Self::Python => "Python",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Tsx => "TSX",
            Self::Json => "JSON",
            Self::Html => "HTML",
            Self::Css => "CSS",
        }
    }

    pub fn comment_prefix(self) -> &'static str {
        match self {
            Self::Python => "#",
            Self::C
            | Self::Cpp
            | Self::JavaScript
            | Self::TypeScript
            | Self::Tsx
            | Self::Json => "//",
            Self::Css => "/*",
            Self::Html => "<!--",
        }
    }

    pub fn comment_suffix(self) -> &'static str {
        match self {
            Self::Css => " */",
            Self::Html => " -->",
            _ => "",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct HighlightSpan {
    pub start: usize,
    pub end: usize,
    pub token_idx: usize,
}

pub struct SyntaxEngine {
    highlighter: Highlighter,
    configs: HashMap<LanguageId, HighlightConfiguration>,
}

impl Default for SyntaxEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntaxEngine {
    pub fn new() -> Self {
        Self {
            highlighter: Highlighter::new(),
            configs: HashMap::new(),
        }
    }

    /// Highlight a byte slice (viewport window or whole small buffer).
    /// Returns byte-offset spans relative to `source`.
    pub fn highlight_slice(&mut self, lang: LanguageId, source: &[u8]) -> Vec<HighlightSpan> {
        if source.is_empty() || source.len() > 1024 * 1024 {
            return Vec::new();
        }
        if !self.configs.contains_key(&lang) {
            if let Some(mut cfg) = build_config(lang) {
                cfg.configure(HIGHLIGHT_NAMES);
                self.configs.insert(lang, cfg);
            }
        }
        let Some(cfg) = self.configs.get(&lang) else {
            return Vec::new();
        };
        let Ok(events) = self.highlighter.highlight(cfg, source, None, |_| None) else {
            return Vec::new();
        };

        let mut spans = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        for ev in events.flatten() {
            match ev {
                HighlightEvent::HighlightStart(h) => stack.push(h.0),
                HighlightEvent::HighlightEnd => {
                    stack.pop();
                }
                HighlightEvent::Source { start, end } => {
                    if let Some(&token_idx) = stack.last() {
                        if start < end {
                            spans.push(HighlightSpan {
                                start,
                                end,
                                token_idx,
                            });
                        }
                    }
                }
            }
        }
        spans
    }

    pub fn color_for_token(token_idx: usize, theme: &Theme) -> Color {
        match HIGHLIGHT_NAMES.get(token_idx).copied().unwrap_or("") {
            "keyword"
            | "keyword.control"
            | "keyword.declaration"
            | "keyword.definition"
            | "keyword.import"
            | "keyword.operator"
            | "keyword.preproc"
            | "preproc"
            | "charset"
            | "import"
            | "keyframes"
            | "media"
            | "supports"
            | "function.special"
            | "tag.doctype" => theme.syn_keyword,
            "string" | "string.doc" | "string.special" => theme.syn_string,
            "string.escape" | "escape" | "string.regex" | "keyword.operator.regex" => {
                theme.syn_variable_special
            }
            "string.special.key" | "property" | "property.json_key" | "property.name" => {
                theme.syn_property
            }
            "comment" => theme.syn_comment,
            "function"
            | "function.builtin"
            | "function.call"
            | "function.decorator"
            | "function.decorator.call"
            | "function.definition"
            | "function.method"
            | "function.method.call"
            | "function.method.constructor" => theme.syn_function,
            "type.builtin" | "type.class.builtin" | "type.unit" => theme.syn_type_builtin,
            "type"
            | "type.class"
            | "type.class.call"
            | "type.class.definition"
            | "type.class.inheritance"
            | "type.name"
            | "constructor"
            | "concept"
            | "namespace"
            | "module"
            | "tag.component.jsx" => theme.syn_type,
            "number" => theme.syn_number,
            "operator" | "operator.spaceship" => theme.syn_operator,
            "boolean" | "constant" | "constant.builtin" | "constant.macro" | "label" => {
                theme.syn_constant
            }
            "tag" | "tag.jsx" | "tag.error" | "selector.id" => theme.syn_tag,
            "attribute"
            | "attribute.builtin"
            | "attribute.jsx"
            | "attribute.special"
            | "selector.class"
            | "selector.pseudo" => theme.syn_attribute,
            "punctuation"
            | "punctuation.bracket"
            | "punctuation.bracket.html"
            | "punctuation.bracket.jsx"
            | "punctuation.delimiter"
            | "punctuation.delimiter.html"
            | "punctuation.delimiter.jsx"
            | "punctuation.special"
            | "delimiter" => theme.syn_punctuation,
            "variable.builtin" | "variable.special" => theme.syn_variable_special,
            "variable.parameter" | "function.kwargs" => theme.syn_parameter,
            _ => theme.fg,
        }
    }
}

fn try_config(
    lang: tree_sitter::Language,
    name: &str,
    zed_query: &str,
    fallback_query: &str,
) -> Option<HighlightConfiguration> {
    HighlightConfiguration::new(lang.clone(), name, zed_query, "", "")
        .or_else(|e| {
            #[cfg(test)]
            eprintln!("Zed query fallback for {}: {:?}", name, e);
            let _ = e;
            HighlightConfiguration::new(lang, name, fallback_query, "", "")
        })
        .ok()
}

fn build_config(lang: LanguageId) -> Option<HighlightConfiguration> {
    match lang {
        LanguageId::C => try_config(
            tree_sitter_c::LANGUAGE.into(),
            "c",
            include_str!("queries/c.scm"),
            tree_sitter_c::HIGHLIGHT_QUERY,
        ),
        LanguageId::Cpp => try_config(
            tree_sitter_cpp::LANGUAGE.into(),
            "cpp",
            include_str!("queries/cpp.scm"),
            &format!(
                "{}\n{}",
                tree_sitter_c::HIGHLIGHT_QUERY,
                tree_sitter_cpp::HIGHLIGHT_QUERY
            ),
        ),
        LanguageId::Python => try_config(
            tree_sitter_python::LANGUAGE.into(),
            "python",
            include_str!("queries/python.scm"),
            tree_sitter_python::HIGHLIGHTS_QUERY,
        ),
        LanguageId::JavaScript => try_config(
            tree_sitter_typescript::LANGUAGE_TSX.into(),
            "javascript",
            include_str!("queries/javascript.scm"),
            tree_sitter_javascript::HIGHLIGHT_QUERY,
        ),
        LanguageId::TypeScript => try_config(
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            "typescript",
            include_str!("queries/typescript.scm"),
            tree_sitter_typescript::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Tsx => try_config(
            tree_sitter_typescript::LANGUAGE_TSX.into(),
            "tsx",
            include_str!("queries/tsx.scm"),
            tree_sitter_typescript::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Json => try_config(
            tree_sitter_json::LANGUAGE.into(),
            "json",
            include_str!("queries/json.scm"),
            tree_sitter_json::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Html => try_config(
            tree_sitter_html::LANGUAGE.into(),
            "html",
            include_str!("queries/html.scm"),
            tree_sitter_html::HIGHLIGHTS_QUERY,
        ),
        LanguageId::Css => try_config(
            tree_sitter_css::LANGUAGE.into(),
            "css",
            include_str!("queries/css.scm"),
            tree_sitter_css::HIGHLIGHTS_QUERY,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_all_9_languages() {
        let mut engine = SyntaxEngine::new();
        let samples = [
            (LanguageId::C, "int main() { return 0; }"),
            (
                LanguageId::Cpp,
                "#include <bits/stdc++.h>\nusing namespace std;\nvoid solve() { int n = 0; for (int i = 0; i < n; ++i) {} }",
            ),
            (LanguageId::Python, "def hello(x):\n    return x + 1\n"),
            (LanguageId::JavaScript, "const x = (a) => a + 1;"),
            (LanguageId::TypeScript, "const greet = (name: string): number => 42;"),
            (LanguageId::Tsx, "export const App = () => <div className=\"x\">hi</div>;"),
            (LanguageId::Json, r#"{"key": [1, true, "val"]}"#),
            (LanguageId::Html, "<div class=\"a\">hello</div>"),
            (LanguageId::Css, "body { color: #fff; margin: 0; }"),
        ];
        for (lang, code) in samples {
            let spans = engine.highlight_slice(lang, code.as_bytes());
            assert!(!spans.is_empty(), "expected highlights for {:?}", lang);
            if lang == LanguageId::Cpp {
                assert!(
                    spans.len() >= 10,
                    "expected full C+C++ highlights (got {} spans)",
                    spans.len()
                );
            }
        }
    }
}
