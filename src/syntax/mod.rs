pub mod edit_helpers;

use crate::theme::Theme;
use ratatui::style::Color;
use std::collections::HashMap;
use std::path::Path;
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

pub const HIGHLIGHT_NAMES: &[&str] = &[
    "attribute",
    "charset",
    "comment",
    "constant",
    "constant.builtin",
    "constructor",
    "delimiter",
    "embedded",
    "escape",
    "function",
    "function.builtin",
    "function.method",
    "function.special",
    "import",
    "keyframes",
    "keyword",
    "label",
    "media",
    "namespace",
    "number",
    "operator",
    "property",
    "punctuation",
    "punctuation.bracket",
    "punctuation.delimiter",
    "punctuation.special",
    "string",
    "string.special",
    "string.special.key",
    "supports",
    "tag",
    "tag.error",
    "type",
    "type.builtin",
    "variable",
    "variable.builtin",
    "variable.parameter",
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
            "keyword" | "charset" | "import" | "keyframes" | "media" | "namespace" | "supports"
            | "function.special" => theme.syn_keyword,
            "string" | "string.special" | "escape" => theme.syn_string,
            "string.special.key" | "property" => theme.syn_property,
            "comment" => theme.syn_comment,
            "function" | "function.builtin" | "function.method" => theme.syn_function,
            "type" | "type.builtin" | "constructor" => theme.syn_type,
            "number" => theme.syn_number,
            "operator" => theme.syn_operator,
            "constant" | "constant.builtin" | "label" => theme.syn_constant,
            "tag" | "tag.error" => theme.syn_tag,
            "attribute" => theme.syn_attribute,
            "punctuation" | "punctuation.bracket" | "punctuation.delimiter"
            | "punctuation.special" | "delimiter" => theme.syn_punctuation,
            "variable.builtin" => theme.syn_constant,
            _ => theme.fg,
        }
    }
}

fn build_config(lang: LanguageId) -> Option<HighlightConfiguration> {
    match lang {
        LanguageId::C => {
            const C_EXTRA_QUERY: &str = r##"
                (primitive_type) @type.builtin
                (sized_type_specifier) @type.builtin
                (type_identifier) @type
                (system_lib_string) @string
                (char_literal) @string
                (number_literal) @number
                (true) @constant.builtin
                (false) @constant.builtin
                (null) @constant.builtin
                (call_expression function: (identifier) @function)
                (call_expression function: (field_expression field: (field_identifier) @function.method))
                ["#include" "#define" "#ifdef" "#ifndef" "#endif" "#if" "#else" "#elif"] @keyword
                ["(" ")" "[" "]" "{" "}"] @punctuation.bracket
                ["," ";" "." "->"] @punctuation.delimiter
                ["+" "-" "*" "/" "%" "=" "+=" "-=" "*=" "/=" "|=" "&=" "^=" "==" "!=" "<" ">" "<=" ">=" "&&" "||" "!" "&" "|" "^" "~" "<<" ">>" "++" "--" "?" ":"] @operator
            "##;
            let query = format!("{}\n{}", tree_sitter_c::HIGHLIGHT_QUERY, C_EXTRA_QUERY);
            HighlightConfiguration::new(tree_sitter_c::LANGUAGE.into(), "c", &query, "", "").ok()
        }
        LanguageId::Cpp => {
            // tree-sitter-cpp's HIGHLIGHT_QUERY is a delta on top of tree-sitter-c;
            // add extra captures for brackets, operators, namespaces, and directives to match VS Code / Zed.
            const CPP_EXTRA_QUERY: &str = r##"
                (primitive_type) @type.builtin
                (sized_type_specifier) @type.builtin
                (type_identifier) @type
                (namespace_identifier) @type
                (system_lib_string) @string
                (char_literal) @string
                (number_literal) @number
                (true) @constant.builtin
                (false) @constant.builtin
                (null) @constant.builtin
                (call_expression function: (identifier) @function)
                (call_expression function: (field_expression field: (field_identifier) @function.method))
                (call_expression function: (qualified_identifier name: (identifier) @function))
                ["#include" "#define" "#ifdef" "#ifndef" "#endif" "#if" "#else" "#elif"] @keyword
                ["(" ")" "[" "]" "{" "}"] @punctuation.bracket
                ["," ";" "::" "." "->"] @punctuation.delimiter
                ["+" "-" "*" "/" "%" "=" "+=" "-=" "*=" "/=" "|=" "&=" "^=" "==" "!=" "<" ">" "<=" ">=" "&&" "||" "!" "&" "|" "^" "~" "<<" ">>" "++" "--" "?" ":"] @operator
            "##;
            let query = format!(
                "{}\n{}\n{}",
                tree_sitter_c::HIGHLIGHT_QUERY,
                tree_sitter_cpp::HIGHLIGHT_QUERY,
                CPP_EXTRA_QUERY
            );
            HighlightConfiguration::new(tree_sitter_cpp::LANGUAGE.into(), "cpp", &query, "", "")
                .ok()
        }
        LanguageId::Python => HighlightConfiguration::new(
            tree_sitter_python::LANGUAGE.into(),
            "python",
            tree_sitter_python::HIGHLIGHTS_QUERY,
            "",
            "",
        )
        .ok(),
        LanguageId::JavaScript => {
            let query = format!(
                "{}\n{}",
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
            );
            HighlightConfiguration::new(
                tree_sitter_javascript::LANGUAGE.into(),
                "javascript",
                &query,
                tree_sitter_javascript::INJECTIONS_QUERY,
                tree_sitter_javascript::LOCALS_QUERY,
            )
            .ok()
        }
        LanguageId::TypeScript => {
            // tree-sitter-typescript's HIGHLIGHTS_QUERY is a delta on top of tree-sitter-javascript
            let query = format!(
                "{}\n{}",
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY
            );
            HighlightConfiguration::new(
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                "typescript",
                &query,
                "",
                tree_sitter_typescript::LOCALS_QUERY,
            )
            .ok()
        }
        LanguageId::Tsx => {
            let query = format!(
                "{}\n{}\n{}",
                tree_sitter_javascript::HIGHLIGHT_QUERY,
                tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
                tree_sitter_typescript::HIGHLIGHTS_QUERY
            );
            HighlightConfiguration::new(
                tree_sitter_typescript::LANGUAGE_TSX.into(),
                "tsx",
                &query,
                "",
                tree_sitter_typescript::LOCALS_QUERY,
            )
            .ok()
        }
        LanguageId::Json => HighlightConfiguration::new(
            tree_sitter_json::LANGUAGE.into(),
            "json",
            tree_sitter_json::HIGHLIGHTS_QUERY,
            "",
            "",
        )
        .ok(),
        LanguageId::Html => HighlightConfiguration::new(
            tree_sitter_html::LANGUAGE.into(),
            "html",
            tree_sitter_html::HIGHLIGHTS_QUERY,
            tree_sitter_html::INJECTIONS_QUERY,
            "",
        )
        .ok(),
        LanguageId::Css => HighlightConfiguration::new(
            tree_sitter_css::LANGUAGE.into(),
            "css",
            tree_sitter_css::HIGHLIGHTS_QUERY,
            "",
            "",
        )
        .ok(),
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
