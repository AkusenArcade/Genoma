//! Which key, with which modifiers, types what: the person's own keymap read
//! backwards, and a keymap made for what theirs has not.
//!
//! Theirs first, always: a program that keeps the keymap it started with
//! (Electron's do), or that goes by the key and not by its letter, is told
//! what a hand on the keyboard would have told it.

use std::collections::HashMap;

use smithay_client_toolkit::seat::keyboard::Keysym;
use xkbcommon::xkb;

/// Keys the kernel numbers, and the keymaps 8 more.
const OFFSET: u32 = 8;
/// The mark of a keymap made here: the name of its first key.
const MARK: &str = "<G000>";
/// The keys that type a letter, a figure or a sign on every keyboard: the
/// only ones given a character. Some programs (Electron's) go by the key
/// before its letter, and an "@" on the Backspace key erases.
const PRINTING: [std::ops::RangeInclusive<u32>; 4] = [2..=13, 16..=27, 30..=41, 43..=53];
/// The others, where every keyboard has them.
const FIXED: [(Keysym, u32); 14] = [
    (Keysym::Escape, 1),
    (Keysym::BackSpace, 14),
    (Keysym::Tab, 15),
    (Keysym::Return, 28),
    (Keysym::space, 57),
    (Keysym::Home, 102),
    (Keysym::Up, 103),
    (Keysym::Page_Up, 104),
    (Keysym::Left, 105),
    (Keysym::Right, 106),
    (Keysym::End, 107),
    (Keysym::Down, 108),
    (Keysym::Page_Down, 109),
    (Keysym::Delete, 111),
];
/// As many different ones as a keymap made here has keys for.
pub const MOST: usize = 47;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    /// As the kernel numbers it.
    pub code: u32,
    /// The modifiers its level needs.
    pub mods: u32,
    pub group: u32,
}

/// A keymap read backwards.
#[derive(Default)]
pub struct Table {
    strokes: HashMap<u32, Vec<Stroke>>,
}

/// The modifiers every keymap has, at places fixed by X11.
pub const SHIFT: u32 = 1;
pub const CTRL: u32 = 1 << 2;
pub const ALT: u32 = 1 << 3;
pub const LOGO: u32 = 1 << 6;
const LEVEL3: u32 = 1 << 7;

impl Table {
    pub fn read(keymap: &str) -> Option<Table> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_string(&context, keymap.to_owned(), xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS)?;
        let mut strokes: HashMap<u32, Vec<Stroke>> = HashMap::new();
        let mut state = xkb::State::new(&keymap);
        for group in 0..keymap.num_layouts() {
            // The keys a keyboard has before the ones only a remote or a
            // rare one does; among them, the plainest way first.
            let (first, last) = (keymap.min_keycode().raw().max(OFFSET), keymap.max_keycode().raw());
            let common = OFFSET + 127;
            for codes in [first..=last.min(common), (common + 1).max(first)..=last] {
                for mods in [0, SHIFT, LEVEL3, SHIFT | LEVEL3] {
                    state.update_mask(mods, 0, 0, 0, 0, group);
                    for code in codes.clone() {
                        let sym = state.key_get_one_sym(xkb::Keycode::new(code)).raw();
                        if sym == 0 {
                            continue;
                        }
                        let known = strokes.entry(sym).or_default();
                        if !known.iter().any(|s| s.group == group) {
                            known.push(Stroke { code: code - OFFSET, mods, group });
                        }
                    }
                }
            }
        }
        Some(Table { strokes })
    }

    /// The key for `sym` in the layout in use, else in another of the
    /// keymap's.
    pub fn find(&self, sym: Keysym, group: u32) -> Option<Stroke> {
        let known = self.strokes.get(&sym.raw())?;
        known.iter().find(|s| s.group == group).or(known.first()).copied()
    }
}

/// The keysym of a character: a line's end is Return, a tab Tab.
pub fn of_char(c: char) -> Keysym {
    match c {
        '\n' | '\r' => Keysym::Return,
        '\t' => Keysym::Tab,
        c => xkb::utf32_to_keysym(c as u32),
    }
}

/// The keysym an xkb name says, or a single character does.
pub fn named(name: &str) -> Option<Keysym> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(of_char(c)).filter(|s| s.raw() != 0);
    }
    // A C string: a name with a nul in it is no name.
    if name.contains('\0') {
        return None;
    }
    Some(xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS)).filter(|s| s.raw() != 0)
}

/// Whether a keymap told to us is one of ours, come back.
pub fn is_made(keymap: &str) -> bool {
    keymap.contains(MARK)
}

/// A keymap with a key for each of `syms`, at most [`MOST`] different ones,
/// and those keys in their order.
pub fn made(syms: &[Keysym]) -> (String, Vec<u32>) {
    let (mut codes, mut keys) = (String::new(), String::new());
    let mut free = PRINTING.into_iter().flatten();
    let mut given = Vec::new();
    for (i, s) in syms.iter().enumerate() {
        let fixed = FIXED.iter().find(|(f, _)| f == s).map(|(_, code)| *code);
        let Some(code) = fixed.or_else(|| free.next()) else { break };
        given.push(code);
        codes += &format!("<G{i:03}> = {};\n", code + OFFSET);
        keys += &format!("key <G{i:03}> {{ [ {} ] }};\n", xkb::keysym_get_name(*s));
    }
    let text = format!(
        "xkb_keymap {{\nxkb_keycodes \"genoma\" {{ minimum = 8; maximum = 255;\n{codes}}};\nxkb_types \"genoma\" {{ include \"complete\" }};\nxkb_compatibility \"genoma\" {{ include \"complete\" }};\nxkb_symbols \"genoma\" {{\n{keys}}};\n}};\n"
    );
    (text, given)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(names: &str) -> Table {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(&context, "", "", names, "", None, xkb::KEYMAP_COMPILE_NO_FLAGS).unwrap();
        Table::read(&keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)).unwrap()
    }

    #[test]
    fn a_letter_is_the_key_a_hand_would_press() {
        let it = layout("it");
        assert_eq!(it.find(of_char('a'), 0), Some(Stroke { code: 30, mods: 0, group: 0 }));
        assert_eq!(it.find(of_char('A'), 0), Some(Stroke { code: 30, mods: SHIFT, group: 0 }));
        assert_eq!(it.find(of_char('è'), 0), Some(Stroke { code: 26, mods: 0, group: 0 }));
        assert_eq!(it.find(of_char('€'), 0), Some(Stroke { code: 18, mods: LEVEL3, group: 0 }));
        assert_eq!(it.find(of_char('\n'), 0).map(|s| s.code), Some(28));
        assert_eq!(it.find(of_char('ж'), 0), None);
    }

    #[test]
    fn a_letter_only_another_layout_has_is_typed_in_that_one() {
        let both = layout("us,ru");
        assert_eq!(both.find(of_char('ж'), 0).map(|s| s.group), Some(1));
        assert_eq!(both.find(of_char('a'), 1).map(|s| s.group), Some(0));
        assert_eq!(both.find(Keysym::Return, 1).map(|s| s.group), Some(1));
    }

    #[test]
    fn the_keymap_made_types_what_it_was_made_for() {
        let syms: Vec<Keysym> = "é漢👍\n".chars().map(of_char).collect();
        let (text, codes) = made(&syms);
        assert_eq!(codes, [2, 3, 4, 28], "a character on a key that prints, Return on its own");
        assert!(is_made(&text));
        let table = Table::read(&text).expect("a keymap xkb takes");
        for (code, s) in codes.iter().zip(&syms) {
            assert_eq!(table.find(*s, 0), Some(Stroke { code: *code, mods: 0, group: 0 }));
        }
        // And known for ours when a compositor hands it on.
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let again = xkb::Keymap::new_from_string(&context, text, xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS).unwrap();
        assert!(is_made(&again.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)));
    }

    #[test]
    fn there_is_a_key_for_as_many_as_it_says() {
        let syms: Vec<Keysym> = ('\u{4e00}'..).take(MOST).map(of_char).collect();
        assert_eq!(made(&syms).1.len(), MOST);
    }

    #[test]
    fn names_are_xkbs_or_the_character() {
        assert_eq!(named("BackSpace"), Some(Keysym::BackSpace));
        assert_eq!(named("c"), Some(Keysym::c));
        assert_eq!(named("€"), Some(of_char('€')));
        assert_eq!(named("Nothing"), None);
        assert_eq!(named(""), None);
    }
}
