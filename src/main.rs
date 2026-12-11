mod app;
mod buffer;
mod clipboard;
mod config;
mod search;
mod services;
mod syntax;
mod theme;
mod ui;
mod wrap;

use app::App;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, BeginSynchronizedUpdate, EndSynchronizedUpdate,
    EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const FRAME_DURATION: Duration = Duration::from_millis(16); // 60 fps cap

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_help();
        return Ok(());
    }
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!("loom {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let cli_files: Vec<PathBuf> = args
        .into_iter()
        .filter(|a| !a.starts_with('-'))
        .map(PathBuf::from)
        .collect();

    // Terminal setup
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    let _ = execute!(
        stdout,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut app = App::new(cli_files);
    let result = run_loop(&mut terminal, &mut app);

    // Clean teardown
    app.persist_on_clean_exit();
    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), PopKeyboardEnhancementFlags);
    let _ = execute!(
        terminal.backend_mut(),
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    );
    let _ = terminal.show_cursor();

    result
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> io::Result<()> {
    let mut last_frame = Instant::now() - FRAME_DURATION;
    let mut needs_redraw = true;

    while !app.should_quit {
        if app.tick() {
            needs_redraw = true;
        }

        if needs_redraw && last_frame.elapsed() >= FRAME_DURATION {
            last_frame = Instant::now();
            needs_redraw = false;
            let _ = execute!(io::stdout(), BeginSynchronizedUpdate);
            let mut metrics = ui::LayoutMetrics::default();
            terminal.draw(|frame| {
                metrics = ui::render_app(frame, app);
            })?;
            app.last_layout = metrics;
            let _ = execute!(io::stdout(), EndSynchronizedUpdate);
        }

        if event::poll(Duration::from_millis(16))? {
            let ev = event::read()?;
            if app.handle_event(ev) {
                needs_redraw = true;
            }
            // Coalesce any immediately queued input events before next draw
            while event::poll(Duration::ZERO)? {
                let ev = event::read()?;
                if app.handle_event(ev) {
                    needs_redraw = true;
                }
                if app.should_quit {
                    break;
                }
            }
        }
    }

    Ok(())
}

fn print_help() {
    println!(
        "loom {} — Lightweight native Unix terminal code editor\n\n\
         USAGE:\n    loom [FILES...]\n\n\
         KEYBINDINGS (CUA / VS Code):\n\
           Ctrl+P / Ctrl+Shift+P  Quick Open (files | >commands | #buffers | :line)\n\
           Ctrl+S / Ctrl+N / Ctrl+W  Save / New / Close tab\n\
           Ctrl+F / Ctrl+H / Ctrl+Shift+F  Find / Replace / Live Grep\n\
           Ctrl+D / Ctrl+/        Select next occurrence / Toggle comment\n\
           Ctrl+Z / Ctrl+Y        Undo / Redo\n\
           Ctrl+B / Ctrl+`        Toggle File Explorer / Embedded Terminal\n\
           Ctrl+\\ / Ctrl+Shift+\\  Split horizontally / vertically\n\
           Alt+Z / Alt+T          Toggle soft wrap / Cycle theme\n\
           F12 / Ctrl+K / Ctrl+Space / Alt+Shift+F  LSP Def / Hover / Complete / Format\n\
           Ctrl+Q                 Quit",
        env!("CARGO_PKG_VERSION")
    );
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::search::{find_in_buffer, fuzzy_score};
    use crate::syntax::edit_helpers::{auto_indent_newline, find_matching_bracket, toggle_line_comments};
    use crate::syntax::LanguageId;
    use crate::ui::splits::SplitDir;
    use crate::wrap::wrap_line;
    use ratatui::backend::TestBackend;

    #[test]
    fn headless_tui_render_smoke_test() {
        let mut app = App::new(vec![]);
        app.sidebar_open = true;
        app.active_buffer_mut()
            .insert_text_at_cursors("int main() {\n    return 0;\n}\n");
        app.split_active_pane(SplitDir::Horizontal);
        app.open_quick_open(">save");

        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let metrics = ui::render_app(frame, &mut app);
                assert!(metrics.sidebar_area.is_some());
                assert_eq!(metrics.panes.len(), 2);
            })
            .unwrap();
    }

    #[test]
    fn edit_helpers_wrap_and_search() {
        let mut buf = crate::buffer::TextBuffer::from_string(1, "fn main() {\n    let x = 1;\n}".into());
        assert_eq!(find_matching_bracket(&mut buf, 10), Some((10, 27)));
        let ind = auto_indent_newline(&mut buf, 11, 4, true);
        assert_eq!(ind, "\n    ");

        toggle_line_comments(&mut buf, Some(LanguageId::C));
        assert!(buf.full_text().starts_with("// fn main() {"));
        toggle_line_comments(&mut buf, Some(LanguageId::C));
        assert!(buf.full_text().starts_with("fn main() {"));

        let matches = find_in_buffer(&mut buf, r"let\s+\w+", true);
        assert_eq!(matches.len(), 1);
        assert!(fuzzy_score("main", "src/main.rs").is_some());
        assert_eq!(wrap_line("abcdefghij", 4, 4).len(), 3);
    }

    #[test]
    fn closing_last_tab_quits_app() {
        let mut app = App::new(Vec::new());
        assert!(!app.should_quit);
        let bid = app.active_buffer_id();
        app.close_buffer(bid);
        assert!(app.should_quit, "closing the last buffer should quit the TUI");
    }

    #[test]
    fn dir_arg_and_inline_diagnostics_render() {
        let dir = std::env::temp_dir().join("loom_test_dir_cli");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("sol.cpp");
        std::fs::write(&file, "vector<int> a(n);\nvector<int> a(n);\n").unwrap();

        let mut app = App::new(vec![dir.clone()]);
        assert_eq!(app.cwd, std::fs::canonicalize(&dir).unwrap());
        assert!(app.sidebar_open);
        assert_eq!(app.focus, crate::app::Focus::Sidebar);

        let _ = app.open_file_path(file.clone());
        let canon = std::fs::canonicalize(&file).unwrap();
        app.diagnostics.insert(
            canon,
            vec![
                crate::services::lsp::Diagnostic {
                    line: 0,
                    col: 12,
                    end_line: 0,
                    end_col: 13,
                    severity: crate::services::lsp::DiagSeverity::Info,
                    message: "Previous definition is here".into(),
                },
                crate::services::lsp::Diagnostic {
                    line: 1,
                    col: 12,
                    end_line: 1,
                    end_col: 13,
                    severity: crate::services::lsp::DiagSeverity::Error,
                    message: "Redefinition of 'a'".into(),
                },
            ],
        );

        let backend = TestBackend::new(100, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                ui::render_app(frame, &mut app);
            })
            .unwrap();

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Previous definition is here"));
        assert!(rendered.contains("Redefinition of 'a'"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
