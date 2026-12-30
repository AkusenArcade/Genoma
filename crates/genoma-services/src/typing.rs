//! Typing into other programs (`@genoma/typing`), as a keyboard on the
//! screen or a dictation does: two protocols on the main thread's Wayland
//! connection, which the runtime binds once an interface asks.
//!
//! - **`zwp_input_method_v2`** says when a field somewhere wants text, what
//!   kind and what is around its caret, and takes text as text, whatever the
//!   keyboard's layout. One program a session may be it, so it is asked for
//!   by name ([`Typing::follow`]) and never taken in passing: fcitx or ibus
//!   would be shut out.
//! - **`zwp_virtual_keyboard_v1`** presses keys. They reach any window, X11
//!   ones too, and are the only way to a Return, an arrow, a Ctrl+C.
//!
//! What is asked waits in [`Typing::take`] until the runtime sends it. What
//! is typed is never logged.

use std::{cell::RefCell, collections::VecDeque};

use genoma_core::reactive::Signal;

/// What the field that wants text says of itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    /// "normal", "digits", "number", "phone", "url", "email", "name",
    /// "password", "pin", "date", "time", "datetime" or "terminal".
    pub purpose: &'static str,
    /// Not to be shown, kept or guessed from.
    pub secret: bool,
    /// More than one line.
    pub multiline: bool,
    /// The text around the caret, as much as the program tells: nothing
    /// from one that does not.
    pub before: String,
    pub after: String,
    pub selected: String,
}

/// Whether what fields want is known.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Follows {
    #[default]
    No,
    Yes,
    /// Another input method is running.
    Taken,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub logo: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Text(String),
    /// Text shown in the field as not decided yet; "" takes it out.
    Compose(String),
    /// So many characters before the caret, or what is selected.
    Erase(u32),
    /// By xkb's name. Down, up, or none for a press and its release.
    Key(String, Mods, Option<bool>),
    /// Every key held down, up.
    LetGo,
}

pub struct Typing {
    /// Fields can be followed; keys can be pressed.
    pub can_follow: Signal<bool>,
    pub can_press: Signal<bool>,
    /// What the interface asks.
    pub follow: Signal<bool>,
    pub follows: Signal<Follows>,
    /// The field that wants text now.
    pub wanted: Signal<Option<Wanted>>,
    queue: RefCell<VecDeque<Request>>,
}

impl Default for Typing {
    fn default() -> Self {
        Typing {
            can_follow: Signal::new(false),
            can_press: Signal::new(false),
            follow: Signal::new(false),
            follows: Signal::new(Follows::No),
            wanted: Signal::new(None),
            queue: RefCell::default(),
        }
    }
}

impl Typing {
    pub fn ask(&self, request: Request) {
        self.queue.borrow_mut().push_back(request);
    }

    pub fn take(&self) -> VecDeque<Request> {
        std::mem::take(&mut *self.queue.borrow_mut())
    }

    /// Another interface is being loaded: nothing it did not ask for.
    pub fn reset(&self) {
        self.follow.set(false);
        self.queue.borrow_mut().clear();
        self.ask(Request::LetGo);
    }
}

/// How many bytes before the caret hold its last `n` characters, as
/// somebody reading counts them; none when the text told is shorter.
pub fn back(before: &str, n: u32) -> Option<usize> {
    use unicode_segmentation::UnicodeSegmentation;
    if n == 0 {
        return Some(0);
    }
    before.grapheme_indices(true).rev().nth(n as usize - 1).map(|(i, _)| before.len() - i)
}

/// A text in parts of at most `most` bytes, cut between characters.
pub fn parts(text: &str, most: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while rest.len() > most {
        let cut = (0..=most).rev().find(|i| rest.is_char_boundary(*i)).filter(|i| *i > 0).unwrap_or(rest.len());
        let (a, b) = rest.split_at(cut);
        out.push(a);
        rest = b;
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_is_what_is_read_as_one() {
        assert_eq!(back("perché", 1), Some(2));
        assert_eq!(back("e\u{301}", 1), Some(3), "a letter and its accent apart");
        assert_eq!(back("ciao 👩‍👩‍👧", 1), Some("👩‍👩‍👧".len()));
        assert_eq!(back("ab", 3), None);
        assert_eq!(back("ab", 0), Some(0));
    }

    #[test]
    fn a_long_text_is_cut_between_characters() {
        let text = "è".repeat(5);
        assert_eq!(parts(&text, 3), ["è"; 5]);
        assert_eq!(parts("abc", 3), ["abc"]);
        assert!(parts("", 3).is_empty());
        assert_eq!(parts(&"àb".repeat(3000), 4000).concat(), "àb".repeat(3000));
    }
}
