# Loom

A lightweight, fast, native Unix terminal code editor written from scratch in Rust — inspired by [Fresh](https://github.com/sinelaw/fresh), stripped down to the ~10% of features you actually use.

## What's Inside (and What's Deliberately Cut)

- **Zero plugin runtime**: No embedded QuickJS/Node/TypeScript compiler (`oxc`). 100% native Rust.
- **Pure Unix native TUI**: Linux & macOS only (`ratatui` + `crossterm`). No Electron, web server, WASM, or Windows console shims.
- **Persistent Piece-Tree Buffer**: Lazy multi-GB file paging (256 KiB chunks on demand) with streaming atomic saves, multi-cursor (`Ctrl+D`), and clean edit-only undo/redo.
- **Tree-sitter Syntax Highlighting**: Compiled-in AST highlighting for **C, C++, Python, JavaScript, TypeScript, TSX, JSON, HTML, and CSS**, plus auto-indent, bracket matching, and `Ctrl+/` comment toggling.
- **VS Code / CUA Ergonomics**: Splits, tab bar, collapsible `.gitignore`-aware file explorer sidebar, unified `Ctrl+P` Quick Open (`files`, `>commands`, `#buffers`, `:line`), regex/literal Find & Replace, project-wide Live Grep, and full mouse support.
- **Lean IDE Services**: Single-server-per-language stdio LSP client (diagnostics, hover, goto-definition, completion, formatting), Git branch + diff gutter, plain-text embedded PTY terminal, crash-recovery autosave, and workspace session restore.

## Build & Run

```bash
cargo build --release
./target/release/loom [FILES...]
```

## Arch Linux (Pacman)

Loom is published as a binary Pacman package from this repository (same setup
as `Aditya-233/helium`): GitHub Actions builds the package with `makepkg` in an
Arch Linux container, updates the repository database with `repo-add`, and
publishes it to the rolling `repo` GitHub release.

Add the following to your `/etc/pacman.conf` (e.g. at the end of the file):

```ini
[custom-loom]
SigLevel = Optional TrustAll
Server = https://github.com/Aditya-233/Loom/releases/download/repo
```

Then update pacman databases and install:

```bash
sudo pacman -Syu
sudo pacman -S loom
```

Releasing a new version: bump `pkgver` in the `PKGBUILD`, tag the release
(`git tag v<version>`), download the GitHub archive tarball for that tag,
update `sha256sums` in the `PKGBUILD` (or run `updpkgsums`), regenerate
`.SRCINFO` (`makepkg --printsrcinfo > .SRCINFO`), and push to `main`. The
workflow runs on every push to `main`; it rebuilds the package and republishes
the `repo` release when that version is not yet published (or when forced via
a manual workflow dispatch).

## Keybindings (CUA / VS Code)

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+P` / `Ctrl+Shift+P` | Quick Open (`files`, `>commands`, `#buffers`, `:line`) |
| `Ctrl+S` / `Ctrl+N` / `Ctrl+W` | Save / New buffer / Close tab |
| `Ctrl+F` / `Ctrl+H` | Find / Find & Replace (`Alt+R` toggles regex) |
| `Ctrl+Shift+F` | Project-wide Live Grep |
| `Ctrl+D` | Select word / Add next occurrence (multi-cursor) |
| `Ctrl+/` | Toggle line comment |
| `Ctrl+Z` / `Ctrl+Y` | Undo / Redo |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / Cut / Paste (system clipboard + OSC 52) |
| `Ctrl+B` | Toggle File Explorer sidebar |
| `` Ctrl+` `` | Toggle embedded PTY terminal |
| `Ctrl+\` / `Ctrl+Shift+\` | Split horizontally / vertically |
| `Alt+Z` / `Alt+T` | Toggle soft word wrap / Cycle theme (`tokyo-night`, `dark`, `light`, `terminal`) |
| `F12` / `Ctrl+K` / `Ctrl+Space` / `Alt+Shift+F` | LSP Go-to-Definition / Hover / Completion / Format |
| `Ctrl+Q` | Quit (saves workspace session on bare `loom` launches) |

## Configuration (`~/.config/loom/config.toml`)

```toml
theme = "tokyo-night" # "tokyo-night" | "dark" | "light" | "terminal"
tab_size = 4
insert_spaces = true
soft_wrap = false
show_line_numbers = true
auto_indent = true
sidebar_width = 28
terminal_height_pct = 30
large_file_threshold_mb = 16
recovery_interval_secs = 5
restore_session = true

[lsp.python]
command = "pyright-langserver"
args = ["--stdio"]
enabled = true
```
