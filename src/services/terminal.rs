use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

pub struct EmbeddedTerminal {
    pub parser: Arc<Mutex<vt100::Parser>>,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    pub rows: u16,
    pub cols: u16,
    pub scrollback: usize,
    dirty: Arc<AtomicBool>,
    exited: Arc<AtomicBool>,
}

impl EmbeddedTerminal {
    pub fn spawn(cwd: &Path, rows: u16, cols: u16) -> Result<Self, String> {
        let rows = rows.max(4);
        let cols = cols.max(20);
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("openpty failed: {}", e))?;

        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let mut cmd = CommandBuilder::new(shell);
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");

        let _child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("spawn shell failed: {}", e))?;

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("pty reader failed: {}", e))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("pty writer failed: {}", e))?;

        let parser = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, 2000)));
        let parser_clone = Arc::clone(&parser);
        let dirty = Arc::new(AtomicBool::new(true));
        let dirty_clone = Arc::clone(&dirty);
        let exited = Arc::new(AtomicBool::new(false));
        let exited_clone = Arc::clone(&exited);

        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        exited_clone.store(true, Ordering::Relaxed);
                        dirty_clone.store(true, Ordering::Relaxed);
                        break;
                    }
                    Ok(n) => {
                        if let Ok(mut p) = parser_clone.lock() {
                            p.process(&buf[..n]);
                        }
                        dirty_clone.store(true, Ordering::Relaxed);
                    }
                }
            }
        });

        Ok(Self {
            parser,
            master: pair.master,
            writer,
            rows,
            cols,
            scrollback: 0,
            dirty,
            exited,
        })
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let rows = rows.max(4);
        let cols = cols.max(20);
        if rows == self.rows && cols == self.cols {
            return;
        }
        self.rows = rows;
        self.cols = cols;
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
        if let Ok(mut p) = self.parser.lock() {
            p.screen_mut().set_size(rows, cols);
        }
    }


    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::Relaxed)
    }

    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::Relaxed)
    }


    pub fn scroll_up(&mut self, lines: usize) {
        if let Ok(mut p) = self.parser.lock() {
            let target = self.scrollback.saturating_add(lines);
            p.screen_mut().set_scrollback(target);
            self.scrollback = p.screen().scrollback();
        }
    }

    pub fn scroll_down(&mut self, lines: usize) {
        if let Ok(mut p) = self.parser.lock() {
            let target = self.scrollback.saturating_sub(lines);
            p.screen_mut().set_scrollback(target);
            self.scrollback = p.screen().scrollback();
        }
    }

    pub fn reset_scrollback(&mut self) {
        if self.scrollback > 0 {
            if let Ok(mut p) = self.parser.lock() {
                p.screen_mut().set_scrollback(0);
            }
            self.scrollback = 0;
        }
    }

    pub fn send_line(&mut self, line: &str) {
        self.reset_scrollback();
        let _ = self.writer.write_all(line.as_bytes());
        let _ = self.writer.write_all(b"
");
        let _ = self.writer.flush();
    }

    pub fn send_key(&mut self, key: KeyEvent) {
        self.reset_scrollback();
        let bytes: Vec<u8> = match key.code {
            KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let lower = c.to_ascii_lowercase() as u8;
                if (b'a'..=b'z').contains(&lower) {
                    vec![lower - b'a' + 1]
                } else {
                    vec![]
                }
            }
            KeyCode::Char(c) => {
                let mut b = [0u8; 4];
                c.encode_utf8(&mut b).as_bytes().to_vec()
            }
            KeyCode::Enter => vec![b'\r'],
            KeyCode::Backspace => vec![0x7f],
            KeyCode::Tab => vec![b'\t'],
            KeyCode::Esc => vec![0x1b],
            KeyCode::Up => b"\x1b[A".to_vec(),
            KeyCode::Down => b"\x1b[B".to_vec(),
            KeyCode::Right => b"\x1b[C".to_vec(),
            KeyCode::Left => b"\x1b[D".to_vec(),
            KeyCode::Home => b"\x1b[H".to_vec(),
            KeyCode::End => b"\x1b[F".to_vec(),
            KeyCode::Delete => b"\x1b[3~".to_vec(),
            KeyCode::PageUp => b"\x1b[5~".to_vec(),
            KeyCode::PageDown => b"\x1b[6~".to_vec(),
            _ => vec![],
        };
        if !bytes.is_empty() {
            let _ = self.writer.write_all(&bytes);
            let _ = self.writer.flush();
        }
    }
}
