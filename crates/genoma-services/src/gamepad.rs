//! Game controllers (`@genoma/gamepad`), read from the kernel's own event
//! devices (`/dev/input/event*`), which logind lets the person at the seat
//! open: no library, no helper, no thread.
//!
//! No compositor stands between a controller and who reads it: every program
//! that has it open hears every button, a shell behind a game included. So
//! it is heard only while the interface has the keyboard ([`Gamepad::focus`])
//! unless asked otherwise, and then only its buttons ([`Listen::Always`]):
//! a stick never lies quite still, and would wake the loop all day.
//!
//! Everything waits on one descriptor ([`Gamepad::fd`]): the devices heard,
//! the folder they appear in, and the timer of a direction held. The runtime
//! watches it and calls [`Gamepad::ready`].
//!
//! Buttons are named by where they are, not by what is printed on them. A
//! controller the kernel has a driver for (Xbox, PlayStation, Nintendo,
//! Steam, and what passes for one of them) follows its gamepad rules. One
//! made for a PlayStation 4 or a Nintendo console it has none for (fight
//! sticks, leverless boxes) is known by its shape; one that only calls itself a joystick is left
//! alone.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs::File,
    io::Read,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
        unix::fs::OpenOptionsExt,
    },
    path::{Path, PathBuf},
    time::Duration,
};

use genoma_core::reactive::{Signal, batch};
use rustix::{
    event::epoll,
    fs::inotify,
    time::{Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create, timerfd_settime},
};

const DIR: &str = "/dev/input";

/// Every button, by its place; a `Button` is an index here.
pub const BUTTONS: [&str; 17] = [
    "south", "east", "west", "north", "left_bumper", "right_bumper", "left_trigger", "right_trigger", "select", "start", "guide", "left_stick",
    "right_stick", "up", "down", "left", "right",
];
pub type Button = usize;
const SOUTH: Button = 0;
const EAST: Button = 1;
const LEFT_TRIGGER: Button = 6;
const RIGHT_TRIGGER: Button = 7;
const UP: Button = 13;

/// The left stick's x and y, the right's, the left trigger, the right.
/// Sticks from -1 to 1, right and down positive; triggers from 0 to 1.
pub type Axes = [f32; 6];
pub const AXES: [&str; 6] = ["left_x", "left_y", "right_x", "right_y", "left_trigger", "right_trigger"];

/// Within this much of its middle a stick is still.
const DEAD: f32 = 0.15;
/// How far a trigger is a press, and how far back it is let go.
const PULLED: (f32, f32) = (0.5, 0.35);
/// The same for a stick held to a side.
const STEERED: (f32, f32) = (0.6, 0.4);
/// A direction held goes on by itself after this long, then this often.
const REPEAT: (Duration, Duration) = (Duration::from_millis(400), Duration::from_millis(100));

#[derive(Clone, Debug, PartialEq)]
pub struct Pad {
    /// Its own for as long as it stays connected.
    pub id: u32,
    pub name: String,
    /// Whose letters are on its buttons: "xbox", "playstation", "nintendo",
    /// "steam" or "other".
    pub kind: &'static str,
    /// Made by Steam in the image of a real one.
    virtual_: bool,
}

/// A button pressed or let go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Press {
    pub pad: u32,
    pub button: Button,
    pub down: bool,
}

/// What a controller says as a keyboard would: a direction, the button that
/// confirms, the one that goes back. `code` is no keyboard's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    pub name: &'static str,
    pub down: bool,
    pub code: u32,
}

/// When controllers are heard.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Listen {
    /// While the interface has the keyboard.
    #[default]
    Focused,
    /// Then, and their buttons at any other time.
    Always,
    Never,
}

pub struct Gamepad {
    pub pads: Signal<Vec<Pad>>,
    /// The one used last: whose buttons to draw.
    pub used: Signal<Option<u32>>,
    pub press: Signal<Option<Press>>,
    axes: Signal<BTreeMap<u32, Axes>>,
    /// Directions, confirm and back go where the keyboard's keys do.
    pub navigates: Cell<bool>,
    listen: Cell<Listen>,
    focused: Cell<bool>,
    inner: RefCell<Option<Inner>>,
}

impl Default for Gamepad {
    fn default() -> Self {
        Gamepad {
            pads: Signal::new(Vec::new()),
            used: Signal::new(None),
            press: Signal::new(None),
            axes: Signal::new(BTreeMap::new()),
            navigates: Cell::new(true),
            listen: Cell::default(),
            focused: Cell::new(false),
            inner: RefCell::new(None),
        }
    }
}

/// How much of a controller is heard.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hearing {
    Nothing,
    Buttons,
    All,
}

struct Inner {
    epoll: OwnedFd,
    inotify: OwnedFd,
    timer: OwnedFd,
    devices: BTreeMap<u32, Device>,
    next: u32,
    hearing: Hearing,
    /// The direction being held, and by which controller.
    held: Option<(u32, Button)>,
}

struct Device {
    path: PathBuf,
    file: File,
    pad: Pad,
    layout: Layout,
}

const INOTIFY: u64 = u64::MAX;
const TIMER: u64 = u64::MAX - 1;

impl Gamepad {
    /// Finds the controllers there are and waits for others. The descriptor
    /// to watch, once.
    pub fn start(&self) -> std::io::Result<OwnedFd> {
        let epoll = epoll::create(epoll::CreateFlags::CLOEXEC)?;
        let inotify = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC)?;
        // Made before it may be opened: udev lets the seat in a moment later,
        // which is a change of its attributes.
        inotify::add_watch(&inotify, DIR, inotify::WatchFlags::CREATE | inotify::WatchFlags::ATTRIB | inotify::WatchFlags::DELETE)?;
        let timer = timerfd_create(TimerfdClockId::Monotonic, TimerfdFlags::NONBLOCK | TimerfdFlags::CLOEXEC)?;
        epoll::add(&epoll, &inotify, epoll::EventData::new_u64(INOTIFY), epoll::EventFlags::IN)?;
        epoll::add(&epoll, &timer, epoll::EventData::new_u64(TIMER), epoll::EventFlags::IN)?;
        let watched = epoll.try_clone()?;
        *self.inner.borrow_mut() = Some(Inner { epoll, inotify, timer, devices: BTreeMap::new(), next: 1, hearing: Hearing::Nothing, held: None });
        let mut names: Vec<PathBuf> = std::fs::read_dir(DIR)?.flatten().map(|e| e.path()).collect();
        names.sort();
        for path in names {
            self.found(&path);
        }
        self.tell_pads();
        self.hear();
        Ok(watched)
    }

    /// Whether the interface has the keyboard now.
    pub fn focus(&self, on: bool) {
        if self.focused.replace(on) != on {
            self.hear();
        }
    }

    pub fn listen(&self, when: Listen) {
        self.listen.set(when);
        self.hear();
    }

    /// One controller's sticks and triggers, or the last used one's.
    pub fn axes(&self, pad: Option<u32>) -> Axes {
        let pad = pad.or_else(|| self.used.get());
        let all = self.axes.get();
        pad.and_then(|p| all.get(&p).copied()).unwrap_or_default()
    }

    /// Opens a device if it is a controller, and says whether it was one.
    fn found(&self, path: &Path) -> bool {
        let mut inner = self.inner.borrow_mut();
        let Some(inner) = inner.as_mut() else { return false };
        let event = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("event"));
        if !event || inner.devices.values().any(|d| d.path == path) {
            return false;
        }
        // A keyboard may not be opened, and that is as it should be.
        let Ok(file) = File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(path) else { return false };
        let Some((pad, layout)) = describe(&file, path, inner.next) else { return false };
        log::info!("controller {}: {} ({}), {}", pad.id, pad.name, pad.kind, path.display());
        let id = inner.next;
        inner.next += 1;
        inner.devices.insert(id, Device { path: path.to_owned(), file, pad, layout });
        true
    }

    /// Hears as much as it should now, and no more: a device not heard is
    /// not waited on, and one heard again starts from how it is.
    fn hear(&self) {
        let hearing = match (self.listen.get(), self.focused.get()) {
            (Listen::Never, _) | (Listen::Focused, false) => Hearing::Nothing,
            (_, true) => Hearing::All,
            (Listen::Always, false) => Hearing::Buttons,
        };
        let mut released = Vec::new();
        if let Some(inner) = self.inner.borrow_mut().as_mut() {
            if hearing == inner.hearing {
                return;
            }
            let was = std::mem::replace(&mut inner.hearing, hearing);
            let shown: Vec<u32> = inner.shown().map(|d| d.pad.id).collect();
            for (&id, d) in &mut inner.devices {
                let up = attend(&inner.epoll, id, d, was, hearing);
                if shown.contains(&id) {
                    released.push((id, up));
                }
            }
            inner.held = None;
            let _ = wait(&inner.timer, None);
        }
        if self.axes.get_untracked().is_some_and(|a| !a.is_empty()) {
            self.axes.set(BTreeMap::new());
        }
        for (id, up) in released {
            self.tell(id, up, None);
        }
    }

    /// As it was before an interface asked anything of it: another is being
    /// loaded.
    pub fn reset(&self) {
        self.navigates.set(true);
        self.listen(Listen::default());
    }

    fn tell_pads(&self) {
        let pads = {
            let inner = self.inner.borrow();
            let Some(inner) = inner.as_ref() else { return };
            inner.shown().map(|d| d.pad.clone()).collect::<Vec<_>>()
        };
        if self.pads.get_untracked().as_ref() == Some(&pads) {
            return;
        }
        batch(|| {
            if self.used.get_untracked().flatten().is_none_or(|u| !pads.iter().any(|p| p.id == u)) {
                self.used.set(pads.first().map(|p| p.id));
            }
            self.pads.set(pads);
        });
    }

    /// The descriptor has something: reads it all, tells who follows the
    /// signals, and gives what there is for the keyboard's focus, in order.
    pub fn ready(&self) -> Vec<Key> {
        let mut keys = Vec::new();
        let mut room = [epoll::Event { flags: epoll::EventFlags::empty(), data: epoll::EventData::new_u64(0) }; 16];
        let events: Vec<u64> = {
            let inner = self.inner.borrow();
            let Some(inner) = inner.as_ref() else { return keys };
            let n = epoll::wait(&inner.epoll, &mut room, Some(&Timespec { tv_sec: 0, tv_nsec: 0 })).unwrap_or(0);
            room[..n].iter().map(|e| e.data.u64()).collect()
        };
        for token in events {
            match token {
                INOTIFY => self.changed(&mut keys),
                TIMER => self.again(&mut keys),
                id => self.read(id as u32, &mut keys),
            }
        }
        if !self.navigates.get() {
            keys.clear();
        }
        keys
    }

    /// Controllers came or went.
    fn changed(&self, keys: &mut Vec<Key>) {
        let mut names = Vec::new();
        if let Some(inner) = self.inner.borrow().as_ref() {
            let mut room = [std::mem::MaybeUninit::uninit(); 4096];
            let mut reader = inotify::Reader::new(&inner.inotify, &mut room);
            while let Ok(e) = reader.next() {
                let Some(name) = e.file_name().and_then(|n| n.to_str().ok()) else { continue };
                names.push((Path::new(DIR).join(name), e.events().contains(inotify::ReadFlags::DELETE)));
            }
        }
        for (path, gone) in names {
            if gone {
                let id = self.inner.borrow().as_ref().and_then(|i| i.devices.iter().find(|(_, d)| d.path == path).map(|(id, _)| *id));
                if let Some(id) = id {
                    self.lost(id, keys);
                }
            } else if self.found(&path) {
                let mut inner = self.inner.borrow_mut();
                let Some(inner) = inner.as_mut() else { return };
                let (epoll, hearing) = (&inner.epoll, inner.hearing);
                if let Some((&id, d)) = inner.devices.iter_mut().next_back() {
                    attend(epoll, id, d, Hearing::Nothing, hearing);
                }
            }
        }
        self.tell_pads();
    }

    fn lost(&self, id: u32, keys: &mut Vec<Key>) {
        let presses = {
            let mut inner = self.inner.borrow_mut();
            let Some(inner) = inner.as_mut() else { return };
            // Its descriptor closed leaves the epoll by itself.
            let Some(mut d) = inner.devices.remove(&id) else { return };
            log::info!("controller {id} gone");
            let presses = d.layout.let_go();
            inner.steer(id, None, keys);
            for (button, down) in &presses {
                keys.extend(key_for(&d.pad, *button, *down));
            }
            presses
        };
        self.tell(id, presses, None);
        self.axes.update(|a| {
            let mut a = a.clone();
            a.remove(&id);
            a
        });
        self.tell_pads();
    }

    fn read(&self, id: u32, keys: &mut Vec<Key>) {
        let mut presses = Vec::new();
        let (mut gone, mut shown) = (false, true);
        let mut axes = None;
        {
            let mut inner = self.inner.borrow_mut();
            let Some(inner) = inner.as_mut() else { return };
            shown &= inner.shown().any(|d| d.pad.id == id);
            let hearing = inner.hearing;
            let Some(d) = inner.devices.get_mut(&id) else { return };
            let mut room = [0u8; EVENT * 64];
            loop {
                match d.file.read(&mut room) {
                    Ok(0) => {
                        gone = true;
                        break;
                    }
                    Ok(n) => {
                        for e in room[..n].chunks_exact(EVENT) {
                            let (kind, code, value) = event(e);
                            if (kind, code) == (EV_SYN, SYN_DROPPED) {
                                // Some were lost: how it is now says it all.
                                presses.extend(settle(&d.file, &mut d.layout));
                            } else {
                                d.layout.event(kind, code, value, &mut presses);
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => {
                        gone = true;
                        break;
                    }
                }
            }
            if shown && hearing == Hearing::All {
                axes = Some(d.layout.axes());
                let steer = d.layout.steer();
                for (button, down) in &presses {
                    keys.extend(key_for(&d.pad, *button, *down));
                }
                inner.steer(id, steer, keys);
            }
        }
        if shown {
            self.tell(id, presses, axes);
        }
        if gone {
            self.lost(id, keys);
        }
    }

    fn tell(&self, pad: u32, presses: Vec<(Button, bool)>, axes: Option<Axes>) {
        let known = self.pads.get_untracked().is_some_and(|p| p.iter().any(|p| p.id == pad));
        let moved = axes.is_some_and(|a| a.iter().any(|v| v.abs() > 0.5));
        if known && (moved || presses.iter().any(|p| p.1)) && self.used.get_untracked().flatten() != Some(pad) {
            self.used.set(Some(pad));
        }
        if let Some(a) = axes {
            // In hundredths: finer than a hand holds it, coarser than the
            // stick trembles.
            let a = a.map(|v| (v * 100.0).round() / 100.0);
            let all = self.axes.get_untracked().unwrap_or_default();
            if all.get(&pad).copied().unwrap_or_default() != a {
                let mut all = all;
                all.insert(pad, a);
                self.axes.set(all);
            }
        }
        for (button, down) in presses {
            self.press.set(Some(Press { pad, button, down }));
        }
    }

    /// The direction held goes on.
    fn again(&self, keys: &mut Vec<Key>) {
        let inner = self.inner.borrow();
        let Some(inner) = inner.as_ref() else { return };
        let mut count = [0u8; 8];
        if rustix::io::read(&inner.timer, &mut count).is_err() {
            return;
        }
        if let Some((_, button)) = inner.held {
            keys.push(direction(button, true));
        }
    }
}

impl Inner {
    /// The controllers an interface is told of: Steam's copies only where
    /// there is no real one, which would be heard twice.
    fn shown(&self) -> impl Iterator<Item = &Device> {
        let real = self.devices.values().any(|d| !d.pad.virtual_);
        self.devices.values().filter(move |d| !real || !d.pad.virtual_)
    }

    /// Controller `id` now points `to` a side, or to none.
    fn steer(&mut self, id: u32, to: Option<Button>, keys: &mut Vec<Key>) {
        match self.held {
            Some((by, was)) if by == id && Some(was) != to => {
                keys.push(direction(was, false));
                self.held = None;
                let _ = wait(&self.timer, None);
            }
            // Another's, or the same still.
            Some(_) => return,
            None => {}
        }
        if let Some(button) = to {
            keys.push(direction(button, true));
            self.held = Some((id, button));
            let _ = wait(&self.timer, Some(REPEAT));
        }
    }
}

fn wait(timer: &OwnedFd, after: Option<(Duration, Duration)>) -> rustix::io::Result<()> {
    let of = |d: Duration| Timespec { tv_sec: d.as_secs() as i64, tv_nsec: i64::from(d.subsec_nanos()) as _ };
    let (first, each) = after.unwrap_or_default();
    timerfd_settime(timer, TimerfdTimerFlags::empty(), &Itimerspec { it_interval: of(each), it_value: of(first) }).map(|_| ())
}

/// What a keyboard would say for a button: the one that confirms and the one
/// that goes back, which Nintendo has the other way round.
fn key_for(pad: &Pad, button: Button, down: bool) -> Option<Key> {
    let (yes, no) = if pad.kind == "nintendo" { (EAST, SOUTH) } else { (SOUTH, EAST) };
    let name = match button {
        b if b == yes => "Return",
        b if b == no => "Escape",
        _ => return None,
    };
    Some(Key { name, down, code: CODE + button as u32 })
}

/// Past every key the kernel numbers.
const CODE: u32 = 0x1000;

fn direction(button: Button, down: bool) -> Key {
    Key { name: ["Up", "Down", "Left", "Right"][button - UP], down, code: CODE + button as u32 }
}

/// Waits on a device, or no longer, as it goes from `was` heard to `now`.
/// Gives the buttons that are held no more.
fn attend(epoll: &OwnedFd, id: u32, d: &mut Device, was: Hearing, now: Hearing) -> Vec<(Button, bool)> {
    if now == Hearing::Nothing {
        if was != Hearing::Nothing {
            let _ = epoll::delete(epoll, &d.file);
        }
        return d.layout.let_go();
    }
    d.layout.mask(&d.file, now == Hearing::Buttons);
    // What it said unheard is let pass; what is held now is held, not
    // pressed.
    let mut room = [0u8; EVENT * 64];
    while matches!(d.file.read(&mut room), Ok(n) if n > 0) {}
    let changed = settle(&d.file, &mut d.layout);
    d.layout.steered = d.layout.toward();
    d.layout.stale = d.layout.steered.is_some();
    if was == Hearing::Nothing {
        let _ = epoll::add(epoll, &d.file, epoll::EventData::new_u64(u64::from(id)), epoll::EventFlags::IN);
    }
    changed.into_iter().filter(|(_, down)| !down).collect()
}

// The kernel's own numbers (linux/input-event-codes.h).
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const SYN_DROPPED: u16 = 3;
const BTN_SOUTH: u16 = 0x130;
const BTN_DPAD_UP: u16 = 0x220;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_Z: u16 = 2;
const ABS_RX: u16 = 3;
const ABS_RY: u16 = 4;
const ABS_RZ: u16 = 5;
const ABS_GAS: u16 = 9;
const ABS_BRAKE: u16 = 10;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;
const ABS_COUNT: usize = 0x40;
const KEY_BYTES: usize = 0x300 / 8;

/// A `struct input_event`: the time, then type, code and value.
const EVENT: usize = size_of::<libc::input_event>();

fn event(bytes: &[u8]) -> (u16, u16, i32) {
    let at = EVENT - 8;
    let two = |i: usize| u16::from_ne_bytes([bytes[i], bytes[i + 1]]);
    (two(at), two(at + 2), i32::from_ne_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]]))
}

/// `_IOC(dir, 'E', number, size)`.
const fn request(dir: u64, number: u64, size: usize) -> libc::Ioctl {
    (dir << 30 | (size as u64) << 16 | (b'E' as u64) << 8 | number) as libc::Ioctl
}

fn ask<const N: usize>(fd: BorrowedFd<'_>, number: u64) -> Option<[u8; N]> {
    let mut out = [0u8; N];
    // Safety: the request carries the size of what it may write, `out`'s.
    let n = unsafe { libc::ioctl(fd.as_raw_fd(), request(2, number, N), out.as_mut_ptr()) };
    (n >= 0).then_some(out)
}

fn bit(bits: &[u8], i: u16) -> bool {
    bits.get(usize::from(i) / 8).is_some_and(|b| b & (1 << (i % 8)) != 0)
}

/// An axis as the kernel gives it: value, least, most.
fn axis(fd: BorrowedFd<'_>, code: u16) -> Option<(i32, i32, i32)> {
    let a = ask::<24>(fd, 0x40 + u64::from(code))?;
    let int = |i: usize| i32::from_ne_bytes([a[i], a[i + 1], a[i + 2], a[i + 3]]);
    Some((int(0), int(4), int(8)))
}

/// What a device is, if it is a controller.
fn describe(file: &File, path: &Path, id: u32) -> Option<(Pad, Layout)> {
    let fd = file.as_fd();
    let keys = ask::<KEY_BYTES>(fd, 0x20 + u64::from(EV_KEY))?;
    let axes = ask::<{ ABS_COUNT / 8 }>(fd, 0x20 + u64::from(EV_ABS))?;
    // The kernel's rule: whatever has the south button is a gamepad. Without
    // a stick or a cross there is nothing to steer with.
    if !bit(&keys, BTN_SOUTH) || !(bit(&axes, ABS_X) || bit(&axes, ABS_HAT0X) || bit(&keys, BTN_DPAD_UP)) {
        return None;
    }
    let ids = ask::<8>(fd, 0x02).unwrap_or_default();
    let two = |i: usize| u16::from_ne_bytes([ids[i], ids[i + 1]]);
    let (vendor, product) = (two(2), two(4));
    let name = ask::<256>(fd, 0x06).unwrap_or([0; 256]);
    let name = String::from_utf8_lossy(&name).trim_end_matches('\0').trim().to_owned();
    let driver = path
        .file_name()
        .and_then(|n| std::fs::read_link(Path::new("/sys/class/input").join(n).join("device/device/driver")).ok())
        .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let kind = kind_of(vendor, product, &name, &driver);
    let ranges = (0..ABS_COUNT as u16).filter(|a| bit(&axes, *a)).filter_map(|a| axis(fd, a).map(|(_, least, most)| (a, (least, most)))).collect();
    // The Xbox drivers number X and Y by their letters, not by their places.
    let lettered = kind == "xbox";
    if kind == "other" && plain(&driver, &keys, &axes) {
        let layout = Layout::plain(ranges);
        // Triggers that are pulled are a PlayStation's; the Pokkén pad's
        // number is the one consoles by Nintendo let in.
        let kind = match (vendor, product) {
            _ if layout.pull.is_some() => "playstation",
            (0x0f0d, 0x0092) => "nintendo",
            _ => kind,
        };
        return Some((Pad { id, name, kind, virtual_: false }, layout));
    }
    Some((Pad { id, name, kind, virtual_: vendor == 0x28de && product == 0x11ff }, Layout::new(ranges, lettered)))
}

/// A controller for a console that no driver of the kernel's knows: its
/// buttons are numbered as they come in its report, not by their places (a
/// Brook board, 2026-12-30). Known by having all of that report: thirteen
/// buttons in a row, or fourteen, both sticks and the cross.
fn plain(driver: &str, keys: &[u8], axes: &[u8]) -> bool {
    let count = (BTN_SOUTH..BTN_SOUTH + 16).take_while(|k| bit(keys, *k)).count();
    driver == "hid-generic"
        && matches!(count, 13 | 14)
        && (BTN_SOUTH..BTN_SOUTH + 16).filter(|k| bit(keys, *k)).count() == count
        && [ABS_X, ABS_Y, ABS_Z, ABS_RZ, ABS_HAT0X, ABS_HAT0Y].into_iter().all(|a| bit(axes, a))
        && !bit(axes, ABS_GAS)
        && !bit(axes, ABS_BRAKE)
}

fn kind_of(vendor: u16, product: u16, name: &str, driver: &str) -> &'static str {
    match vendor {
        0x054c => "playstation",
        0x057e => "nintendo",
        0x045e => "xbox",
        // Steam's copies pass for an Xbox controller.
        0x28de if product == 0x11ff => "xbox",
        0x28de => "steam",
        _ if driver.starts_with("xpad") || name.contains("Xbox") || name.contains("X-Box") => "xbox",
        _ => "other",
    }
}

/// How a controller is now, asked of the kernel: what of that differs from
/// what was known.
fn settle(file: &File, layout: &mut Layout) -> Vec<(Button, bool)> {
    let fd = file.as_fd();
    let mut out = Vec::new();
    if let Some(keys) = ask::<KEY_BYTES>(fd, 0x18) {
        for code in (BTN_SOUTH..BTN_SOUTH + 16).chain(BTN_DPAD_UP..BTN_DPAD_UP + 4) {
            layout.event(EV_KEY, code, i32::from(bit(&keys, code)), &mut out);
        }
    }
    for code in layout.ranges.keys().copied().collect::<Vec<_>>() {
        if let Some((value, ..)) = axis(fd, code) {
            layout.event(EV_ABS, code, value, &mut out);
        }
    }
    out
}

/// What each of a controller's numbers means, and how it was last.
#[derive(Debug, Default)]
struct Layout {
    /// The axes it has: least and most.
    ranges: BTreeMap<u16, (i32, i32)>,
    lettered: bool,
    /// Numbered as [`plain`] says.
    plain: bool,
    /// The right stick's axes, then the triggers'.
    right: [u16; 2],
    pull: Option<[u16; 2]>,
    raw: Axes,
    down: [bool; BUTTONS.len()],
    steered: Option<Button>,
    /// Pointing somewhere since before it was heard: not a move until it
    /// has come back.
    stale: bool,
}

impl Layout {
    fn new(ranges: BTreeMap<u16, (i32, i32)>, lettered: bool) -> Self {
        let has = |a: u16| ranges.contains_key(&a);
        // By the kernel's rules the right stick is RX and RY and the
        // triggers Z and RZ. Over Bluetooth, without a driver of their own,
        // some have the right stick on those and the triggers on the pedals.
        let (right, pull) = if has(ABS_RX) && has(ABS_RY) {
            ([ABS_RX, ABS_RY], (has(ABS_Z) && has(ABS_RZ)).then_some([ABS_Z, ABS_RZ]))
        } else {
            ([ABS_Z, ABS_RZ], (has(ABS_BRAKE) && has(ABS_GAS)).then_some([ABS_BRAKE, ABS_GAS]))
        };
        Layout { ranges, lettered, right, pull, ..Default::default() }
    }

    fn plain(ranges: BTreeMap<u16, (i32, i32)>) -> Self {
        let pull = (ranges.contains_key(&ABS_RX) && ranges.contains_key(&ABS_RY)).then_some([ABS_RX, ABS_RY]);
        Layout { ranges, plain: true, right: [ABS_Z, ABS_RZ], pull, ..Default::default() }
    }

    fn event(&mut self, kind: u16, code: u16, value: i32, out: &mut Vec<(Button, bool)>) {
        match kind {
            // 2 is the kernel's repeat, which a controller has none of.
            EV_KEY if value < 2 => {
                if let Some(b) = self.button(code) {
                    self.set(b, value != 0, out);
                }
            }
            EV_ABS => self.move_to(code, value, out),
            _ => {}
        }
    }

    fn button(&self, code: u16) -> Option<Button> {
        if self.plain {
            // Left, bottom, right, top (square, cross, circle, triangle);
            // the bumpers; the triggers, unless told by their pull; share,
            // options, the sticks, the console's button. What a fourteenth
            // is (the touchpad's press, a picture taken) has no place here.
            return match code.checked_sub(BTN_SOUTH)? {
                i @ 0..=3 => Some([2, 0, 1, 3][usize::from(i)]),
                i @ 4..=5 => Some(usize::from(i)),
                i @ 6..=7 if self.pull.is_none() => Some(usize::from(i)),
                8 => Some(8),
                9 => Some(9),
                10 => Some(11),
                11 => Some(12),
                12 => Some(10),
                _ => None,
            };
        }
        Some(match code {
            0x130 => 0,
            0x131 => 1,
            0x133 if self.lettered => 2,
            0x134 if self.lettered => 3,
            0x133 => 3,
            0x134 => 2,
            0x136 => 4,
            0x137 => 5,
            // A press beside the pull it comes from is the same said twice.
            0x138 if self.pull.is_none() => LEFT_TRIGGER,
            0x139 if self.pull.is_none() => RIGHT_TRIGGER,
            0x13a => 8,
            0x13b => 9,
            0x13c => 10,
            0x13d => 11,
            0x13e => 12,
            0x220..=0x223 => UP + usize::from(code - BTN_DPAD_UP),
            _ => return None,
        })
    }

    fn set(&mut self, button: Button, down: bool, out: &mut Vec<(Button, bool)>) {
        if std::mem::replace(&mut self.down[button], down) != down {
            out.push((button, down));
        }
    }

    fn move_to(&mut self, code: u16, value: i32, out: &mut Vec<(Button, bool)>) {
        let Some(&(least, most)) = self.ranges.get(&code) else { return };
        if most <= least {
            return;
        }
        let part = ((f64::from(value) - f64::from(least)) / (f64::from(most) - f64::from(least))) as f32;
        let part = part.clamp(0.0, 1.0);
        let side = part * 2.0 - 1.0;
        match code {
            ABS_X => self.raw[0] = side,
            ABS_Y => self.raw[1] = side,
            ABS_HAT0X | ABS_HAT0Y => {
                let first = if code == ABS_HAT0X { UP + 2 } else { UP };
                self.set(first, side < -0.5, out);
                self.set(first + 1, side > 0.5, out);
            }
            _ if self.pull.is_some_and(|p| p.contains(&code)) => {
                let i = usize::from(self.pull.is_some_and(|p| p[1] == code));
                self.raw[4 + i] = part;
                let button = LEFT_TRIGGER + i;
                let limit = if self.down[button] { PULLED.1 } else { PULLED.0 };
                self.set(button, part > limit, out);
            }
            _ if self.right.contains(&code) => self.raw[2 + usize::from(self.right[1] == code)] = side,
            _ => {}
        }
    }

    fn axes(&self) -> Axes {
        let r = &self.raw;
        let (l, rt) = (live(r[0], r[1]), live(r[2], r[3]));
        [l.0, l.1, rt.0, rt.1, r[4], r[5]]
    }

    /// Where the cross or the left stick points, one of the four sides.
    fn toward(&self) -> Option<Button> {
        if let Some(i) = (UP..UP + 4).find(|i| self.down[*i]) {
            // The side pointed to before, while the cross holds two.
            return Some(self.steered.filter(|s| self.down[*s]).unwrap_or(i));
        }
        let (x, y) = (self.raw[0], self.raw[1]);
        let along = |b: Button| [-y, y, -x, x][b - UP];
        // It stays with a side until well off it, and is given to another
        // only when clearly closer.
        if let Some(s) = self.steered
            && along(s) > STEERED.1
            && (UP..UP + 4).all(|o| along(o) < along(s) + 0.2)
        {
            return Some(s);
        }
        (UP..UP + 4).filter(|b| along(*b) > STEERED.0).max_by(|a, b| along(*a).total_cmp(&along(*b)))
    }

    fn steer(&mut self) -> Option<Button> {
        let to = self.toward();
        self.stale &= to == self.steered && to.is_some();
        self.steered = to;
        if self.stale { None } else { to }
    }

    /// Nothing held any more: what was, let go.
    fn let_go(&mut self) -> Vec<(Button, bool)> {
        let held = (0..BUTTONS.len()).filter(|b| self.down[*b]).map(|b| (b, false)).collect();
        self.down = Default::default();
        self.raw = Default::default();
        self.steered = None;
        held
    }

    /// Asks the kernel to keep the sticks to itself, or not: every movement
    /// is a wake otherwise. An old kernel does not know how, and wakes us.
    fn mask(&self, file: &File, buttons: bool) {
        let mut bits = [0xffu8; ABS_COUNT / 8];
        if buttons {
            let quiet = [ABS_X, ABS_Y].into_iter().chain(self.right);
            for a in quiet {
                bits[usize::from(a) / 8] &= !(1 << (a % 8));
            }
        }
        #[repr(C)]
        struct Mask {
            kind: u32,
            size: u32,
            bits: u64,
        }
        let mask = Mask { kind: u32::from(EV_ABS), size: bits.len() as u32, bits: bits.as_ptr() as u64 };
        // Safety: EVIOCSMASK reads the mask and the bits it points to, both
        // alive through the call.
        unsafe { libc::ioctl(file.as_raw_fd(), request(1, 0x93, size_of::<Mask>()), &mask) };
    }
}

/// A stick past its dead middle, from 0 there to 1 at its rim: by how far
/// it is pushed, so that a circle stays a circle.
fn live(x: f32, y: f32) -> (f32, f32) {
    let far = x.hypot(y);
    if far <= DEAD {
        return (0.0, 0.0);
    }
    let to = ((far - DEAD) / (1.0 - DEAD)).min(1.0) / far;
    (x * to, y * to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xbox() -> Layout {
        let stick = (-32768, 32767);
        Layout::new([(0, stick), (1, stick), (3, stick), (4, stick), (2, (0, 1023)), (5, (0, 1023)), (0x10, (-1, 1)), (0x11, (-1, 1))].into(), true)
    }

    fn said(l: &mut Layout, events: &[(u16, u16, i32)]) -> Vec<(&'static str, bool)> {
        let mut out = Vec::new();
        for (k, c, v) in events {
            l.event(*k, *c, *v, &mut out);
        }
        out.into_iter().map(|(b, d)| (BUTTONS[b], d)).collect()
    }

    #[test]
    fn buttons_are_where_they_are_whatever_is_printed_on_them() {
        // An Xbox controller's X is on the left, and its driver calls it
        // 0x133; a PlayStation's 0x133 is the triangle, on top.
        assert_eq!(said(&mut xbox(), &[(1, 0x133, 1), (1, 0x134, 1)]), [("west", true), ("north", true)]);
        let mut other = Layout::new(xbox().ranges, false);
        assert_eq!(said(&mut other, &[(1, 0x133, 1), (1, 0x134, 1)]), [("north", true), ("west", true)]);
        assert_eq!(kind_of(0x054c, 0x0ce6, "Wireless Controller", "playstation"), "playstation");
        assert_eq!(kind_of(0x2dc8, 0x3106, "8BitDo Ultimate", "xpad"), "xbox");
        assert_eq!(kind_of(0x28de, 0x11ff, "Microsoft X-Box 360 pad 0", ""), "xbox");
    }

    /// What Akusen's leverless box, a Brook board, sent when asked for each
    /// in turn, 2026-12-30.
    #[test]
    fn a_board_without_a_driver_is_read_by_its_places() {
        let (side, hat) = ((0, 255), (-1, 1));
        // As a Pokkén pad, the triggers only pressed.
        let mut l = Layout::plain([(0, side), (1, side), (2, side), (5, side), (0x10, hat), (0x11, hat)].into());
        let presses = [(1, 0x131, 1), (1, 0x133, 1), (1, 0x136, 1), (1, 0x137, 1), (1, 0x13b, 1), (3, 0x10, -1)];
        let names = ["south", "north", "left_trigger", "right_trigger", "right_stick", "left"];
        assert_eq!(said(&mut l, &presses), names.map(|n| (n, true)));
        // As a PlayStation 4's.
        let mut l = Layout::plain([(0, side), (1, side), (2, side), (3, side), (4, side), (5, side), (0x10, hat), (0x11, hat)].into());
        let pressed = [
            (0x131, "south"),
            (0x132, "east"),
            (0x130, "west"),
            (0x133, "north"),
            (0x134, "left_bumper"),
            (0x135, "right_bumper"),
            (0x138, "select"),
            (0x139, "start"),
            (0x13a, "left_stick"),
            (0x13b, "right_stick"),
        ];
        for (code, name) in pressed {
            assert_eq!(said(&mut l, &[(1, code, 1), (1, code, 0)]), [(name, true), (name, false)]);
        }
        assert_eq!(said(&mut l, &[(1, 0x136, 1), (3, 3, 255), (1, 0x136, 0), (3, 3, 0)]), [("left_trigger", true), ("left_trigger", false)]);
        assert_eq!(said(&mut l, &[(1, 0x137, 1), (3, 4, 255)]), [("right_trigger", true)]);
        assert_eq!(said(&mut l, &[(3, 0x11, -1), (3, 0x11, 0), (3, 0x10, 1)]), [("up", true), ("up", false), ("right", true)]);
        assert_eq!(said(&mut l, &[(1, 0x13d, 1)]), []);
        said(&mut l, &[(3, 0, 128), (3, 1, 128), (3, 2, 128), (3, 5, 128)]);
        assert_eq!(l.axes(), [0.0, 0.0, 0.0, 0.0, 0.0, 1.0], "at rest but for the trigger held");
    }

    #[test]
    fn only_the_whole_report_passes_for_a_console_s() {
        let bits = |all: &[u16]| {
            let mut b = [0u8; KEY_BYTES];
            all.iter().for_each(|c| b[usize::from(*c) / 8] |= 1 << (c % 8));
            b
        };
        let keys = |to: u16| bits(&(0x130..to).collect::<Vec<_>>());
        let (ps4, pokken) = (bits(&[0, 1, 2, 3, 4, 5, 0x10, 0x11]), bits(&[0, 1, 2, 5, 0x10, 0x11]));
        assert!(plain("hid-generic", &keys(0x13e), &ps4));
        assert!(plain("hid-generic", &keys(0x13d), &pokken));
        assert!(!plain("playstation", &keys(0x13e), &ps4), "its driver numbers them by place");
        assert!(!plain("hid-generic", &keys(0x13f), &pokken), "Android's own order");
        assert!(!plain("hid-generic", &keys(0x13e), &bits(&[0, 1, 2, 5, 9, 10, 0x10, 0x11])), "and its triggers");
        assert!(!plain("hid-generic", &bits(&[0x130, 0x131, 0x133, 0x134]), &pokken));
    }

    /// As the kernel's headers have them (EVIOCGNAME(256), EVIOCGABS(0),
    /// EVIOCSMASK).
    #[test]
    fn the_requests_are_the_kernels() {
        assert_eq!(request(2, 0x06, 256) as u64, 0x8100_4506);
        assert_eq!(request(2, 0x40, 24) as u64, 0x8018_4540);
        assert_eq!(request(1, 0x93, 16) as u64, 0x4010_4593);
    }

    #[test]
    fn a_trigger_is_pressed_once_however_it_trembles() {
        let mut l = xbox();
        let pull = [300, 520, 500, 510, 530, 400, 340].map(|v| (3, 2, v));
        assert_eq!(said(&mut l, &pull), [("left_trigger", true), ("left_trigger", false)]);
        // Its button beside the pull is not heard as another.
        assert_eq!(said(&mut l, &[(1, 0x138, 1)]), []);
        assert!((l.axes()[4] - 340.0 / 1023.0).abs() < 1e-3);
    }

    #[test]
    fn the_right_stick_is_found_where_bluetooth_puts_it() {
        let stick = (0, 65535);
        let mut l = Layout::new([(0, stick), (1, stick), (2, stick), (5, stick), (9, (0, 1023)), (10, (0, 1023))].into(), true);
        said(&mut l, &[(3, 0, 32768), (3, 1, 32768), (3, 2, 65535), (3, 5, 32768)]);
        assert_eq!(l.axes().map(|v| (v * 10.0).round() as i32), [0, 0, 10, 0, 0, 0]);
        assert_eq!(said(&mut l, &[(3, 9, 1023)]), [("right_trigger", true)]);
    }

    #[test]
    fn a_stick_at_rest_is_still_and_pushed_goes_round() {
        assert_eq!(live(0.1, -0.1), (0.0, 0.0));
        let (x, y) = live(0.8, 0.8);
        assert!((x.hypot(y) - 1.0).abs() < 1e-5 && x == y);
        assert!(live(0.2, 0.0).0 < 0.1, "it starts from nothing past the middle");
    }

    #[test]
    fn a_direction_holds_until_it_is_clearly_another() {
        let mut l = xbox();
        let mut push = |x: f32, y: f32| {
            said(&mut l, &[(3, 0, (x * 32767.0) as i32), (3, 1, (y * 32767.0) as i32)]);
            l.steer().map(|b| BUTTONS[b])
        };
        assert_eq!(push(0.5, 0.0), None);
        assert_eq!(push(0.7, 0.0), Some("right"));
        assert_eq!(push(0.5, 0.0), Some("right"), "a little back is still there");
        assert_eq!(push(0.65, 0.7), Some("right"), "nearly between the two");
        assert_eq!(push(0.4, 0.9), Some("down"));
        assert_eq!(push(0.0, 0.3), None);
        said(&mut l, &[(3, 0x10, -1)]);
        assert_eq!(l.steer().map(|b| BUTTONS[b]), Some("left"), "the cross too");
    }

    #[test]
    fn what_was_held_before_it_was_heard_is_no_press() {
        let mut l = xbox();
        said(&mut l, &[(3, 0, 32767)]);
        l.steered = l.toward();
        l.stale = true;
        assert_eq!(l.steer(), None);
        said(&mut l, &[(3, 0, 0)]);
        assert_eq!(l.steer(), None);
        said(&mut l, &[(3, 0, 32767)]);
        assert_eq!(l.steer().map(|b| BUTTONS[b]), Some("right"));
    }

    #[test]
    fn nintendo_confirms_on_the_right() {
        let pad = |kind| Pad { id: 1, name: String::new(), kind, virtual_: false };
        assert_eq!(key_for(&pad("nintendo"), EAST, true).unwrap().name, "Return");
        assert_eq!(key_for(&pad("xbox"), EAST, true).unwrap().name, "Escape");
    }
}
