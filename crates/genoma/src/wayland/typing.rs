//! `@genoma/typing`: the input method and the virtual keyboard, bound once
//! an interface requires it; what it asked is sent at the end of each turn.

use std::{fs::File, os::fd::AsFd, os::unix::fs::FileExt, rc::Rc, time::Instant};

use genoma_services::typing::{Follows, Mods, Request, Typing, Wanted, back, parts};
use smithay_client_toolkit::{
    dispatch2::Dispatch2,
    reexports::{
        client::{Connection, Proxy, QueueHandle, protocol::wl_seat::WlSeat},
        protocols::wp::text_input::zv3::client::zwp_text_input_v3::{ContentHint, ContentPurpose},
        protocols_misc::{
            zwp_input_method_v2::client::{
                zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
                zwp_input_method_v2::{self, ZwpInputMethodV2},
            },
            zwp_virtual_keyboard_v1::client::{
                zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
            },
        },
    },
    seat::keyboard::Keysym,
};

use super::{
    App, Ignore,
    keys::{self, Table},
};

/// As much as a message may carry, with room for the rest of it.
const MESSAGE: usize = 4000;

pub(super) struct Tm {
    service: Rc<Typing>,
    methods: Option<ZwpInputMethodManagerV2>,
    keyboards: Option<ZwpVirtualKeyboardManagerV1>,
    method: Option<ZwpInputMethodV2>,
    /// How many times it said `done`: what it is answered with.
    serial: u32,
    /// Something is shown in the field as not decided yet.
    composing: bool,
    /// What it said since the last `done`, and the caret's own numbers.
    coming: Coming,
    /// The keyboard with the person's own keymap, and which it was given.
    own: Option<(ZwpVirtualKeyboardV1, u32)>,
    /// The keyboard whose keymap is made for what theirs has not.
    other: Option<ZwpVirtualKeyboardV1>,
    /// Down until told up: whose, the key, its name.
    held: Vec<(ZwpVirtualKeyboardV1, u32, String)>,
    since: Instant,
}

/// The person's keymap, kept from the start: it is told before anything asks.
#[derive(Default)]
pub(super) struct Layouts {
    text: String,
    /// Which one it is, counting.
    turn: u32,
    table: Option<Table>,
    pub(super) group: u32,
}

impl Layouts {
    pub(super) fn told(&mut self, keymap: String) {
        // Another program's keyboard typing hands its keymap round; ours is
        // known, and is not theirs.
        if !keys::is_made(&keymap) && keymap != self.text {
            self.text = keymap;
            self.turn += 1;
            self.table = None;
        }
    }
}

#[derive(Default)]
struct Coming {
    active: bool,
    text: String,
    caret: usize,
    anchor: usize,
    wanted: Wanted,
}

/// The input method's events.
struct MethodData;

impl App {
    /// Binds the two protocols for `service`, once.
    pub fn start_typing(&mut self, service: Rc<Typing>) {
        if self.tm.is_some() {
            return;
        }
        let methods = self.globals.bind::<ZwpInputMethodManagerV2, _, _>(&self.qh, 1..=1, Ignore).ok();
        let keyboards = self.globals.bind::<ZwpVirtualKeyboardManagerV1, _, _>(&self.qh, 1..=1, Ignore).ok();
        service.can_follow.set(methods.is_some());
        service.can_press.set(keyboards.is_some());
        self.tm = Some(Tm {
            service,
            methods,
            keyboards,
            method: None,
            serial: 0,
            composing: false,
            coming: Coming::default(),
            own: None,
            other: None,
            held: Vec::new(),
            since: Instant::now(),
        });
    }

    /// Fields followed or not, as asked, and what was asked since sent.
    pub fn sync_typing(&mut self) {
        let Some(tm) = self.tm.as_mut() else { return };
        let follow = tm.service.follow.get_untracked().unwrap_or_default();
        let follows = tm.service.follows.get_untracked().unwrap_or_default();
        if !follow && follows != Follows::No {
            if let Some(m) = tm.method.take() {
                m.destroy();
            }
            tm.service.wanted.set(None);
            tm.service.follows.set(Follows::No);
            let _ = self.conn.flush();
        }
        let requests = tm.service.take();
        let seat = self.seat.clone().or_else(|| self.seats.seats().next());
        let Some(seat) = seat else { return };
        if follow
            && follows == Follows::No
            && let Some(methods) = &tm.methods
        {
            tm.method = Some(methods.get_input_method(&seat, &self.qh, MethodData));
            (tm.serial, tm.coming) = (0, Coming::default());
            tm.service.follows.set(Follows::Yes);
            let _ = self.conn.flush();
        }
        if requests.is_empty() {
            return;
        }
        for request in requests {
            tm.send(request, &seat, &self.qh, &mut self.layouts);
        }
        let _ = self.conn.flush();
    }
}

impl Tm {
    /// The input method, while a field wants text from it.
    fn asked(&self) -> Option<&ZwpInputMethodV2> {
        self.method.as_ref().filter(|_| self.coming.active)
    }

    fn send(&mut self, request: Request, seat: &WlSeat, qh: &QueueHandle<App>, layouts: &mut Layouts) {
        match request {
            Request::Text(text) => match self.asked() {
                Some(m) => {
                    for part in parts(&text, MESSAGE) {
                        m.commit_string(part.to_owned());
                        m.commit(self.serial);
                    }
                    // Its program tells it a moment later; what follows in
                    // the same breath counts on it now.
                    self.coming.wanted.before.push_str(&text);
                    self.coming.wanted.selected.clear();
                    self.composing = false;
                }
                None => {
                    let syms: Vec<Keysym> = text.replace("\r\n", "\n").chars().map(keys::of_char).filter(|s| s.raw() != 0).collect();
                    self.press(&syms, Mods::default(), seat, qh, layouts);
                }
            },
            Request::Compose(text) => {
                if let Some(m) = self.asked() {
                    let text = parts(&text, MESSAGE).first().copied().unwrap_or_default();
                    m.set_preedit_string(text.to_owned(), text.len() as i32, text.len() as i32);
                    m.commit(self.serial);
                    self.composing = !text.is_empty();
                }
            }
            Request::Erase(n) => {
                // What is not decided goes first, by itself: some programs
                // erase nothing under it.
                if std::mem::take(&mut self.composing)
                    && let Some(m) = self.asked()
                {
                    m.set_preedit_string(String::new(), 0, 0);
                    m.commit(self.serial);
                }
                // By the text told, when it is told; else as a hand would.
                let told = self.asked().filter(|_| self.coming.wanted.selected.is_empty()).and_then(|m| Some((m, back(&self.coming.wanted.before, n)?)));
                match told {
                    Some((m, bytes)) if n > 0 => {
                        m.delete_surrounding_text(bytes as u32, 0);
                        m.commit(self.serial);
                        let left = self.coming.wanted.before.len() - bytes;
                        self.coming.wanted.before.truncate(left);
                    }
                    _ => self.press(&vec![Keysym::BackSpace; n.min(MOST_ERASED) as usize], Mods::default(), seat, qh, layouts),
                }
            }
            Request::Key(name, mods, None) => match keys::named(&name) {
                Some(sym) => self.press(&[sym], mods, seat, qh, layouts),
                None => log::warn!("typing: no key is called {name:?}"),
            },
            Request::Key(name, mods, Some(true)) => {
                if self.held.iter().any(|h| h.2 == name) {
                    return;
                }
                let Some(sym) = keys::named(&name) else {
                    log::warn!("typing: no key is called {name:?}");
                    return;
                };
                let Some((keyboard, strokes)) = self.keyboard_for(&[sym], seat, qh, layouts) else { return };
                let s = strokes[0];
                keyboard.modifiers(s.mods | mask(mods), 0, 0, s.group);
                keyboard.key(self.now(), s.code, 1);
                self.held.push((keyboard, s.code, name));
            }
            Request::Key(name, _, Some(false)) => {
                let now = self.now();
                let group = layouts.group;
                self.held.retain(|(keyboard, code, held)| {
                    if *held == name {
                        keyboard.key(now, *code, 0);
                        keyboard.modifiers(0, 0, 0, group);
                    }
                    *held != name
                });
            }
            Request::LetGo => {
                let now = self.now();
                for (keyboard, code, _) in self.held.drain(..) {
                    keyboard.key(now, code, 0);
                    keyboard.modifiers(0, 0, 0, layouts.group);
                }
            }
        }
    }

    /// Each of `syms` pressed and let go, in order.
    fn press(&mut self, syms: &[Keysym], mods: Mods, seat: &WlSeat, qh: &QueueHandle<App>, layouts: &mut Layouts) {
        let mut rest = syms;
        while !rest.is_empty() {
            // As much as one keymap has keys for.
            let mut seen: Vec<Keysym> = Vec::new();
            let mut n = 0;
            for s in rest {
                if !seen.contains(s) {
                    if seen.len() == keys::MOST {
                        break;
                    }
                    seen.push(*s);
                }
                n += 1;
            }
            let (now, later) = rest.split_at(n);
            rest = later;
            let Some((keyboard, strokes)) = self.keyboard_for(now, seat, qh, layouts) else { return };
            let mut told = None;
            for s in strokes {
                let wants = (s.mods | mask(mods), s.group);
                if told != Some(wants) {
                    keyboard.modifiers(wants.0, 0, 0, wants.1);
                    told = Some(wants);
                }
                let at = self.now();
                keyboard.key(at, s.code, 1);
                keyboard.key(at, s.code, 0);
            }
            keyboard.modifiers(0, 0, 0, layouts.group);
        }
    }

    /// The keyboard that has every one of `syms`, and their keys on it: the
    /// person's own keymap if it can, else one made for them.
    fn keyboard_for(&mut self, syms: &[Keysym], seat: &WlSeat, qh: &QueueHandle<App>, layouts: &mut Layouts) -> Option<(ZwpVirtualKeyboardV1, Vec<keys::Stroke>)> {
        let keyboards = self.keyboards.as_ref()?;
        if layouts.table.is_none() && !layouts.text.is_empty() {
            layouts.table = Table::read(&layouts.text);
        }
        let own: Option<Vec<keys::Stroke>> = layouts.table.as_ref().and_then(|t| syms.iter().map(|s| t.find(*s, layouts.group)).collect());
        if let Some(strokes) = own {
            if self.own.as_ref().is_none_or(|(_, turn)| *turn != layouts.turn) {
                let keyboard = match self.own.take() {
                    Some((k, _)) => k,
                    None => keyboards.create_virtual_keyboard(seat, qh, Ignore),
                };
                hand(&keyboard, &layouts.text)?;
                self.own = Some((keyboard, layouts.turn));
            }
            return self.own.as_ref().map(|(k, _)| (k.clone(), strokes));
        }
        let mut distinct: Vec<Keysym> = Vec::new();
        for s in syms {
            if !distinct.contains(s) {
                distinct.push(*s);
            }
        }
        let (keymap, codes) = keys::made(&distinct);
        let strokes = syms.iter().filter_map(|s| distinct.iter().position(|d| d == s)).map(|i| keys::Stroke { code: codes[i], mods: 0, group: 0 }).collect();
        // A new one each time: a key still held on the last would be another
        // key under the new keymap.
        if let Some(old) = self.other.take()
            && !self.held.iter().any(|h| h.0 == old)
        {
            old.destroy();
        }
        let keyboard = keyboards.create_virtual_keyboard(seat, qh, Ignore);
        hand(&keyboard, &keymap)?;
        self.other = Some(keyboard.clone());
        Some((keyboard, strokes))
    }

    fn now(&self) -> u32 {
        self.since.elapsed().as_millis() as u32
    }
}

/// More than this erased at once is a mistake.
const MOST_ERASED: u32 = 1000;

fn mask(m: Mods) -> u32 {
    [(m.shift, keys::SHIFT), (m.ctrl, keys::CTRL), (m.alt, keys::ALT), (m.logo, keys::LOGO)].into_iter().filter(|(on, _)| *on).map(|(_, bit)| bit).sum()
}

/// Gives a keyboard its keymap, in a memory file with a nul at its end.
fn hand(keyboard: &ZwpVirtualKeyboardV1, keymap: &str) -> Option<()> {
    let write = || -> std::io::Result<File> {
        let file = File::from(rustix::fs::memfd_create("genoma-keymap", rustix::fs::MemfdFlags::CLOEXEC)?);
        file.write_all_at(keymap.as_bytes(), 0)?;
        file.write_all_at(&[0], keymap.len() as u64)?;
        Ok(file)
    };
    match write() {
        Ok(file) => {
            keyboard.keymap(1, file.as_fd(), keymap.len() as u32 + 1);
            Some(())
        }
        Err(e) => {
            log::warn!("typing: no keymap: {e}");
            None
        }
    }
}

impl Dispatch2<ZwpInputMethodV2, App> for MethodData {
    fn event(&self, app: &mut App, method: &ZwpInputMethodV2, event: zwp_input_method_v2::Event, _: &Connection, _: &QueueHandle<App>) {
        use zwp_input_method_v2::Event as E;
        let Some(tm) = app.tm.as_mut() else { return };
        // One let go still speaks for a moment.
        if tm.method.as_ref().is_none_or(|m| m.id() != method.id()) {
            return;
        }
        let c = &mut tm.coming;
        match event {
            E::Activate => {
                *c = Coming { active: true, ..Coming::default() };
                tm.composing = false;
            }
            E::Deactivate => *c = Coming::default(),
            E::SurroundingText { text, cursor, anchor } => (c.text, c.caret, c.anchor) = (text, cursor as usize, anchor as usize),
            E::ContentType { hint, purpose } => {
                let hint = hint.into_result().unwrap_or(ContentHint::None);
                let purpose = purpose.into_result().unwrap_or(ContentPurpose::Normal);
                c.wanted.purpose = purpose_name(purpose);
                c.wanted.secret = hint.intersects(ContentHint::HiddenText | ContentHint::SensitiveData) || matches!(purpose, ContentPurpose::Password | ContentPurpose::Pin);
                c.wanted.multiline = hint.contains(ContentHint::Multiline);
            }
            E::Done => {
                tm.serial = tm.serial.wrapping_add(1);
                let wanted = c.active.then(|| {
                    let (from, to) = (c.caret.min(c.anchor), c.caret.max(c.anchor));
                    let cut = |a: usize, b: usize| c.text.get(a..b).unwrap_or_default().to_owned();
                    c.wanted.before = cut(0, from);
                    c.wanted.selected = cut(from, to);
                    c.wanted.after = cut(to, c.text.len());
                    if c.wanted.purpose.is_empty() {
                        c.wanted.purpose = "normal";
                    }
                    c.wanted.clone()
                });
                let service = tm.service.clone();
                if service.wanted.get_untracked().as_ref() != Some(&wanted) {
                    service.wanted.set(wanted);
                }
            }
            E::Unavailable => {
                log::info!("typing: another input method is running");
                method.destroy();
                tm.method = None;
                tm.coming = Coming::default();
                let service = tm.service.clone();
                service.follows.set(Follows::Taken);
                service.wanted.set(None);
            }
            _ => {}
        }
    }
}

fn purpose_name(p: ContentPurpose) -> &'static str {
    match p {
        ContentPurpose::Digits => "digits",
        ContentPurpose::Number => "number",
        ContentPurpose::Phone => "phone",
        ContentPurpose::Url => "url",
        ContentPurpose::Email => "email",
        ContentPurpose::Name => "name",
        ContentPurpose::Password => "password",
        ContentPurpose::Pin => "pin",
        ContentPurpose::Date => "date",
        ContentPurpose::Time => "time",
        ContentPurpose::Datetime => "datetime",
        ContentPurpose::Terminal => "terminal",
        _ => "normal",
    }
}

