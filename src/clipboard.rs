use crossterm::clipboard::CopyToClipboard;
use crossterm::execute;
use std::io::{self, Write};
use std::process::{Command, Stdio};

#[derive(Default)]
pub struct Clipboard {
    internal: String,
}

impl Clipboard {
    pub fn set(&mut self, text: String) {
        self.internal = text.clone();
        // 1. Write via OSC 52 for SSH/tmux/modern terminals
        let _ = execute!(io::stdout(), CopyToClipboard::to_clipboard_from(&text));
        // 2. Best-effort native Unix clipboard tool
        let _ = write_native_clipboard(&text);
    }

    pub fn get(&self) -> String {
        read_native_clipboard().unwrap_or_else(|| self.internal.clone())
    }
}

fn write_native_clipboard(text: &str) -> io::Result<()> {
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else {
        &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    };
    for (cmd, args) in candidates {
        if let Ok(mut child) = Command::new(cmd)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            return Ok(());
        }
    }
    Ok(())
}

fn read_native_clipboard() -> Option<String> {
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("pbpaste", &[])]
    } else {
        &[
            ("wl-paste", &["-n"]),
            ("xclip", &["-selection", "clipboard", "-o"]),
            ("xsel", &["--clipboard", "--output"]),
        ]
    };
    for (cmd, args) in candidates {
        if let Ok(out) = Command::new(cmd).args(*args).output() {
            if out.status.success() {
                if let Ok(s) = String::from_utf8(out.stdout) {
                    return Some(s);
                }
            }
        }
    }
    None
}
