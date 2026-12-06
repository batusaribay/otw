use std::io::IsTerminal;

pub use theme::{Role as St, Theme as Style};

use unicode_width::UnicodeWidthStr;

pub fn visible_width(text: &str) -> usize {
    text.width()
}

pub fn terminal_width() -> usize {
    terminal_size::terminal_size()
        .map(|(w, _)| w.0 as usize)
        .unwrap_or(100)
}

pub fn stderr_is_tty() -> bool {
    std::io::stderr().is_terminal()
}
