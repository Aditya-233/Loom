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

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut app = App::new(cli_files);
    let result = run_loop(&mut terminal, &mut app);

    // Clean teardown
    app.persist_on_clean_exit();
    let _ = disable_raw_mode();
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

    while !app.should_quit {
        app.tick();

        if last_frame.elapsed() >= FRAME_DURATION {
            last_frame = Instant::now();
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
            app.handle_event(ev);
            // Coalesce any immediately queued input events before next draw
            while event::poll(Duration::ZERO)? {
                let ev = event::read()?;
                app.handle_event(ev);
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
}
