//! What a field (`g.field`) knows apart from how it is drawn: its text,
//! where the caret is and what is selected, what typing undoes, and what an
//! input method is composing. Indices are bytes into the text, always on a
//! character's boundary.

use std::time::{Duration, Instant};

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// One stretch of the text replaced by another.
#[derive(Clone, Debug, PartialEq)]
struct Edit {
    at: usize,
    removed: String,
    inserted: String,
}

/// What one undo takes back: what changed, not the text as it was, so a
/// long text does not keep a copy of itself for every word typed.
#[derive(Clone, Debug, PartialEq)]
struct Step {
    edits: Vec<Edit>,
    /// The caret and the selection's other end, before and after.
    before: (usize, Option<usize>),
    after: (usize, Option<usize>),
}

/// The stretch of the text that is not as it was when last asked for
/// (`Editor::take_changed`), bytes: `from..old_to` became `from..new_to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Changed {
    pub from: usize,
    pub old_to: usize,
    pub new_to: usize,
}

/// What the last change was, so that typing a word undoes as one step.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Run {
    Typing,
    Erasing,
}

/// How many steps back a field keeps.
const UNDO_DEPTH: usize = 200;

/// Presses this close together are a double or triple click.
const MULTI_CLICK: Duration = Duration::from_millis(400);

/// What a key did to a field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// The field took the key; otherwise it goes on to whoever else hears
    /// keys (Escape, Tab, Up and Down).
    pub used: bool,
    /// The text changed: `on_change` is told.
    pub changed: bool,
    /// Return: `on_submit` is told.
    pub submit: bool,
    /// Text to put on the clipboard (Ctrl+C, Ctrl+X).
    pub copy: Option<String>,
    /// Ctrl+V: the clipboard's text is to be inserted.
    pub paste: bool,
}

#[derive(Debug, Default)]
pub struct Editor {
    text: String,
    caret: usize,
    anchor: Option<usize>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    run: Option<Run>,
    /// It holds several lines: Return and what is pasted keep them.
    lines: bool,
    /// What Tab types, on several lines; nothing, and Tab goes on.
    tab: String,
    changed: Option<Changed>,
    /// Counts the changes, for who asks whether there was one.
    revision: u64,
    /// The caret stands at the end of a wrapped row rather than at the
    /// start of the next, which is the same place in the text.
    pub upstream: bool,
    /// Where Up and Down keep the caret across lines shorter than where
    /// they began, logical units from the line's start.
    pub goal: Option<f32>,
    /// The caret has moved: it is brought into sight when next drawn.
    pub reveal: bool,
    /// What an input method is composing at the caret, and the cursor
    /// inside it (bytes), before it commits.
    preedit: Option<(String, Option<usize>)>,
    /// How far the line is scrolled to keep the caret in sight, logical
    /// units.
    pub scroll: f32,
    /// The last press, how many came in a row there, and where (bytes).
    clicks: Option<(Instant, usize, usize)>,
}

/// What of a field is selected as it takes the keys.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Select {
    #[default]
    None,
    All,
    Stem,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Editor {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    /// The selection as (from, to), from ≤ to; `None` when nothing is.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        (a != self.caret).then(|| (a.min(self.caret), a.max(self.caret)))
    }

    pub fn preedit(&self) -> Option<&(String, Option<usize>)> {
        self.preedit.as_ref()
    }

    /// Whether it holds several lines.
    pub fn set_lines(&mut self, lines: bool) {
        self.lines = lines;
    }

    pub fn set_tab(&mut self, tab: String) {
        self.tab = tab;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// What changed since last asked.
    pub fn take_changed(&mut self) -> Option<Changed> {
        self.changed.take()
    }

    fn note(&mut self, at: usize, removed: usize, inserted: usize) {
        self.changed = Some(match self.changed {
            None => Changed { from: at, old_to: at + removed, new_to: at + inserted },
            // Both stretches and what is between them, as one.
            Some(c) => {
                let end = c.new_to.max(at + removed);
                Changed { from: c.from.min(at), old_to: c.old_to + (end - c.new_to), new_to: end - removed + inserted }
            }
        });
    }

    /// The text set from outside (its binding changed), which can be undone
    /// like any other change, but for the first: nothing was there before.
    /// On one line the caret goes to the end; on several it stays by the
    /// text it was in, so that a page changed elsewhere does not run away.
    pub fn set_text(&mut self, text: &str) {
        if text == self.text {
            return;
        }
        let (old, new) = (self.text.as_bytes(), text.as_bytes());
        let mut from = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        while !self.text.is_char_boundary(from) || !text.is_char_boundary(from) {
            from -= 1;
        }
        let mut same = old[from..].iter().rev().zip(new[from..].iter().rev()).take_while(|(a, b)| a == b).count();
        while !self.text.is_char_boundary(old.len() - same) || !text.is_char_boundary(new.len() - same) {
            same -= 1;
        }
        let (to, end) = (self.text.len() - same, text.len() - same);
        let caret = match self.caret {
            _ if !self.lines => text.len(),
            _ if self.text.is_empty() => 0,
            c if c < from => c,
            c if c > to => c - to + end,
            _ => end,
        };
        let first = self.text.is_empty() && self.undo.is_empty() && self.redo.is_empty();
        self.splice(from, to, &text[from..end], None);
        if first {
            self.undo.clear();
        }
        self.place(caret);
        self.anchor = None;
        self.settle();
    }

    /// The caret put at `at`. What an input method composes is drawn at the
    /// caret, so the lines it leaves and comes to are not as they were.
    fn place(&mut self, at: usize) {
        if self.preedit.is_some() && at != self.caret {
            self.note(self.caret, 0, 0);
            self.note(at, 0, 0);
        }
        self.caret = at;
        self.upstream = false;
        self.goal = None;
        self.reveal = true;
    }

    /// Replaces `from..to`, going on with the last step when it is on the
    /// same `run`, and leaves the caret after what was put in.
    fn splice(&mut self, from: usize, to: usize, insert: &str, run: Option<Run>) {
        if run.is_none() || run != self.run || self.undo.is_empty() {
            let here = (self.caret, self.anchor);
            self.undo.push(Step { edits: Vec::new(), before: here, after: here });
            if self.undo.len() > UNDO_DEPTH {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.run = run;
        let removed = self.text[from..to].to_owned();
        self.text.replace_range(from..to, insert);
        self.note(from, to - from, insert.len());
        self.revision += 1;
        self.place(from + insert.len());
        self.anchor = None;
        let after = (self.caret, self.anchor);
        let Some(step) = self.undo.last_mut() else { return };
        step.after = after;
        // A run of keys is one edit that grows, not one for each.
        match step.edits.last_mut() {
            Some(e) if removed.is_empty() && e.removed.is_empty() && e.at + e.inserted.len() == from => e.inserted.push_str(insert),
            Some(e) if insert.is_empty() && e.inserted.is_empty() && from + removed.len() == e.at => {
                e.removed.insert_str(0, &removed);
                e.at = from;
            }
            Some(e) if insert.is_empty() && e.inserted.is_empty() && from == e.at => e.removed.push_str(&removed),
            _ => step.edits.push(Edit { at: from, removed, inserted: insert.to_owned() }),
        }
    }

    /// The last step ends where the caret now is.
    fn settle(&mut self) {
        if let Some(step) = self.undo.last_mut() {
            step.after = (self.caret, self.anchor);
        }
    }

    /// The character before `at`, whole: a letter with its accents, a face
    /// with its skin, a line's end of two bytes.
    fn prev(&self, at: usize) -> usize {
        GraphemeCursor::new(at, self.text.len(), true).prev_boundary(&self.text, 0).ok().flatten().unwrap_or(0)
    }

    fn next(&self, at: usize) -> usize {
        self.text[at..].graphemes(true).next().map_or(at, |g| at + g.len())
    }

    /// Where the word before `at` starts: spaces skipped, then letters.
    fn word_back(&self, at: usize) -> usize {
        let mut i = at;
        let mut seen = false;
        for (j, c) in self.text[..at].char_indices().rev() {
            if is_word(c) {
                seen = true;
            } else if seen {
                break;
            }
            i = j;
        }
        i
    }

    /// Where the word after `at` ends.
    fn word_forward(&self, at: usize) -> usize {
        let mut i = at;
        let mut seen = false;
        for (j, c) in self.text[at..].char_indices() {
            if is_word(c) {
                seen = true;
            } else if seen {
                break;
            }
            i = at + j + c.len_utf8();
        }
        i
    }

    pub fn move_to(&mut self, to: usize, extend: bool) {
        if extend {
            self.anchor.get_or_insert(self.caret);
        } else {
            self.anchor = None;
        }
        self.place(to.min(self.text.len()));
        self.run = None;
    }

    /// Replaces the selection (or nothing, at the caret) with `insert`.
    /// `fresh`: a step of its own, which the run goes on from (a space,
    /// then the word after it).
    fn replace(&mut self, insert: &str, run: Option<Run>, fresh: bool) {
        let (from, to) = self.selection().unwrap_or((self.caret, self.caret));
        // A selection replaced is never part of a run.
        if from != to || fresh {
            self.run = None;
        }
        self.splice(from, to, insert, run);
    }

    fn erase(&mut self, from: usize, to: usize) -> bool {
        if from >= to {
            return false;
        }
        self.splice(from, to, "", Some(Run::Erasing));
        true
    }

    /// Inserts text as typed or pasted. A line takes no newline: what was
    /// copied on several becomes one, its lines joined by spaces. On
    /// several, every line ends in a newline alone.
    pub fn insert(&mut self, text: &str) {
        let one: String = if self.lines {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.split(['\n', '\r']).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
        };
        if one.is_empty() && self.selection().is_none() {
            return;
        }
        // A space starts a new step, so the words before it stay when the
        // word after it is undone.
        self.replace(&one, Some(Run::Typing), one.starts_with(char::is_whitespace));
    }

    pub fn select_all(&mut self) {
        self.select(0, self.text.len());
        // Everything chosen is no reason to leave what is being read.
        self.reveal = !self.lines;
    }

    /// Selects `from..to`, the caret at its end; the same twice only puts
    /// the caret there.
    pub fn select(&mut self, from: usize, to: usize) {
        let (from, to) = (self.boundary(from), self.boundary(to));
        self.place(to);
        self.anchor = (from != to).then_some(from);
        self.run = None;
    }

    /// A file's name without its ending: what a rename starts with. A name
    /// that is all ending (".profile") is selected whole.
    pub fn select_stem(&mut self) {
        let dot = self.text.rfind('.').filter(|i| *i > 0);
        // "x.tar.gz" ends in both.
        let dot = dot.map(|i| match self.text[..i].rfind(".tar") {
            Some(j) if j > 0 && j + 4 == i => j,
            _ => i,
        });
        self.select(0, dot.unwrap_or(self.text.len()));
    }

    pub fn selected(&self) -> &str {
        self.selection().map_or("", |(a, b)| &self.text[a..b])
    }

    pub fn undo(&mut self) -> bool {
        let Some(step) = self.undo.pop() else { return false };
        for e in step.edits.iter().rev() {
            self.text.replace_range(e.at..e.at + e.inserted.len(), &e.removed);
            self.note(e.at, e.inserted.len(), e.removed.len());
        }
        self.went(step.before);
        self.redo.push(step);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(step) = self.redo.pop() else { return false };
        for e in &step.edits {
            self.text.replace_range(e.at..e.at + e.removed.len(), &e.inserted);
            self.note(e.at, e.removed.len(), e.inserted.len());
        }
        self.went(step.after);
        self.undo.push(step);
        true
    }

    fn went(&mut self, (caret, anchor): (usize, Option<usize>)) {
        self.revision += 1;
        self.place(caret);
        self.anchor = anchor;
        self.run = None;
    }

    /// A key, by its xkb name, with the text it types (none while Ctrl or
    /// Alt is held). `secret`: a password, never copied out.
    pub fn key(&mut self, name: &str, typed: Option<&str>, ctrl: bool, shift: bool, secret: bool) -> Outcome {
        let mut out = Outcome { used: true, ..Outcome::default() };
        let was = self.revision;
        let selection = self.selection();
        let caret = self.caret;
        match (ctrl, name) {
            (true, "a" | "A") => self.select_all(),
            (true, "c" | "C") => out.copy = (!secret && selection.is_some()).then(|| self.selected().to_owned()),
            (true, "x" | "X") => {
                if let (false, Some((a, b))) = (secret, selection) {
                    out.copy = Some(self.text[a..b].to_owned());
                    self.erase(a, b);
                }
            }
            (true, "v" | "V") => out.paste = true,
            (true, "z" | "Z") if shift => {
                self.redo();
            }
            (true, "z" | "Z") => {
                self.undo();
            }
            (true, "y" | "Y") => {
                self.redo();
            }
            (true, "Left" | "KP_Left") => self.move_to(self.word_back(caret), shift),
            (true, "Right" | "KP_Right") => self.move_to(self.word_forward(caret), shift),
            (true, "BackSpace") => match selection {
                Some((a, b)) => _ = self.erase(a, b),
                None => _ = self.erase(self.word_back(caret), caret),
            },
            (true, "Delete" | "KP_Delete") => match selection {
                Some((a, b)) => _ = self.erase(a, b),
                None => _ = self.erase(caret, self.word_forward(caret)),
            },
            (_, "Left" | "KP_Left") => match selection {
                Some((a, _)) if !shift => self.move_to(a, false),
                _ => self.move_to(self.prev(caret), shift),
            },
            (_, "Right" | "KP_Right") => match selection {
                Some((_, b)) if !shift => self.move_to(b, false),
                _ => self.move_to(self.next(caret), shift),
            },
            (_, "Home" | "KP_Home") => self.move_to(0, shift),
            (_, "End" | "KP_End") => self.move_to(self.text.len(), shift),
            (_, "BackSpace") => match selection {
                Some((a, b)) => _ = self.erase(a, b),
                None => _ = self.erase(self.prev(caret), caret),
            },
            // Not an editing key: whoever is around may mean it.
            (false, "Delete" | "KP_Delete") if shift && selection.is_none() => out.used = false,
            (_, "Delete" | "KP_Delete") => match selection {
                Some((a, b)) => _ = self.erase(a, b),
                None => _ = self.erase(caret, self.next(caret)),
            },
            // On several lines Return is a line more, and Ctrl+Return what
            // it is on one.
            (false, "Return" | "KP_Enter") if self.lines => self.insert("\n"),
            (_, "Return" | "KP_Enter") => out.submit = true,
            (false, "Tab") if self.lines && !shift && !self.tab.is_empty() => {
                let tab = self.tab.clone();
                self.insert(&tab);
            }
            (false, _) => match typed {
                Some(t) if !t.is_empty() => self.insert(t),
                _ => out.used = false,
            },
            (true, _) => out.used = false,
        }
        out.changed = self.revision != was;
        out
    }

    /// A press at byte `at` (from the pointer): the caret goes there; a
    /// second press soon after selects the word, a third the whole line.
    /// With Shift, the selection reaches to it.
    pub fn press(&mut self, at: usize, shift: bool, now: Instant) {
        let count = match self.clicks {
            // Elsewhere on the page it is another first press.
            Some((when, n, there)) if !shift && now.duration_since(when) < MULTI_CLICK && (!self.lines || at.abs_diff(there) <= 4) => n % 3 + 1,
            _ => 1,
        };
        self.clicks = Some((now, count, at));
        let at = self.boundary(at);
        match count {
            2 => {
                let from = if self.text[..at].chars().next_back().is_some_and(is_word) { self.word_back(at) } else { at };
                let to = if self.text[at..].chars().next().is_some_and(is_word) { self.word_forward(at) } else { at };
                self.select(from, to);
            }
            3 if self.lines => {
                let from = self.text[..at].rfind('\n').map_or(0, |i| i + 1);
                let to = self.text[at..].find('\n').map_or(self.text.len(), |i| at + i);
                self.select(from, to);
            }
            3 => self.select_all(),
            _ => self.move_to(at, shift),
        }
    }

    /// The pointer moving with the button held, to byte `at`: the
    /// selection reaches from the press to it.
    pub fn drag(&mut self, at: usize) {
        let at = self.boundary(at);
        self.anchor.get_or_insert(self.caret);
        self.place(at);
    }

    /// The nearest character boundary at or before `at`.
    pub fn boundary(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// What an input method is composing, with its cursor; `None` when it
    /// has stopped.
    pub fn set_preedit(&mut self, preedit: Option<(String, Option<usize>)>) {
        self.preedit = preedit.filter(|(s, _)| !s.is_empty());
        self.note(self.caret, 0, 0);
        self.reveal = true;
    }

    /// An input method deleting around the caret, bytes before and after,
    /// before it commits.
    pub fn delete_surrounding(&mut self, before: usize, after: usize) -> bool {
        let from = self.boundary(self.caret.saturating_sub(before));
        let mut to = (self.caret + after).min(self.text.len());
        while !self.text.is_char_boundary(to) {
            to += 1;
        }
        self.erase(from, to)
    }

    /// At most `max` bytes around the caret, and where in them the caret and
    /// the selection's other end are, as an input method is told them.
    pub fn surrounding(&self, max: usize) -> (String, usize, usize) {
        let anchor = self.anchor.unwrap_or(self.caret);
        let (from, to) = window(&self.text, self.caret.min(anchor), self.caret.max(anchor), max);
        let inside = |i: usize| i.clamp(from, to) - from;
        (self.text[from..to].to_owned(), inside(self.caret), inside(anchor))
    }

    /// The text as drawn and where the caret and selection fall in it: a
    /// secret as a dot per character, what is being composed in place at
    /// the caret.
    pub fn display(&self, secret: bool) -> Display {
        let map = |i: usize| if secret { self.text[..i].chars().count() * '•'.len_utf8() } else { i };
        let mut text = if secret { "•".repeat(self.text.chars().count()) } else { self.text.clone() };
        let caret = map(self.caret);
        let selection = self.selection().map(|(a, b)| (map(a), map(b)));
        let (mut shown_caret, mut composing) = (caret, None);
        if let Some((pre, cursor)) = &self.preedit {
            text.insert_str(caret, pre);
            composing = Some((caret, caret + pre.len()));
            shown_caret = caret + cursor.unwrap_or(pre.len()).min(pre.len());
        }
        Display { text, caret: shown_caret, selection: if composing.is_some() { None } else { selection }, composing }
    }

    /// A byte in the drawn text back to the text's own.
    pub fn from_display(&self, at: usize, secret: bool) -> usize {
        if secret {
            let n = at / '•'.len_utf8();
            self.text.char_indices().nth(n).map_or(self.text.len(), |(i, _)| i)
        } else {
            self.boundary(at)
        }
    }
}

/// At most `max` bytes of `text` around `from..to`, on character boundaries:
/// what of a long text an input method is told.
fn window(text: &str, from: usize, to: usize, max: usize) -> (usize, usize) {
    if text.len() <= max {
        return (0, text.len());
    }
    let mut a = from.saturating_sub(max.saturating_sub(to - from) / 2);
    let mut b = (a + max).min(text.len());
    a = a.min(b.saturating_sub(max));
    while !text.is_char_boundary(a) {
        a += 1;
    }
    while !text.is_char_boundary(b) {
        b -= 1;
    }
    (a, b)
}

/// A field as drawn: its text and where things fall in it, bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub text: String,
    pub caret: usize,
    pub selection: Option<(usize, usize)>,
    /// What an input method is composing, underlined.
    pub composing: Option<(usize, usize)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(e: &mut Editor, s: &str) {
        for c in s.chars() {
            e.key(&c.to_string(), Some(&c.to_string()), false, false, false);
        }
    }

    fn key(e: &mut Editor, name: &str) -> Outcome {
        e.key(name, None, false, false, false)
    }

    #[test]
    fn shift_delete_with_nothing_selected_is_left_to_others() {
        let mut e = Editor::default();
        e.set_text("abc");
        e.move_to(1, false);
        assert!(!e.key("Delete", None, false, true, false).used);
        assert!(e.key("Delete", None, false, false, false).used);
        assert_eq!(e.text(), "ac");
        e.select_all();
        assert!(e.key("Delete", None, false, true, false).used);
        assert_eq!(e.text(), "");
    }

    #[test]
    fn a_rename_starts_with_the_name_and_not_its_ending() {
        for (text, stem) in [("photo.jpg", "photo"), ("a.tar.gz", "a"), (".profile", ".profile"), ("README", "README"), ("v1.2.zip", "v1.2"), ("x.gz", "x")] {
            let mut e = Editor::default();
            e.set_text(text);
            e.select_stem();
            assert_eq!(e.selected(), stem, "{text}");
        }
    }

    #[test]
    fn typing_moving_and_erasing() {
        let mut e = Editor::default();
        typed(&mut e, "héllo");
        assert_eq!((e.text(), e.caret()), ("héllo", 6));
        key(&mut e, "Left");
        key(&mut e, "Left");
        key(&mut e, "BackSpace");
        assert_eq!(e.text(), "hélo", "the second l went");
        key(&mut e, "BackSpace");
        assert_eq!((e.text(), e.caret()), ("hlo", 1), "a two-byte letter goes whole");
        key(&mut e, "End");
        assert_eq!(e.caret(), 3);
        assert!(!key(&mut e, "Escape").used, "Escape is not the field's");
        assert!(key(&mut e, "Return").submit);
    }

    #[test]
    fn words_and_selection() {
        let mut e = Editor::default();
        typed(&mut e, "one two  three");
        e.key("Left", None, true, false, false);
        assert_eq!(e.caret(), 9, "back to the start of three");
        e.key("Left", None, true, true, false);
        assert_eq!(e.selected(), "two  ");
        typed(&mut e, "2 ");
        assert_eq!(e.text(), "one 2 three");
        e.key("BackSpace", None, true, false, false);
        assert_eq!(e.text(), "one three", "the word before the caret, and its space");
        e.key("a", None, true, false, false);
        let out = e.key("x", None, true, false, false);
        assert_eq!((out.copy.as_deref(), e.text()), (Some("one three"), ""));
    }

    #[test]
    fn a_word_undoes_as_one() {
        let mut e = Editor::default();
        typed(&mut e, "hello world");
        e.key("z", None, true, false, false);
        assert_eq!(e.text(), "hello", "the space and the word after it are one step");
        e.key("z", None, true, false, false);
        assert_eq!(e.text(), "");
        e.key("z", None, true, true, false);
        assert_eq!(e.text(), "hello");
        key(&mut e, "BackSpace");
        key(&mut e, "BackSpace");
        e.key("z", None, true, false, false);
        assert_eq!(e.text(), "hello", "both erasures were one step");
    }

    #[test]
    fn a_secret_is_drawn_as_dots_and_never_copied() {
        let mut e = Editor::default();
        typed(&mut e, "pà");
        e.select_all();
        assert_eq!(e.key("c", None, true, false, true).copy, None);
        let d = e.display(true);
        assert_eq!((d.text.as_str(), d.selection), ("••", Some((0, 6))));
        assert_eq!(e.from_display(3, true), 1);
    }

    #[test]
    fn pasted_lines_become_one() {
        let mut e = Editor::default();
        e.insert("a\nb\r\nc");
        assert_eq!(e.text(), "a b c");
    }

    #[test]
    fn presses_place_and_select() {
        let mut e = Editor::default();
        typed(&mut e, "alpha beta");
        let t = Instant::now();
        e.press(7, false, t);
        assert_eq!((e.caret(), e.selection()), (7, None));
        e.press(7, false, t + Duration::from_millis(100));
        assert_eq!(e.selected(), "beta");
        e.press(7, false, t + Duration::from_millis(200));
        assert_eq!(e.selected(), "alpha beta");
        e.press(2, false, t + Duration::from_secs(2));
        e.drag(8);
        assert_eq!(e.selected(), "pha be");
    }

    #[test]
    fn several_lines_are_kept_and_return_makes_one_more() {
        let mut e = Editor::default();
        e.set_lines(true);
        e.insert("a\r\nb\rc");
        assert_eq!(e.text(), "a\nb\nc");
        let out = key(&mut e, "Return");
        assert!(out.used && out.changed && !out.submit);
        assert_eq!(e.text(), "a\nb\nc\n");
        assert!(e.key("Return", None, true, false, false).submit, "Ctrl+Return submits");
        assert!(!key(&mut e, "Tab").used, "Tab goes on until it is told what to type");
        e.set_tab("  ".into());
        key(&mut e, "Tab");
        assert_eq!(e.text(), "a\nb\nc\n  ");
        assert!(!e.key("ISO_Left_Tab", None, false, true, false).used);
        let t = Instant::now();
        for i in 0..3 {
            e.press(2, false, t + Duration::from_millis(100 * i));
        }
        assert_eq!(e.selected(), "b", "a third press takes the line, not the text");
    }

    #[test]
    fn a_text_set_from_outside_leaves_the_caret_by_what_it_was_in() {
        let mut e = Editor::default();
        e.set_lines(true);
        e.set_text("one\ntwo\nthree");
        assert_eq!(e.caret(), 0, "a page opens at its start");
        assert!(!e.undo(), "opening it is no step to undo");
        e.move_to(9, false);
        e.set_text("zero\none\ntwo\nthree");
        assert_eq!(&e.text()[e.caret()..], "hree");
        assert!(e.undo());
        assert_eq!((e.text(), e.caret()), ("one\ntwo\nthree", 9));
        assert!(e.redo());
        assert_eq!(&e.text()[e.caret()..], "hree");
    }

    #[test]
    fn a_character_of_several_parts_is_one() {
        let mut e = Editor::default();
        typed(&mut e, "a");
        e.insert("e\u{301}👩‍👩‍👧");
        key(&mut e, "Left");
        assert_eq!(&e.text()[e.caret()..], "👩‍👩‍👧");
        key(&mut e, "Left");
        assert_eq!(e.caret(), 1);
        key(&mut e, "Delete");
        assert_eq!(e.text(), "a👩‍👩‍👧");
    }

    /// Whatever is done, undone and done again: the text is what it was at
    /// each step, and what is told as changed turns one into the other.
    #[test]
    fn every_change_is_told_and_undone() {
        let mut seed = 7u64;
        let mut dice = move |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let mut e = Editor::default();
        e.set_lines(true);
        let mut told = String::new();
        for round in 0..4000 {
            let at = dice(e.text().len() + 1);
            match dice(9) {
                0 => e.insert("é\n"),
                1 => typed(&mut e, "ab"),
                2 => _ = key(&mut e, "BackSpace"),
                3 => _ = key(&mut e, "Delete"),
                4 => e.move_to(e.boundary(at), dice(2) == 0),
                5 => _ = e.undo(),
                6 => _ = e.redo(),
                7 => _ = e.key("BackSpace", None, true, false, false),
                _ => {
                    let mut t = e.text().to_owned();
                    t.insert_str(e.boundary(at), "x\ny");
                    e.set_text(&t);
                }
            }
            if e.text().len() > 300 {
                e.select_all();
                key(&mut e, "Delete");
            }
            // Asked for now and then, so that several come as one.
            if dice(3) == 0 {
                if let Some(c) = e.take_changed() {
                    told.replace_range(c.from..c.old_to, &e.text()[c.from..c.new_to]);
                }
                assert_eq!(told, e.text(), "round {round}");
            }
        }
        let last = e.text().to_owned();
        let mut steps = 0;
        while e.undo() {
            steps += 1;
        }
        assert!(steps > 50);
        while e.redo() {}
        assert_eq!(e.text(), last);
    }

    #[test]
    fn an_input_method_is_told_a_stretch_around_the_caret() {
        assert_eq!(window("short", 2, 2, 4000), (0, 5));
        let long = "é".repeat(5000); // 10000 bytes
        let (a, b) = window(&long, 6000, 6000, 4000);
        assert!(b - a <= 4000 && a <= 6000 && 6000 <= b, "{a}..{b}");
        assert!(long.is_char_boundary(a) && long.is_char_boundary(b));
        let (a, b) = window(&long, 10000, 10000, 4000);
        assert_eq!(b, 10000);
        assert!(b - a <= 4000);
        let mut e = Editor::default();
        e.set_text(&long);
        e.move_to(6000, false);
        let (text, caret, anchor) = e.surrounding(4000);
        assert!(text.len() <= 4000 && caret == anchor && caret <= text.len());
    }

    #[test]
    fn composing_sits_at_the_caret() {
        let mut e = Editor::default();
        typed(&mut e, "ab");
        key(&mut e, "Left");
        e.set_preedit(Some(("にほ".into(), Some(3))));
        let d = e.display(false);
        assert_eq!((d.text.as_str(), d.caret, d.composing), ("aにほb", 4, Some((1, 7))));
        e.set_preedit(None);
        e.insert("日本");
        assert_eq!(e.text(), "a日本b");
    }
}
