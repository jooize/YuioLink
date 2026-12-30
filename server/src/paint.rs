//! Color for what the command line prints to a person.
//!
//! Each role is a kind of thing, never a taste: identifiers are cyan, verdicts
//! green or red with their mark, notes yellow, labels bold, asides dim. Every
//! line reads the same without any of it.

use std::fmt::Display;
use std::io::IsTerminal;

use nu_ansi_term::{Color, Style};

/// Whether one stream gets color. Asked per stream: a link piped away must not
/// take the color from the lines still on the screen, nor carry any itself.
#[derive(Clone, Copy)]
pub struct Paint(bool);

impl Paint {
    pub fn stdout() -> Self {
        Self(wanted() && std::io::stdout().is_terminal())
    }

    pub fn stderr() -> Self {
        Self(wanted() && std::io::stderr().is_terminal())
    }

    #[cfg(test)]
    pub fn always(on: bool) -> Self {
        Self(on)
    }

    fn with(self, style: Style, text: impl Display) -> String {
        if self.0 {
            style.paint(text.to_string()).to_string()
        } else {
            text.to_string()
        }
    }

    /// What a person copies or types back: a link, an invite's number.
    pub fn id(self, text: impl Display) -> String {
        self.with(Color::Cyan.normal(), text)
    }

    pub fn label(self, text: impl Display) -> String {
        self.with(Style::new().bold(), text)
    }

    pub fn good(self, text: impl Display) -> String {
        self.with(Color::Green.normal(), text)
    }

    pub fn refused(self, text: impl Display) -> String {
        self.with(Color::Red.bold(), text)
    }

    pub fn note(self, text: impl Display) -> String {
        self.with(Color::Yellow.normal(), text)
    }

    pub fn dim(self, text: impl Display) -> String {
        self.with(Style::new().dimmed(), text)
    }
}

/// `NO_COLOR` with anything in it turns color off (no-color.org).
fn wanted() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
        && std::env::var_os("TERM").is_none_or(|v| v != "dumb")
}
