//! Genoma's interface language (PRD §7): Luau files that return trees, with
//! properties that are either values or bindings.
//!
//! A property set to a function is a binding. It runs inside an effect, so
//! whatever signal it reads (a service's field, a `g.state`) wakes it, and
//! only that. Everything a load creates belongs to one scope, and the next
//! load disposes it: a reload never leaves an old binding running.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

mod bytes;
mod http;
mod serve;
mod tls;
mod websocket;
mod pty;
mod terminal;
mod keys;
mod auth;
mod contours;
mod palette;
mod directory;
mod files;
mod colour;
mod scroll;
mod profile;
pub mod dbus;
mod dbus_serve;
mod greetd;
mod list;
mod mime;
mod values;
pub mod io;
mod svg;
mod thumbnails;
mod pdf;
mod picture;
mod render;
pub mod video;

use genoma_core::{
    reactive::{Effect, Scope, Signal, current_owner, detached, on_cleanup, owned_by},
    timing::{self, Curve, Timing},
};
use genoma_scene::{Kind, Prop, Role, Scene, Ty, Value};
use genoma_services::{
    apps::{App as AppEntry, Apps},
    session::{Action as SessionAction, Session},
    brightness::Brightness,
    drives::Drives,
    processes::{self, Processes},
    shares::{Address, Login, Shares},
    gamepad::{self, Gamepad, Listen},
    typing::{Follows, Mods as TypingMods, Request as TypingRequest, Typing},
    localsend::{LocalSend, Options as LocalSendOptions, Transfer as LocalSendTransfer, Device as LocalSendDevice},
    accounts::Accounts,
    portal::Portal,
    spectrum::Spectrum,
    audio::Audio,
    bluetooth::{Bluetooth, DeviceCall},
    clipboard::{Clipboard, Request as ClipboardRequest, TEXT_TYPES},
    compositor::Compositor,
    clock::Clock,
    idle::Idle,
    lock::Lock,
    media::{Action, Media},
    network::Network,
    niri::Niri,
    notifications::Notifications,
    polkit::Polkit,
    power::Power,
    toplevels::Toplevels,
    displays::{Change, Displays, Head},
    capture::{Area, Capture, Keep, Of, Shot},
    gamma::{Gamma, Held, Setting},
    tray::{MenuEntry, Tray},
    vitals::Vitals,
};
use mlua::{Function, Lua, Table, UserData, UserDataFields, Value as LuaValue};

/// A key as a field reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub name: String,
    pub text: Option<String>,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// The logo key (Super), niri's Mod.
    pub logo: bool,
    /// The xkb keycode: where the key is, whatever the layout and Shift
    /// make of it (Qt's nativeScanCode).
    pub code: u32,
}

/// Pointer input for a node, as the surface saw it.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// A press outside the node that is catching (an open cell).
    Outside,
    /// A key, by its xkb name ("Escape", "Up", "Return", "a"), with the text
    /// it types and the modifiers held.
    Key(Key),
    /// A key let go, by the name it was pressed with: told to the node its
    /// press went to, also when the keyboard leaves with the key held.
    KeyUp(String),
    Hover(bool),
    /// The button, and where on the node, logical units from its top-left
    /// corner: a progress line seeks to where it was pressed. True for a
    /// finger on a screen.
    Press(u32, f32, f32, bool),
    Release(u32, f32, f32),
    /// A press and a release on the same node, and which of several in a
    /// row it is: 2 the second of a double click.
    Click(u32, f32, f32, u32),
    /// The pointer moving while a button is held, to the node the press
    /// landed on, logical units from its top-left corner wherever the
    /// pointer has gone since: a rectangle being drawn.
    Drag(f32, f32),
    /// Where the pointer is over the node, entering it or moving on it: in
    /// surface coordinates here, made local to whichever node handles it, so
    /// a field that reaches past what it holds reads the point in its own
    /// frame (the quick actions' ring, pointing by direction).
    Move(f32, f32),
    /// An image's pixels drawn for the first time since its `src` was set:
    /// a picture that should appear only once it is there (a wallpaper's
    /// crossfade). Not pointer input, and never passed up to a parent.
    Ready,
    /// The keyboard's focus came to the node (true) or left it: it shows
    /// that it is the one Enter would press. Never passed up.
    Focus(bool),
    /// A node inside took the keyboard's focus, at this rectangle (x, y,
    /// width, height), local to whoever handles it: the nearest ancestor
    /// with on_focus_within, a well that scrolls it into view.
    FocusWithin(f32, f32, f32, f32),
    /// A node's laid-out size, logical units, after the first layout and
    /// whenever it changes: what only the layout knows (the height of a
    /// column of wrapped text). Not pointer input, never passed up.
    Size(f32, f32),
    /// A field's text after the person changed it (typing, erasing,
    /// pasting, undoing): what the interface keeps. Never passed up.
    Change(String),
    /// Return in a field, with its text. Never passed up.
    Submit(String),
    /// A field's caret or selection moved: the selection's first and last
    /// byte and the caret's line and column, from 1. Never passed up.
    Caret(genoma_scene::Caret),
    /// A field on several lines scrolled, by whatever moved it: how far
    /// across and down, and how far it can be. Never passed up.
    Scrolled([f32; 4]),
    /// Wheel notches, whole (a high-resolution wheel's parts gathered
    /// first), or touchpad movement in logical units; true for notches.
    Wheel(f64, f64, bool),
    /// The fingers left the touchpad while moving: their speed over the last
    /// moment, logical units a second, for the content to carry on.
    Fling(f64, f64),
    /// Something dropped on the node (drag and drop from another program,
    /// or from the shell itself). Never passed up: the node is the target
    /// the runtime found.
    Drop(Dropped),
    /// Something being dragged came over the node (true) or left it.
    DropHover(bool, bool),
    /// A drag began, past the node's `drag_threshold`: where it was pressed,
    /// local to the node pressed.
    DragStart(f32, f32),
    /// The drag ended: the pointer's or the finger's speed as it let go,
    /// logical units a second, for what carries on.
    DragEnd(f64, f64),
    /// Held still, pressed, for the `long_press` timing: where, local to the
    /// node pressed. A release after one the interface took is no click.
    /// True for a finger on a screen.
    LongPress(f32, f32, bool),
    /// A quick stroke ended: "left", "right", "up" or "down", and its speed,
    /// logical units a second. From a drag let go moving, or a touchpad's
    /// swipe of several fingers.
    Swipe(&'static str, f64),
    /// Two fingers pinching, on a touchpad or a screen: the scale since they
    /// began, the turn in degrees, the phase ("begin", "update", "end",
    /// "cancel"), and their middle in surface coordinates, made local to
    /// whoever handles it.
    Pinch(f64, f64, &'static str, f32, f32),
    /// Fingers came to rest on a touchpad (true) and lifted (false): what is
    /// carrying on from a fling stops.
    Hold(bool),
}

/// What a drop brought: the files of a `text/uri-list` as paths, the
/// text when there was some, and where it fell, surface coordinates.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Dropped {
    /// Byte for byte.
    pub files: Vec<std::path::PathBuf>,
    /// Agreed with the program it came from: moved, else copied.
    pub moves: bool,
    /// Dragged from this interface itself.
    pub own: bool,
    pub uris: Vec<String>,
    pub text: Option<String>,
    pub x: f32,
    pub y: f32,
}

impl Input {
    fn handler(&self) -> &'static str {
        match self {
            Input::Outside => "on_outside",
            Input::Key(_) => "on_key",
            Input::KeyUp(_) => "on_key_up",
            Input::Hover(_) => "on_hover",
            Input::Press(..) => "on_press",
            Input::Release(..) => "on_release",
            Input::Click(..) => "on_click",
            Input::Drag(..) => "on_drag",
            Input::Move(..) => "on_move",
            Input::Ready => "on_ready",
            Input::Size(..) => "on_size",
            Input::Focus(_) => "on_focus",
            Input::FocusWithin(..) => "on_focus_within",
            Input::Change(_) => "on_change",
            Input::Submit(_) => "on_submit",
            Input::Caret(_) => "on_caret",
            Input::Scrolled(_) => "on_scroll",
            Input::Drop(_) => "on_drop",
            Input::DropHover(..) => "on_drop_hover",
            Input::Wheel(..) => "on_wheel",
            Input::Fling(..) => "on_fling",
            Input::DragStart(..) => "on_drag_start",
            Input::DragEnd(..) => "on_drag_end",
            Input::LongPress(..) => "on_long_press",
            Input::Swipe(..) => "on_swipe",
            Input::Pinch(..) => "on_pinch",
            Input::Hold(_) => "on_hold",
        }
    }
}

const HANDLERS: &[&str] = &[
    "on_hover", "on_press", "on_release", "on_click", "on_drag", "on_move", "on_ready", "on_size", "on_focus", "on_focus_within", "on_wheel",
    "on_fling", "on_outside", "on_key", "on_key_up", "on_change", "on_submit", "on_caret", "on_scroll", "on_drop", "on_drop_hover", "on_drag_start", "on_drag_end",
    "on_long_press", "on_swipe", "on_pinch", "on_hold",
];

/// What `g.focus_*` asks of the keyboard's focus, done by the host once the
/// key that asked has been handled, on the surface the key went to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FocusRequest {
    /// To the next (1) or previous (-1) button or slider of the open cell.
    Move(i32),
    /// Press the one that has it, as a click.
    Press,
    /// Let it go.
    Clear,
}

/// The modifiers held now, as the surface with the keyboard is told them
/// The glass a compositor that draws the shell's surfaces itself (Stroma)
/// lays under their blurred shapes, as the shell says (`g.glass { … }`):
/// its blur in logical units (0: the compositor's own), then saturation,
/// contrast and brightness (1 changes nothing) and grain (0 none).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glass {
    pub blur: f32,
    pub saturation: f32,
    pub contrast: f32,
    pub brightness: f32,
    pub noise: f32,
}

impl Default for Glass {
    fn default() -> Glass {
        Glass { blur: 0.0, saturation: 1.0, contrast: 1.0, brightness: 1.0, noise: 0.0 }
    }
}

/// (`g.modifiers()`): none while the keyboard is on no surface of the shell's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub logo: bool,
}

/// The requests waiting, and whether a node has the focus now.
pub type FocusQueue = (Rc<RefCell<Vec<FocusRequest>>>, Rc<std::cell::Cell<bool>>);

/// Activation tokens asked for (`g.activation_token`), by number, each with
/// the app id it is for: the runtime asks the compositor and answers with
/// [`Script::activation_done`].
pub type ActivationQueue = Rc<RefCell<Vec<(u64, Option<String>)>>>;

/// Handlers by (target, node): node ids of different scenes can coincide.
type Handlers = Rc<RefCell<HashMap<(usize, genoma_scene::NodeId), HashMap<&'static str, Function>>>>;

/// Where and how the shell's surface sits on the output.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceSpec {
    pub anchor: Vec<String>,
    /// Top, right, bottom, left.
    pub margin: [i32; 4],
    pub layer: String,
    pub output: Option<String>,
    /// Keep windows out of the surface's strip (a membrane on its edge).
    pub reserve: bool,
    /// The strip to keep windows out of, logical units, when the surface is
    /// larger than its strip (a `full` membrane); otherwise its height.
    pub reserve_strip: Option<i32>,
    /// The size of its output, whatever its content: a membrane whose cells
    /// open over the windows, as Bioma's are, so the surface never resizes.
    pub full: bool,
    /// Over what the other surfaces keep for themselves, rather than inside
    /// what they leave: a surface that is the whole output, its origin the
    /// output's (a selection drawn over the desktop).
    pub above_zones: bool,
    /// `"all"` for one surface on every output, a list of output names, or
    /// none for a single surface (on `output`, or the compositor's choice).
    pub outputs: Option<Vec<String>>,
    pub all_outputs: bool,
    /// The layer surface's namespace: what the compositor's rules match.
    /// niri decides blur xray by it (Bioma's `bioma.kdl`), so a surface keeps
    /// its compositor behaviour by keeping its name.
    pub namespace: String,
    /// A popup (`g.popup`) rather than a layer surface: where it opens.
    pub popup: Option<PopupSpec>,
    /// A window (`g.window`) rather than a layer surface: what it is called
    /// and the size it asks for.
    pub window: Option<WindowSpec>,
    /// What is seen under the pointer while something is dragged out of the
    /// interface (`g.drag_picture`): where its corner is, from the pointer.
    pub picture: Option<(i32, i32)>,
    /// When it takes the keyboard: "none" (only while a node catches),
    /// "on_demand" (when pressed: a bar with a search field), "exclusive"
    /// (always).
    pub keyboard: String,
}

/// A window the compositor manages as it does any program's: tiled or
/// floating, in its alt-tab, decorated by it where it decorates.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowSpec {
    /// Its title, when the description wrote one; a function's comes as a
    /// wish.
    pub title: Option<String>,
    /// What the compositor's rules match, as an application's id.
    pub app_id: String,
    /// The size it asks for first, logical units; the compositor may give
    /// another.
    pub size: (u32, u32),
    pub min: Option<(u32, u32)>,
    pub max: Option<(u32, u32)>,
    /// Asked to close, it closes itself: it has no `on_close` to decide.
    /// With one, it stays until its `present` lets it go (a question
    /// first, unsaved work).
    pub closes_itself: bool,
    /// Another program's window it belongs to, by the handle that program
    /// exported (xdg-foreign: `wayland:<handle>`, as a portal is given it,
    /// or the bare handle). Named before its first commit, so the
    /// compositor places it as that window's dialog from the start.
    pub parent: Option<String>,
    /// A dialog (xdg-dialog-v1), with a parent or without: floated by the
    /// compositors that read it. `modal`: its parent waits on it.
    pub dialog: bool,
    pub modal: bool,
}

/// Where a popup opens: beside a node of another surface on its output,
/// the compositor turning or sliding it to keep it on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct PopupSpec {
    /// The `id` of the node it opens from; `None` when a function gives
    /// it (the runtime then reads it from the surface's wish).
    pub anchor: Option<String>,
    /// The side of that node it opens on: "bottom", "top", "left", "right".
    pub side: String,
    /// Along that side: "start", "center", "end".
    pub align: String,
    /// Logical units between the node and the popup.
    pub gap: i32,
    /// Takes the keyboard, and a press anywhere else closes it.
    pub grab: bool,
}

/// An output as the compositor describes it, for `g.outputs()`.
#[derive(Clone, Debug, Default)]
pub struct OutputInfo {
    pub name: String,
    pub description: String,
    pub make: String,
    pub model: String,
    pub size: Option<(u32, u32)>,
}

/// A `g.state` value: what a signal can hold across reloads.
///
/// A table is held by reference, and equal only to itself: a service sets a
/// new list rather than changing the one it set, or nothing hears of it.
/// One from a load that has been replaced reads as nil.
#[derive(Clone, Debug)]
enum StateValue {
    Nil,
    Bool(bool),
    Number(f64),
    Text(String),
    Table(Table),
}

impl PartialEq for StateValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (StateValue::Nil, StateValue::Nil) => true,
            (StateValue::Bool(a), StateValue::Bool(b)) => a == b,
            (StateValue::Number(a), StateValue::Number(b)) => a == b,
            (StateValue::Text(a), StateValue::Text(b)) => a == b,
            // mlua asserts that two values it compares share a state.
            (StateValue::Table(a), StateValue::Table(b)) => {
                a.weak_lua() == b.weak_lua() && a.weak_lua().try_upgrade().is_some() && a.to_pointer() == b.to_pointer()
            }
            _ => false,
        }
    }
}

impl StateValue {
    fn from_lua(v: &LuaValue) -> StateValue {
        match v {
            LuaValue::Boolean(b) => StateValue::Bool(*b),
            LuaValue::Integer(i) => StateValue::Number(*i as f64),
            LuaValue::Number(n) => StateValue::Number(*n),
            LuaValue::String(s) => StateValue::Text(s.to_string_lossy()),
            LuaValue::Table(t) => StateValue::Table(t.clone()),
            _ => StateValue::Nil,
        }
    }

    fn into_lua(self, lua: &Lua) -> mlua::Result<LuaValue> {
        Ok(match self {
            StateValue::Nil => LuaValue::Nil,
            StateValue::Bool(b) => LuaValue::Boolean(b),
            StateValue::Number(n) => LuaValue::Number(n),
            StateValue::Text(t) => LuaValue::String(lua.create_string(&t)?),
            StateValue::Table(t) if *t.weak_lua() == lua.weak() => LuaValue::Table(t),
            StateValue::Table(_) => LuaValue::Nil,
        })
    }
}

struct State(Signal<StateValue>);

impl UserData for State {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // The userdata is borrowed only to copy the signal out: setting it
        // runs the effects that read it, and they read it through this same
        // userdata, which a borrow held across the set would lock.
        fields.add_field_function_get("value", |lua, ud: mlua::AnyUserData| {
            let signal = ud.borrow::<State>()?.0;
            signal.try_get().unwrap_or(StateValue::Nil).into_lua(lua)
        });
    }

    // The setter is a metamethod, not a field setter: mlua guards a field
    // setter as FnMut, and setting one signal runs the effects that set
    // another through this same function, which the guard refuses.
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_function(
            mlua::MetaMethod::NewIndex,
            |_, (ud, key, v): (mlua::AnyUserData, String, LuaValue)| {
                if key != "value" {
                    return Err(mlua::Error::runtime(format!("a signal has no field '{key}'")));
                }
                let signal = ud.borrow::<State>()?.0;
                signal.set(StateValue::from_lua(&v));
                Ok(())
            },
        );
    }
}

/// The services an interface may require. The runtime makes them; a load
/// records which ones it asked for, and only those get their sources.
#[derive(Clone)]
pub struct Services {
    pub clock: Rc<Clock>,
    pub niri: Option<Rc<Niri>>,
    /// Whichever compositor runs (niri, Hyprland, Umbriel), as one model.
    pub compositor: Option<Rc<Compositor>>,
    pub vitals: Rc<Vitals>,
    pub power: Rc<Power>,
    pub network: Rc<Network>,
    pub media: Rc<Media>,
    pub audio: Rc<Audio>,
    pub bluetooth: Rc<Bluetooth>,
    pub toplevels: Rc<Toplevels>,
    /// wlr-output-management: the displays and their setup.
    pub displays: Rc<Displays>,
    /// wlr-gamma-control: colour temperature and brightness.
    pub gamma: Rc<Gamma>,
    /// wlr-screencopy: screenshots and the colour under a point.
    pub capture: Rc<Capture>,
    pub idle: Rc<Idle>,
    pub lock: Rc<Lock>,
    pub tray: Rc<Tray>,
    pub polkit: Rc<Polkit>,
    pub notifications: Rc<Notifications>,
    pub clipboard: Rc<Clipboard>,
    /// The applications the menu offers.
    pub apps: Rc<Apps>,
    /// logind: what the machine can do, sleep, inhibitors.
    pub session: Rc<Session>,
    /// The sound as bands.
    pub spectrum: Rc<Spectrum>,
    /// Backlight and DDC/CI.
    pub brightness: Rc<Brightness>,
    /// udisks2: removable drives.
    pub drives: Rc<Drives>,
    /// /proc: the machine's processes, read while something shows them.
    pub processes: Rc<Processes>,
    /// gvfs: folders on other machines.
    pub shares: Rc<Shares>,
    /// AccountsService: this user and the people a greeter offers.
    pub accounts: Rc<Accounts>,
    /// xdg-desktop-portal: the desktop's preferences.
    pub portal: Rc<Portal>,
    /// LocalSend: files to and from the devices nearby.
    pub localsend: Rc<LocalSend>,
    /// The game controllers.
    pub gamepad: Rc<Gamepad>,
    /// Typing into other programs.
    pub typing: Rc<Typing>,
}

/// An old name still answered, said once with the place that used it: every
/// one of them goes with 1.0 (docs/1.0-plan.md, step 8).
fn renamed(lua: &Lua, old: &'static str, new: &str) {
    thread_local!(static SAID: RefCell<std::collections::HashSet<&'static str>> = RefCell::default());
    if !SAID.with_borrow_mut(|s| s.insert(old)) {
        return;
    }
    // The nearest Luau line on the stack: level 0 is the function itself.
    let at = (0..8).find_map(|level| {
        lua.inspect_stack(level, |d| {
            let (line, source) = (d.current_line()?, d.source().short_src?);
            // A field's getter is reached through mlua's own Luau.
            (!source.starts_with("__mlua")).then(|| format!("{source}:{line}: "))
        })
        .flatten()
    });
    log::warn!("{}{old} is now {new}; the old name goes with Genoma 1.0", at.unwrap_or_default());
}

/// `g.<old>`, answered by the function that has the new name.
fn old_name(lua: &Lua, g: &Table, old: &'static str, full: &'static str, new: &'static str, f: &Function) -> mlua::Result<()> {
    let f = f.clone();
    g.set(old, lua.create_function(move |lua, args: mlua::MultiValue| {
        renamed(lua, full, new);
        f.call::<mlua::MultiValue>(args)
    })?)
}

/// A workspace's table also answers `idx`, its `index` before 0.1.65.
fn old_idx(lua: &Lua, t: &Table) -> mlua::Result<()> {
    const KEY: &str = "genoma old idx";
    let meta = match lua.named_registry_value::<Option<Table>>(KEY)? {
        Some(meta) => meta,
        None => {
            let meta = lua.create_table()?;
            meta.set("__index", lua.create_function(|lua, (t, key): (Table, LuaValue)| {
                if key.as_string().is_some_and(|k| k == "idx") {
                    renamed(lua, "a workspace's idx", "index");
                    return t.raw_get::<LuaValue>("index");
                }
                Ok(LuaValue::Nil)
            })?)?;
            lua.set_named_registry_value(KEY, meta.clone())?;
            meta
        }
    };
    t.set_metatable(Some(meta))
}

struct NiriRef(Rc<Niri>);

impl UserData for NiriRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("title", |_, this| Ok(this.0.title.get()));
        // niri.focused_output → "DP-1": where a shortcut means.
        fields.add_field_method_get("focused_output", |_, this| Ok(this.0.focused_output()));
        // niri.focused → { title = …, app_id = … } or nil, on any output.
        fields.add_field_method_get("focused", |lua, this| {
            let Some(w) = this.0.focused_window() else { return Ok(LuaValue::Nil) };
            let t = lua.create_table()?;
            t.set("title", w.title)?;
            t.set("app_id", w.app_id)?;
            Ok(LuaValue::Table(t))
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // niri:active("DP-1") → { idx = 2, name = "web" } or nil
        methods.add_method("active", |lua, this, output: String| {
            let Some(w) = this.0.active(&output) else { return Ok(LuaValue::Nil) };
            let t = lua.create_table()?;
            t.set("idx", w.idx)?;
            t.set("name", w.name)?;
            Ok(LuaValue::Table(t))
        });
        // niri:workspaces("DP-1") → { { id, idx, name, active }, … } in order
        methods.add_method("workspaces", |lua, this, output: String| {
            let list = lua.create_table()?;
            for (i, w) in this.0.on_output(&output).into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("id", w.id)?;
                t.set("idx", w.idx)?;
                t.set("name", w.name)?;
                t.set("active", w.is_active)?;
                t.set("vacant", w.vacant)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        // niri:focus_workspace(id): the action, on its own connection.
        methods.add_method("focus_workspace", |_, this, id: u64| {
            this.0.focus_workspace(id).map_err(err)
        });
        // niri:focused_on("DP-1") → { title = …, app_id = … } or nil
        methods.add_method("focused_on", |lua, this, output: String| {
            let Some(w) = this.0.focused_on(&output) else { return Ok(LuaValue::Nil) };
            let t = lua.create_table()?;
            t.set("title", w.title)?;
            t.set("app_id", w.app_id)?;
            Ok(LuaValue::Table(t))
        });
    }
}

struct CompositorRef(Rc<Compositor>);

/// An id handed back by the interface: a string, or a number it read as one.
fn id_arg(v: LuaValue) -> mlua::Result<String> {
    match v {
        LuaValue::String(s) => Ok(s.to_string_lossy()),
        LuaValue::Integer(n) => Ok(n.to_string()),
        LuaValue::Number(n) if n.fract() == 0.0 => Ok((n as i64).to_string()),
        _ => Err(err("an id: a string or a whole number")),
    }
}

/// How a compositor that draws the windows itself (Stroma) is to draw them,
/// told with the next list; elsewhere nothing.
fn windows_look(t: &Table) -> mlua::Result<()> {
    let colour = |k: &str| -> mlua::Result<u32> {
        let text: String = t.get(k)?;
        let hex = text.strip_prefix('#').unwrap_or(&text);
        let full = match hex.len() {
            6 => format!("{hex}ff"),
            8 => hex.to_owned(),
            _ => String::new(),
        };
        u32::from_str_radix(&full, 16).map_err(|_| mlua::Error::runtime(format!("windows_look: {k} is not #rrggbb[aa]: {text}")))
    };
    let n = |k: &str, d: f64| t.get::<Option<f64>>(k).map(|v| v.unwrap_or(d));
    genoma_core::window_look::set(genoma_core::window_look::WindowLook {
        ring_from: colour("ring_from")?,
        ring_to: colour("ring_to")?,
        ring: colour("ring")?,
        ring_width: n("ring_width", 2.0)?.max(0.0),
        ring_angle: n("ring_angle", 165.0)?,
        radius: n("radius", 20.0)?.max(0.0),
        tint: if t.contains_key("tint")? { Some(colour("tint")?) } else { None },
        tissue: match (t.get::<Option<f64>>("tissue_opacity")?, t.get::<Option<f64>>("tissue_padding")?) {
            (None, None) => None,
            (o, p) => Some((o.unwrap_or(0.5).clamp(0.0, 1.0), p.unwrap_or(2.0).max(0.0))),
        },
    });
    Ok(())
}

fn window_table(lua: &Lua, c: &Compositor, w: genoma_services::compositor::Window) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("output", c.output_of(&w))?;
    t.set("id", w.id)?;
    t.set("title", w.title)?;
    t.set("app_id", w.app_id)?;
    t.set("workspace", w.workspace)?;
    t.set("minimized", w.minimized)?;
    t.set("pid", w.pid)?;
    t.set("floating", w.floating)?;
    t.set("urgent", w.urgent)?;
    Ok(t)
}

fn workspace_table(lua: &Lua, w: genoma_services::compositor::Workspace) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("id", w.id)?;
    t.set("index", w.idx)?;
    t.set("name", w.name)?;
    t.set("output", w.output)?;
    t.set("active", w.active)?;
    t.set("focused", w.focused)?;
    t.set("vacant", w.vacant)?;
    t.set("urgent", w.urgent)?;
    t.set("active_window", w.active_window)?;
    t.set("preset", w.preset)?;
    t.set("layout", w.layout)?;
    old_idx(lua, &t)?;
    Ok(t)
}

impl UserData for CompositorRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // compositor.name → "niri", "hyprland", "umbriel", "stroma", or "wayland" (the
        // standard protocols, where no IPC is known).
        fields.add_field_method_get("name", |_, this| Ok(this.0.name()));
        // compositor.can_minimize → whether :minimize_window does anything.
        fields.add_field_method_get("can_minimize", |_, this| Ok(this.0.can_minimize()));
        // compositor.can_power_monitors → whether :power_monitors does
        // anything: niri, Hyprland and Umbriel.
        fields.add_field_method_get("can_power_monitors", |_, this| Ok(this.0.can_power_monitors()));
        // compositor.title → the focused window's title, or nil.
        fields.add_field_method_get("title", |_, this| Ok(this.0.title.get()));
        // compositor.focused_output → "DP-1": where a shortcut means.
        fields.add_field_method_get("focused_output", |_, this| Ok(this.0.focused_output()));
        // compositor.focused → { id, title, app_id, workspace, output,
        // minimized } or nil.
        fields.add_field_method_get("focused", |lua, this| match this.0.focused_window() {
            Some(w) => Ok(LuaValue::Table(window_table(lua, &this.0, w)?)),
            None => Ok(LuaValue::Nil),
        });
        // compositor.keyboard → { layouts = { "English (US)", … }, current
        // (from 1, or nil), name }: niri and Hyprland; empty layouts elsewhere.
        fields.add_field_method_get("keyboard", |lua, this| {
            let k = this.0.keyboard.get();
            let t = lua.create_table()?;
            t.set("layouts", lua.create_sequence_from(k.layouts)?)?;
            t.set("current", k.current.map(|i| i + 1))?;
            t.set("name", k.name)?;
            t.set("latched", lua.create_sequence_from(k.latched)?)?;
            t.set("locked", lua.create_sequence_from(k.locked)?)?;
            Ok(t)
        });
        // compositor.overview → whether the compositor's overview is open
        // (niri, Umbriel).
        fields.add_field_method_get("overview", |_, this| Ok(this.0.overview.get()));
        // compositor.casts → { { id, active, pid, node, output, window }, … }:
        // the screen being captured.
        fields.add_field_method_get("casts", |lua, this| {
            let list = lua.create_table()?;
            for (i, c) in this.0.casts.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("id", c.id)?;
                t.set("active", c.active)?;
                t.set("pid", c.pid)?;
                t.set("node", c.node)?;
                t.set("output", c.output)?;
                t.set("window", c.window)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        // compositor.screenshot → { count, path }: the screenshots the
        // compositor took itself (niri), and where the last went.
        fields.add_field_method_get("screenshot", |lua, this| {
            let (count, path) = this.0.screenshot.get();
            let t = lua.create_table()?;
            t.set("count", count)?;
            t.set("path", path)?;
            Ok(t)
        });
        // compositor.gaps → { top, right, bottom, left } or nil: how far
        // windows stay from the screen's edges, where the compositor says
        // (Hyprland).
        fields.add_field_method_get("gaps", |lua, this| match this.0.gaps.get() {
            Some([top, right, bottom, left]) => {
                let t = lua.create_table()?;
                t.set("top", top)?;
                t.set("right", right)?;
                t.set("bottom", bottom)?;
                t.set("left", left)?;
                Ok(LuaValue::Table(t))
            }
            None => Ok(LuaValue::Nil),
        });
        // compositor.permissions → { { id, power, program, path, pid }, … }:
        // programs waiting to copy the screen (power "capture") or to type
        // and move the pointer ("input") until the shell answers (Stroma;
        // empty elsewhere).
        fields.add_field_method_get("permissions", |lua, this| {
            let list = lua.create_table()?;
            for (i, a) in this.0.permissions.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("id", a.id)?;
                t.set("power", a.power)?;
                t.set("program", a.program)?;
                t.set("path", a.path)?;
                t.set("pid", a.pid)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        // compositor.picking → { app_id, monitors, windows } or nil: a
        // program waiting for a source to share, chosen in Stroma's
        // overview.
        fields.add_field_method_get("picking", |lua, this| match this.0.picking.get() {
            Some(p) => {
                let t = lua.create_table()?;
                t.set("app_id", p.app_id)?;
                t.set("monitors", p.monitors)?;
                t.set("windows", p.windows)?;
                Ok(LuaValue::Table(t))
            }
            None => Ok(LuaValue::Nil),
        });
        // compositor.zoom → { ["DP-1"] = 2.5 } or nil: the outputs shown
        // larger and how many times, nil where the compositor has no zoom
        // it tells of (Stroma has).
        fields.add_field_method_get("zoom", |lua, this| match this.0.zoom.get() {
            Some(outputs) => Ok(LuaValue::Table(lua.create_table_from(outputs)?)),
            None => Ok(LuaValue::Nil),
        });
        // compositor.pointer_halo → true, false or nil: whether the pointer
        // is lit for who watches the screen (toggle_pointer_halo), nil where
        // the compositor has no such light. Stroma's.
        fields.add_field_method_get("pointer_halo", |_, this| Ok(this.0.pointer_halo.get()));
        // compositor.config → { reloads, error, changed } or nil: the
        // compositor's configuration as last read, how many times since it
        // started, why the last reading failed (nil: it worked) and the
        // files whose change it was for. Stroma's.
        fields.add_field_method_get("config", |lua, this| match this.0.config.get() {
            Some(read) => {
                let t = lua.create_table()?;
                t.set("reloads", read.reloads)?;
                t.set("error", read.error)?;
                t.set("changed", read.changed)?;
                Ok(LuaValue::Table(t))
            }
            None => Ok(LuaValue::Nil),
        });
        // compositor.combo → { n, keys = { "Super", "t" } } or nil: the last
        // combination pressed while the shell shows them (show_keys), n
        // counted so the same one twice is two. Stroma's.
        fields.add_field_method_get("combo", |lua, this| match this.0.combo.get() {
            Some((n, keys)) => {
                let t = lua.create_table()?;
                t.set("n", n)?;
                t.set("keys", keys)?;
                Ok(LuaValue::Table(t))
            }
            None => Ok(LuaValue::Nil),
        });
        // compositor.frames → { n, window, frames = { µs, … }, inputs =
        // { µs, … }, refresh = µs, made = { µs, … } } or nil: the second just gone of the
        // window followed (watch_frames), n counted so each second is
        // heard. Stroma's.
        fields.add_field_method_get("frames", |lua, this| match this.0.frames.get() {
            Some(f) => {
                let t = lua.create_table()?;
                t.set("n", f.n)?;
                t.set("window", f.window)?;
                t.set("frames", f.frames)?;
                t.set("inputs", f.inputs)?;
                t.set("refresh", f.refresh)?;
                t.set("made", f.made)?;
                Ok(LuaValue::Table(t))
            }
            None => Ok(LuaValue::Nil),
        });
        // compositor.windows → { { id, title, app_id, workspace, output,
        // minimized, pid, floating, urgent }, … }
        fields.add_field_method_get("windows", |lua, this| {
            let list = lua.create_table()?;
            for (i, w) in this.0.windows.get().into_iter().enumerate() {
                list.set(i + 1, window_table(lua, &this.0, w)?)?;
            }
            Ok(list)
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // compositor:workspaces("DP-1") → { { id, idx, name, output, active,
        // focused, vacant, urgent }, … } in order; every output's without one.
        // compositor:windows_look { ring_from = "#88a772", ring_to = "#4f643f",
        // ring = "#12160f", ring_width = 2, ring_angle = 165, radius = 20,
        // tint = "#3fbfa0" }: how a compositor that draws the windows itself
        // (Stroma) is to draw them: a ring inside each window's edge, the
        // focused one's lit from `ring_from` to `ring_to` along the angle,
        // the others' in `ring`; their corners; the colour its own glass
        // takes a hint of; how its tissues of windows are held
        // (`tissue_opacity`, `tissue_padding`).
        methods.add_method("windows_look", |_, _, t: Table| windows_look(&t));
        // compositor:windows_soften("DP-1", 3): how far out of focus it takes
        // the windows on a monitor, logical units, while something of the
        // interface stands open in front of them; 0 brings them back. It
        // moves there on the interface's `soften` timing.
        methods.add_method("windows_soften", |_, _, (output, blur): (String, f64)| {
            genoma_core::soften::set(&output, blur);
            Ok(())
        });
        methods.add_method("workspaces", |lua, this, output: Option<String>| {
            let list = lua.create_table()?;
            for (i, w) in this.0.on_output(output.as_deref()).into_iter().enumerate() {
                list.set(i + 1, workspace_table(lua, w)?)?;
            }
            Ok(list)
        });
        // compositor:active("DP-1") → the workspace shown there, or nil.
        methods.add_method("active", |lua, this, output: String| match this.0.active(&output) {
            Some(w) => Ok(LuaValue::Table(workspace_table(lua, w)?)),
            None => Ok(LuaValue::Nil),
        });
        // compositor:layout(id) → { x, y, w, h, column, row } or nil: the
        // window's tile on its output, logical units; x and y nil where the
        // compositor does not say (niri: tiled windows), column and row
        // where it has none.
        methods.add_method("layout", |lua, this, id: LuaValue| {
            let Some(l) = this.0.layout(&id_arg(id)?) else { return Ok(LuaValue::Nil) };
            let t = lua.create_table()?;
            t.set("x", l.pos.map(|p| p.0))?;
            t.set("y", l.pos.map(|p| p.1))?;
            t.set("w", l.size.0)?;
            t.set("h", l.size.1)?;
            t.set("column", l.column)?;
            t.set("row", l.row)?;
            Ok(LuaValue::Table(t))
        });
        // compositor:step_workspace(output, delta): the workspace delta
        // places down (up, negative) from the one shown on output (the
        // focused one when nil), focused; past the ends nothing happens.
        methods.add_method("step_workspace", |_, this, (output, delta): (Option<String>, i64)| {
            this.0.step_workspace(output.as_deref().filter(|o| !o.is_empty()), delta).map_err(err)
        });
        // compositor:center_window(): the focused window centred.
        methods.add_method("center_window", |_, this, ()| this.0.center_window().map_err(err));
        // compositor:refresh(): the state asked again now (Hyprland moves and
        // resizes windows without an event); nothing elsewhere.
        methods.add_method("refresh", |_, this, ()| {
            this.0.refresh();
            Ok(())
        });
        // compositor:zoom_to(times, output): the output's picture that many
        // times larger, around the pointer; 1 is out (Stroma).
        methods.add_method("zoom_to", |_, this, (times, output): (f64, Option<String>)| this.0.zoom_to(times, output.as_deref()).map_err(err));
        // compositor:toggle_pointer_halo(): the pointer lit, or no longer
        // (compositor.pointer_halo; Stroma).
        methods.add_method("toggle_pointer_halo", |_, this, ()| this.0.toggle_pointer_halo().map_err(err));
        // compositor:show_keys(on): the combinations pressed told to the
        // shell (compositor.combo), or no longer (Stroma).
        methods.add_method("show_keys", |_, this, on: bool| this.0.show_keys(on).map_err(err));
        // compositor:watch_frames(id or nil): a window's pictures told to
        // the shell once a second (compositor.frames), or none (Stroma).
        methods.add_method("watch_frames", |_, this, window: Option<String>| this.0.watch_frames(window.as_deref()).map_err(err));
        // compositor:quit(): the session ends, without the compositor asking.
        methods.add_method("quit", |_, this, ()| this.0.quit().map_err(err));
        // compositor:focused_on("DP-1") → the focused window if it is there.
        methods.add_method("focused_on", |lua, this, output: String| match this.0.focused_on(&output) {
            Some(w) => Ok(LuaValue::Table(window_table(lua, &this.0, w)?)),
            None => Ok(LuaValue::Nil),
        });
        // compositor:focus_workspace(id), :focus_window(id), :close_window(id):
        // each on a connection of its own (through the protocols, sent on the
        // runtime's next turn).
        methods.add_method("focus_workspace", |_, this, id: LuaValue| this.0.focus_workspace(&id_arg(id)?).map_err(err));
        methods.add_method("focus_window", |_, this, id: LuaValue| this.0.focus_window(&id_arg(id)?).map_err(err));
        methods.add_method("close_window", |_, this, id: LuaValue| this.0.close_window(&id_arg(id)?).map_err(err));
        // compositor:answer_permission(id, "once" | "always" | "deny"): a
        // program's question answered (Stroma: taken only from the shell).
        methods.add_method("answer_permission", |_, this, (id, answer): (u64, String)| this.0.answer_permission(id, &answer).map_err(err));
        // compositor:showing_permission(id): the shell shows this question,
        // so Stroma does not draw its own.
        methods.add_method("showing_permission", |_, this, id: u64| this.0.showing_permission(id).map_err(err));
        // compositor:showing_pick(): the shell shows what is being chosen
        // to share, so Stroma's overview drops its own field.
        methods.add_method("showing_pick", |_, this, ()| this.0.showing_pick().map_err(err));
        // compositor:cancel_pick(): nothing is shared, the choice cancelled.
        methods.add_method("cancel_pick", |_, this, ()| this.0.cancel_pick().map_err(err));
        // compositor:switch_layout("next" | "prev" | n): n from 1, as in
        // compositor.keyboard.layouts. niri and Hyprland; elsewhere an error.
        methods.add_method("switch_layout", |_, this, to: LuaValue| {
            use genoma_services::compositor::LayoutTarget;
            let target = match &to {
                LuaValue::String(s) if &*s.to_string_lossy() == "next" => LayoutTarget::Next,
                LuaValue::String(s) if &*s.to_string_lossy() == "prev" => LayoutTarget::Prev,
                LuaValue::Integer(n) if *n >= 1 => LayoutTarget::Index(*n as usize - 1),
                LuaValue::Number(n) if *n >= 1.0 && n.fract() == 0.0 => LayoutTarget::Index(*n as usize - 1),
                _ => return Err(err("\"next\", \"prev\" or a layout's place, from 1")),
            };
            this.0.switch_layout(target).map_err(err)
        });
        // compositor:minimize_window(id, minimized = true): only where
        // compositor.can_minimize; elsewhere an error.
        methods.add_method("minimize_window", |_, this, (id, minimized): (LuaValue, Option<bool>)| {
            this.0.minimize_window(&id_arg(id)?, minimized.unwrap_or(true)).map_err(err)
        });
        // compositor:power_monitors(on): every monitor off (false) or back
        // on (true), through DPMS. Only where compositor.can_power_monitors;
        // elsewhere an error.
        methods.add_method("power_monitors", |_, this, on: bool| this.0.power_monitors(on).map_err(err));
    }
}

struct VitalsRef(Rc<Vitals>);

impl UserData for VitalsRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("cpu", |_, this| Ok(this.0.cpu.get()));
        fields.add_field_method_get("ram", |_, this| Ok(this.0.ram.get()));
        fields.add_field_method_get("gpu", |_, this| Ok(this.0.gpu.get()));
        fields.add_field_method_get("gpu_clock", |_, this| Ok(this.0.gpu_clock.get()));
        fields.add_field_method_get("cpu_clock", |_, this| Ok(this.0.cpu_clock.get()));
        fields.add_field_method_get("cpu_temp", |_, this| Ok(this.0.cpu_temp.get()));
        fields.add_field_method_get("gpu_temp", |_, this| Ok(this.0.gpu_temp.get()));
        // vitals.sensors → { { kind, chip, label, value, high, critical }, … }
        fields.add_field_method_get("sensors", |lua, this| {
            let list = lua.create_table()?;
            for (i, s) in this.0.sensors.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("kind", s.kind)?;
                t.set("chip", s.chip)?;
                t.set("label", s.label)?;
                t.set("value", s.value)?;
                t.set("high", s.high)?;
                t.set("critical", s.critical)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
    }
}

struct PowerRef(Rc<Power>);

impl UserData for PowerRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // power.battery → { present, laptop, level 0…1, state, time_to_empty,
        // time_to_full }, the display device as UPower sums it.
        fields.add_field_method_get("battery", |lua, this| {
            let b = this.0.battery.get();
            let t = lua.create_table()?;
            t.set("present", b.present)?;
            t.set("laptop", b.laptop)?;
            t.set("level", b.level)?;
            t.set("state", b.state)?;
            t.set("time_to_empty", b.time_to_empty)?;
            t.set("time_to_full", b.time_to_full)?;
            t.set("energy_rate", b.energy_rate)?;
            Ok(t)
        });
        fields.add_field_method_get("on_battery", |_, this| Ok(this.0.on_battery.get()));
        fields.add_field_method_get("profile", |_, this| Ok(this.0.profile.get()));
        fields.add_field_method_get("profiles", |_, this| Ok(this.0.profiles.get()));
        // power.degraded: why performance is held back, or "".
        fields.add_field_method_get("degraded", |_, this| Ok(this.0.degraded.get()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // power:set_profile("balanced"): the daemon's answer comes back as
        // power.profile.
        methods.add_method("set_profile", |_, this, profile: String| {
            this.0.set_profile(profile);
            Ok(())
        });
    }
}

struct NetworkRef(Rc<Network>);

impl UserData for NetworkRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("available", |_, this| Ok(this.0.available.get()));
        // "unknown", "none", "portal", "limited", "full"
        fields.add_field_method_get("connectivity", |_, this| Ok(this.0.connectivity.get()));
        fields.add_field_method_get("can_check", |_, this| Ok(this.0.can_check.get()));
        fields.add_field_method_get("wifi_enabled", |_, this| Ok(this.0.wifi_enabled.get()));
        fields.add_field_method_get("wifi_hardware", |_, this| Ok(this.0.wifi_hardware.get()));
        // Why the last join failed, or "".
        fields.add_field_method_get("error", |_, this| Ok(this.0.failure.get()));
        fields.add_field_method_get("failure", |lua, this| {
            renamed(lua, "network.failure", "network.error");
            Ok(this.0.failure.get())
        });
        // network.devices → { { interface, kind, state, connected, carrier,
        // speed, connection }, … }, the connected ones first.
        fields.add_field_method_get("devices", |lua, this| {
            let list = lua.create_table()?;
            for (i, d) in this.0.devices.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("interface", d.interface)?;
                t.set("kind", d.kind)?;
                t.set("state", d.state)?;
                t.set("connected", d.connected)?;
                t.set("carrier", d.carrier)?;
                t.set("speed", d.speed)?;
                t.set("connection", d.connection)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        // network.networks → { { ssid, strength 0…1, secured, connected,
        // frequency, known }, … }: the connected one first, then by strength.
        fields.add_field_method_get("networks", |lua, this| {
            let list = lua.create_table()?;
            for (i, n) in this.0.networks.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("ssid", n.ssid)?;
                t.set("strength", n.strength)?;
                t.set("secured", n.secured)?;
                t.set("connected", n.connected)?;
                t.set("frequency", n.frequency)?;
                t.set("known", n.known)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        // network.saved → { "ssid", … }: every network a saved profile
        // knows, in range or not, by name.
        fields.add_field_method_get("saved", |_, this| Ok(this.0.saved.get()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("set_wifi_enabled", |_, this, on: bool| {
            this.0.set_wifi_enabled(on);
            Ok(())
        });
        // network:set_scanning(true) while a list is on screen, false after.
        methods.add_method("set_scanning", |_, this, on: bool| {
            this.0.set_scanning(on);
            Ok(())
        });
        methods.add_method("check_connectivity", |_, this, ()| {
            this.0.check_connectivity();
            Ok(())
        });
        // network:join("ssid") through its saved profile, or
        // network:join("ssid", "password") with a new one.
        methods.add_method("join", |_, this, (ssid, password): (String, Option<String>)| {
            this.0.join(ssid, password);
            Ok(())
        });
        methods.add_method("leave", |_, this, ()| {
            this.0.leave();
            Ok(())
        });
        methods.add_method("forget", |_, this, ssid: String| {
            this.0.forget(ssid);
            Ok(())
        });
    }
}

struct MediaRef(Rc<Media>);

impl UserData for MediaRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // media.players → { { name, identity, desktop_entry, status, title,
        // artist, album, album_artist, art_url, length, track_id, rate,
        // can_play, can_pause, can_go_next, can_go_previous, can_seek,
        // can_control, position_supported }, … }, in the order they came.
        fields.add_field_method_get("players", |lua, this| {
            let list = lua.create_table()?;
            for (i, p) in this.0.players.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("name", p.name)?;
                t.set("identity", p.identity)?;
                t.set("desktop_entry", p.desktop_entry)?;
                t.set("status", p.status)?;
                t.set("title", p.title)?;
                t.set("artist", p.artist)?;
                t.set("album", p.album)?;
                t.set("album_artist", p.album_artist)?;
                t.set("art_url", p.art_url)?;
                t.set("length", p.length)?;
                t.set("track_id", p.track_id)?;
                t.set("rate", p.rate)?;
                t.set("can_play", p.can_play)?;
                t.set("can_pause", p.can_pause)?;
                t.set("can_go_next", p.can_go_next)?;
                t.set("can_go_previous", p.can_go_previous)?;
                t.set("can_seek", p.can_seek)?;
                t.set("can_control", p.can_control)?;
                t.set("position_supported", p.position_supported)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // media:position(name) → seconds now: the last reading carried forward
        // at the rate. It is not a signal: what draws progress asks it on its
        // own beat.
        methods.add_method("position", |_, this, name: String| {
            let players = this.0.players.get_untracked().unwrap_or_default();
            Ok(players.iter().find(|p| p.name == name).map(|p| p.position_now()))
        });
        for (method, action) in [
            ("play_pause", 0u8),
            ("play", 1),
            ("pause", 2),
            ("stop", 3),
            ("next", 4),
            ("previous", 5),
        ] {
            methods.add_method(method, move |_, this, name: String| {
                let action = match action {
                    0 => Action::PlayPause,
                    1 => Action::Play,
                    2 => Action::Pause,
                    3 => Action::Stop,
                    4 => Action::Next,
                    _ => Action::Previous,
                };
                this.0.act(name, action);
                Ok(())
            });
        }
        // media:seek(name, seconds) forward or back; media:set_position(name,
        // seconds) from the start.
        methods.add_method("seek", |_, this, (name, by): (String, f64)| {
            this.0.act(name, Action::Seek(by));
            Ok(())
        });
        methods.add_method("set_position", |_, this, (name, at): (String, f64)| {
            this.0.act(name, Action::SetPosition(at));
            Ok(())
        });
    }
}

struct AudioRef(Rc<Audio>);

impl UserData for AudioRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // audio.nodes → { { id, name, description, nickname, media_class,
        // kind, properties = { … }, has_volume, volume, channels, muted }, … }
        fields.add_field_method_get("nodes", |lua, this| {
            let list = lua.create_table()?;
            for (i, n) in this.0.nodes.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("id", n.id)?;
                t.set("name", n.name)?;
                t.set("description", n.description)?;
                t.set("nickname", n.nickname)?;
                t.set("media_class", n.media_class)?;
                t.set("kind", n.kind)?;
                let props = lua.create_table()?;
                for (k, v) in n.properties {
                    props.set(k, v)?;
                }
                t.set("properties", props)?;
                t.set("has_volume", n.has_volume)?;
                t.set("volume", n.volume)?;
                t.set("channels", n.channels)?;
                t.set("muted", n.muted)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        // audio.links → { { id, output, input, active }, … }: from the output
        // node to the input node, which is how Privacy tells who captures.
        fields.add_field_method_get("links", |lua, this| {
            let list = lua.create_table()?;
            for (i, l) in this.0.links.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("id", l.id)?;
                t.set("output", l.output)?;
                t.set("input", l.input)?;
                t.set("active", l.active)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        // The defaults by `node.name`, as PipeWire keeps them.
        fields.add_field_method_get("default_sink", |_, this| Ok(this.0.default_sink.get()));
        fields.add_field_method_get("default_source", |_, this| Ok(this.0.default_source.get()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("set_volume", |_, this, (id, volume): (u32, f64)| {
            this.0.set_volume(id, volume);
            Ok(())
        });
        methods.add_method("set_mute", |_, this, (id, muted): (u32, bool)| {
            this.0.set_mute(id, muted);
            Ok(())
        });
        // audio:set_default(id): a sink or a source, by its kind.
        methods.add_method("set_default", |_, this, id: u32| {
            this.0.set_default(id);
            Ok(())
        });
    }
}

struct BluetoothRef(Rc<Bluetooth>);

fn bluetooth_error(lua: &Lua, b: &Bluetooth) -> mlua::Result<Option<Table>> {
    let Some((address, error)) = b.failure.get() else { return Ok(None) };
    let t = lua.create_table()?;
    t.set("address", address)?;
    t.set("error", error)?;
    Ok(Some(t))
}

impl UserData for BluetoothRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // bluetooth.adapter → { name, address, powered, discovering,
        // discoverable, pairable }, or nil without one.
        fields.add_field_method_get("adapter", |lua, this| {
            let Some(a) = this.0.adapter.get() else { return Ok(LuaValue::Nil) };
            let t = lua.create_table()?;
            t.set("name", a.name)?;
            t.set("address", a.address)?;
            t.set("powered", a.powered)?;
            t.set("discovering", a.discovering)?;
            t.set("discoverable", a.discoverable)?;
            t.set("pairable", a.pairable)?;
            Ok(LuaValue::Table(t))
        });
        // bluetooth.devices → { { address, name, device_name, icon, paired,
        // trusted, connected, blocked, battery (0…1 or nil), busy }, … }
        fields.add_field_method_get("devices", |lua, this| {
            let list = lua.create_table()?;
            for (i, d) in this.0.devices.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("address", d.address)?;
                t.set("name", d.name)?;
                t.set("device_name", d.device_name)?;
                t.set("icon", d.icon)?;
                t.set("paired", d.paired)?;
                t.set("trusted", d.trusted)?;
                t.set("connected", d.connected)?;
                t.set("blocked", d.blocked)?;
                t.set("battery", d.battery)?;
                t.set("busy", d.busy)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        // bluetooth.error → { address, error } for the last failed call.
        fields.add_field_method_get("error", |lua, this| bluetooth_error(lua, &this.0));
        fields.add_field_method_get("failure", |lua, this| {
            renamed(lua, "bluetooth.failure", "bluetooth.error");
            bluetooth_error(lua, &this.0)
        });
        // bluetooth.agent: whether this program answers BlueZ's pairing
        // questions (bluetooth:serve_agent()).
        fields.add_field_method_get("agent", |_, this| Ok(this.0.agent.get()));
        // bluetooth.prompt → { id, address, name, kind, code, service }, the
        // question the pairing agent waits on, or nil. kind: "confirm",
        // "display", "pin", "passkey", "authorize".
        fields.add_field_method_get("prompt", |lua, this| {
            let Some(p) = this.0.prompt.get() else { return Ok(LuaValue::Nil) };
            let t = lua.create_table()?;
            t.set("id", p.id)?;
            t.set("address", p.address)?;
            t.set("name", p.name)?;
            t.set("kind", p.kind)?;
            t.set("code", p.code)?;
            t.set("service", p.service)?;
            Ok(LuaValue::Table(t))
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // bluetooth:serve_agent(): answers BlueZ's pairing questions from
        // here on, as the default agent. One program on a desktop should.
        methods.add_method("serve_agent", |_, this, ()| {
            this.0.serve_agent();
            Ok(())
        });
        // bluetooth:accept(id, text?): yes, or what was typed for "pin" and
        // "passkey"; bluetooth:reject(id): no.
        methods.add_method("accept", |_, this, (id, text): (u64, Option<String>)| {
            this.0.accept(id, text);
            Ok(())
        });
        methods.add_method("reject", |_, this, id: u64| {
            this.0.reject(id);
            Ok(())
        });
        methods.add_method("set_powered", |_, this, on: bool| {
            this.0.set_powered(on);
            Ok(())
        });
        // bluetooth:set_discovering(true) while a list is open, false after.
        methods.add_method("set_discovering", |_, this, on: bool| {
            this.0.set_discovering(on);
            Ok(())
        });
        methods.add_method("forget", |_, this, address: String| {
            this.0.forget(&address);
            Ok(())
        });
        methods.add_method("set_trusted", |_, this, (address, on): (String, bool)| {
            this.0.on_device(&address, DeviceCall::Trusted(on));
            Ok(())
        });
        for (method, call) in [("connect", 0u8), ("disconnect", 1), ("pair", 2), ("cancel_pair", 3)] {
            methods.add_method(method, move |_, this, address: String| {
                let call = match call {
                    0 => DeviceCall::Connect,
                    1 => DeviceCall::Disconnect,
                    2 => DeviceCall::Pair,
                    _ => DeviceCall::CancelPair,
                };
                this.0.on_device(&address, call);
                Ok(())
            });
        }
    }
}

struct IdleRef(Rc<Idle>);

impl UserData for IdleRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // Whether the compositor offers ext-idle-notify.
        fields.add_field_method_get("available", |_, this| Ok(this.0.available.get()));
        // No input for the seconds `after` asked, and nothing inhibiting idle.
        fields.add_field_method_get("idle", |_, this| Ok(this.0.is_idle(genoma_services::idle::DEFAULT)));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // idle:after(seconds): idle is declared after that long without
        // input; 0 stops asking.
        methods.add_method("after", |_, this, seconds: f64| {
            this.0.set_timeout(genoma_services::idle::DEFAULT, seconds.max(0.0).round() as u32);
            Ok(())
        });
        // idle:watch(name, seconds): a timeout of its own, beside the others;
        // 0 stops asking. idle:is_idle(name) says whether it has passed.
        methods.add_method("watch", |_, this, (name, seconds): (String, f64)| {
            this.0.set_timeout(&name, seconds.max(0.0).round() as u32);
            Ok(())
        });
        methods.add_method("is_idle", |_, this, name: String| Ok(this.0.is_idle(&name)));
    }
}

struct LockRef(Rc<Lock>);

impl UserData for LockRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // Whether the compositor offers ext-session-lock.
        fields.add_field_method_get("available", |_, this| Ok(this.0.available.get()));
        // Every output is covered, as the compositor says.
        fields.add_field_method_get("locked", |_, this| Ok(this.0.locked.get()));
        // The compositor refused the lock, or ended it on its own.
        fields.add_field_method_get("finished", |_, this| Ok(this.0.finished.get()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // lock:lock(): the compositor is asked to lock the session, and the
        // interface's "lock" surfaces are made, one per output. Once.
        methods.add_method("lock", |_, this, ()| {
            this.0.wanted.set(true);
            Ok(())
        });
        // lock:unlock(): the session opens again and the lock surfaces go.
        // Only the interface can say it; a process that dies leaves the
        // compositor holding the outputs locked.
        methods.add_method("unlock", |_, this, ()| {
            this.0.wanted.set(false);
            Ok(())
        });
    }
}

struct ClipboardRef(Rc<Clipboard>);

impl UserData for ClipboardRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // Whether the compositor offers ext-data-control.
        fields.add_field_method_get("available", |_, this| Ok(this.0.available.get()));
        // clipboard.types → { "text/plain;charset=utf-8", "image/png", … }:
        // what the current copy is offered as; empty with nothing copied.
        fields.add_field_method_get("types", |_, this| Ok(this.0.types.get()));
        // clipboard.history → { { text, at }, … }: the texts copied, newest
        // first, each once; in memory only, a copy a password manager marks
        // secret left out.
        fields.add_field_method_get("history", |lua, this| {
            let list = lua.create_table()?;
            for (i, c) in this.0.history.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("text", c.text)?;
                t.set("at", c.at)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        // The current copy as text, when it is text and up to 1 MiB; "".
        fields.add_field_method_get("text", |_, this| Ok(this.0.text.get()));
        // Moves on every copy, the same text copied twice included.
        fields.add_field_method_get("changed", |_, this| Ok(this.0.changed.get()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // clipboard:set_text("…"): the shell owns the clipboard, the text
        // offered as every text type programs look for. It stays after the
        // program that copied before is gone.
        methods.add_method("set_text", |_, this, text: String| {
            let types = TEXT_TYPES.iter().map(|t| t.to_string()).collect();
            this.0.ask(ClipboardRequest::Set { types, data: text.into_bytes() });
            Ok(())
        });
        // clipboard:offer({ ["text/uri-list"] = "file:///…\r\n", … }): as
        // many types as given, each with its own content.
        methods.add_method("offer", |_, this, all: Table| {
            let mut offered = Vec::new();
            for pair in all.pairs::<String, mlua::LuaString>() {
                let (mime, data) = pair?;
                offered.push((mime, data.as_bytes().to_vec()));
            }
            this.0.ask(ClipboardRequest::Offer(offered));
            Ok(())
        });
        // clipboard:read("text/uri-list", function(data) end): the current
        // copy in one of its types; nil when it is not offered in it, or is
        // not given whole.
        methods.add_method("read", |_, this, (mime, f): (String, Function)| {
            let owner = genoma_core::reactive::current_owner();
            this.0.read_as(
                &mime,
                Box::new(move |data| {
                    let Some(lua) = f.weak_lua().try_upgrade() else { return };
                    match data.map(|d| lua.create_string(&d)).transpose() {
                        Ok(data) => io::call(&f, "clipboard read", data, owner),
                        Err(e) => log::error!("clipboard read: {e}"),
                    }
                }),
            );
            Ok(())
        });
        // clipboard:set("image/png", "~/…/shot.png"): a file's content on the
        // clipboard, offered as the type (or list of types) given. The file
        // is read now; changing it afterwards changes nothing.
        methods.add_method("set", |_, this, (types, path): (LuaValue, String)| {
            let types: Vec<String> = match types {
                LuaValue::String(s) => vec![s.to_string_lossy()],
                LuaValue::Table(t) => t.sequence_values::<String>().collect::<mlua::Result<_>>()?,
                _ => return Err(err("clipboard:set: a type or a list of types, then a path")),
            };
            let data = std::fs::read(crate::io::expand(&path)).map_err(|e| err(&format!("clipboard:set: {path}: {e}")))?;
            this.0.ask(ClipboardRequest::Set { types, data });
            Ok(())
        });
        // clipboard:clear(): nothing on the clipboard.
        methods.add_method("clear", |_, this, ()| {
            this.0.ask(ClipboardRequest::Clear);
            Ok(())
        });
        // clipboard:save("image/png", "~/…/1.png") → true when the current
        // copy is offered in that type: the program that copied writes it
        // into the file, which is complete once that program is done.
        // clipboard:forget(i): the history's entry i (from 1) taken out.
        methods.add_method("forget", |_, this, index: usize| {
            this.0.forget(index.saturating_sub(1));
            Ok(())
        });
        methods.add_method("clear_history", |_, this, ()| {
            this.0.clear_history();
            Ok(())
        });
        // clipboard:keep(n): how many texts the history keeps (50).
        methods.add_method("keep", |_, this, n: usize| {
            this.0.history_limit.set(n.max(1));
            Ok(())
        });
        methods.add_method("save", |_, this, (mime, path): (String, String)| {
            if !this.0.types.get_untracked().unwrap_or_default().contains(&mime) {
                return Ok(false);
            }
            this.0.ask(ClipboardRequest::Save { mime, path: crate::io::expand(&path) });
            Ok(true)
        });
    }
}

struct AppsRef(Rc<Apps>);

/// One application as Luau sees it.
fn app_table(lua: &Lua, a: AppEntry) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("id", a.id)?;
    t.set("name", a.name)?;
    t.set("generic_name", a.generic_name)?;
    t.set("comment", a.comment)?;
    t.set("icon", a.icon)?;
    t.set("exec", a.exec)?;
    t.set("path", a.path)?;
    t.set("terminal", a.terminal)?;
    t.set("startup_class", a.startup_class)?;
    t.set("keywords", a.keywords)?;
    t.set("categories", a.categories)?;
    t.set("file", a.file.display().to_string())?;
    let actions = lua.create_table()?;
    for (i, x) in a.actions.into_iter().enumerate() {
        let at = lua.create_table()?;
        at.set("id", x.id)?;
        at.set("name", x.name)?;
        at.set("icon", x.icon)?;
        actions.set(i + 1, at)?;
    }
    t.set("actions", actions)?;
    Ok(t)
}

impl UserData for AppsRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // apps.list → { app, … } by name: what the menu offers.
        fields.add_field_method_get("list", |lua, this| {
            let list = lua.create_table()?;
            for (i, a) in this.0.all().into_iter().enumerate() {
                list.set(i + 1, app_table(lua, a)?)?;
            }
            Ok(list)
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // apps:search("fire", 20) → the best matches first; with nothing
        // typed, the most used first. A binding that calls it follows the list.
        methods.add_method("search", |lua, this, (query, limit): (String, Option<usize>)| {
            let list = lua.create_table()?;
            for (i, a) in this.0.search(&query, limit.unwrap_or(0)).into_iter().enumerate() {
                list.set(i + 1, app_table(lua, a)?)?;
            }
            Ok(list)
        });
        // apps:find("firefox") → the application a window's app_id or class,
        // or a process's name, belongs to, or nil.
        methods.add_method("find", |lua, this, name: String| match this.0.find(&name) {
            Some(a) => Ok(LuaValue::Table(app_table(lua, a)?)),
            None => Ok(LuaValue::Nil),
        });
        // apps:launch(id, action, { files… }): started out of the shell's
        // session, and counted for the ranking.
        // apps:launch(id, action?, files?, token?): the token from
        // g.activation_token gives its window the focus.
        methods.add_method(
            "launch",
            |_, this, (id, action, files, token): (String, Option<String>, Option<Vec<String>>, Option<String>)| {
                this.0.launch(&id, action.as_deref(), &files.unwrap_or_default(), token.as_deref()).map_err(err)
            },
        );
        // apps:terminal(folder, token?): the desktop's terminal, in a folder.
        methods.add_method("terminal", |_, this, (folder, token): (mlua::LuaString, Option<String>)| {
            this.0.terminal(&mime::path_of(&folder), token.as_deref()).map_err(err)
        });
        // apps:usage(id) → { count, last }: how often and when last started.
        methods.add_method("usage", |lua, this, id: String| {
            let u = this.0.usage(&id);
            let t = lua.create_table()?;
            t.set("count", u.count)?;
            t.set("last", u.last)?;
            Ok(t)
        });
        // apps:refresh(): read again, after an installation.
        methods.add_method("refresh", |_, this, ()| {
            this.0.refresh();
            Ok(())
        });
    }
}

struct SpectrumRef(Rc<Spectrum>);

/// A hold on the spectrum: `:release()` lets it go. The third: whether it
/// asked for the stereo image.
struct SpectrumHold(Rc<Spectrum>, std::cell::Cell<bool>, bool);

impl UserData for SpectrumHold {
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("release", |_, this, ()| {
            if this.1.replace(false) {
                this.0.release(this.2);
            }
            Ok(())
        });
    }
}

impl UserData for SpectrumRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // spectrum.left / .right → { 0…1, … } low to high, 64 a channel;
        // empty while nobody holds it.
        fields.add_field_method_get("left", |_, this| Ok(this.0.left.get()));
        fields.add_field_method_get("right", |_, this| Ok(this.0.right.get()));
        // The loudest band of either, 0…1.
        fields.add_field_method_get("level", |_, this| Ok(this.0.level.get()));
        // Whether the capture runs.
        fields.add_field_method_get("running", |_, this| Ok(this.0.wanted.get()));
        // The stereo image, while a hold asked for it: each band's
        // direction in radians (0 ahead, +stage the right speaker, -stage
        // the left), diffuseness and energy, 0…1.
        fields.add_field_method_get("azimuth", |_, this| Ok(this.0.azimuth.get()));
        fields.add_field_method_get("diffuseness", |_, this| Ok(this.0.diffuseness.get()));
        fields.add_field_method_get("energy", |_, this| Ok(this.0.energy.get()));
        // Half the stereo stage, radians: where a speaker stands.
        fields.add_field_method_get("stage", |_, _| Ok(genoma_services::spectrum::dsp::STAGE_HALF_ANGLE));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // spectrum:hold() → a hold: the capture runs while any is held.
        // spectrum:hold { imaging = true }: the stereo image with it.
        methods.add_method("hold", |_, this, options: Option<Table>| {
            let imaging = match options {
                Some(t) => t.get::<Option<bool>>("imaging")?.unwrap_or(false),
                None => false,
            };
            this.0.hold(imaging);
            Ok(SpectrumHold(this.0.clone(), std::cell::Cell::new(true), imaging))
        });
        // spectrum:listen_to("input" | "output"): the microphone or what
        // leaves the machine, from the next start.
        methods.add_method("listen_to", |_, this, source: String| {
            this.0.input.set(source == "input");
            Ok(())
        });
    }
}

struct BrightnessRef(Rc<Brightness>);

impl UserData for BrightnessRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // brightness.displays → { { kind, connector, model, value, max }, … },
        // the backlight first. value is 0…1, or nil until read.
        fields.add_field_method_get("displays", |lua, this| {
            let list = lua.create_table()?;
            for (i, d) in this.0.displays.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("kind", d.kind)?;
                t.set("connector", d.connector)?;
                t.set("model", d.model)?;
                t.set("value", d.value)?;
                t.set("max", d.max)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        fields.add_field_method_get("available", |_, this| Ok(!this.0.displays.get().is_empty()));
        fields.add_field_method_get("detecting", |_, this| Ok(this.0.detecting.get()));
        fields.add_field_method_get("error", |_, this| Ok(this.0.error.get()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // brightness:value("DP-1") → 0…1 or nil; the first display's
        // without a connector.
        methods.add_method("value", |_, this, connector: Option<String>| Ok(this.0.value(connector.as_deref())));
        // brightness:set(0.4, "DP-1"): the first display without a connector.
        methods.add_method("set", |_, this, (fraction, connector): (f64, Option<String>)| {
            this.0.set(fraction, connector.as_deref()).map_err(err)
        });
        methods.add_method("refresh", |_, this, ()| {
            this.0.refresh();
            Ok(())
        });
    }
}

struct DrivesRef(Rc<Drives>);

impl UserData for DrivesRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // drives.list → { { id, name, device, can_power_off, is_loop, fixed, rate,
        // busy, error, volumes = { { device, label, kind, size, mounts,
        // free }, … } }, … }
        fields.add_field_method_get("list", |lua, this| {
            let list = lua.create_table()?;
            for (i, d) in this.0.drives.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("id", d.id)?;
                t.set("name", d.name)?;
                t.set("device", d.device)?;
                t.set("can_power_off", d.can_power_off)?;
                t.set("is_loop", d.is_loop)?;
                t.set("fixed", d.fixed)?;
                t.set("rate", d.rate)?;
                t.set("busy", d.busy)?;
                t.set("error", d.error)?;
                let volumes = lua.create_table()?;
                for (j, v) in d.volumes.into_iter().enumerate() {
                    let vt = lua.create_table()?;
                    vt.set("device", v.device)?;
                    vt.set("label", v.label)?;
                    vt.set("kind", v.kind)?;
                    vt.set("size", v.size)?;
                    vt.set("mounts", lua.create_sequence_from(v.mounts)?)?;
                    vt.set("free", v.free)?;
                    volumes.set(j + 1, vt)?;
                }
                t.set("volumes", volumes)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // drives:mount("/dev/sdb1"), :unmount("/dev/sdb1"): through udisks,
        // which asks polkit; the drive is busy until it answers.
        methods.add_method("mount", |_, this, device: String| this.0.mount(&device).map_err(err));
        methods.add_method("unmount", |_, this, device: String| this.0.unmount(&device).map_err(err));
        // drives:eject(id): every volume unmounted, then the power off.
        methods.add_method("eject", |_, this, id: String| this.0.eject(&id).map_err(err));
        // drives:include_loops(true): this user's loop devices count too.
        methods.add_method("include_loops", |_, this, on: bool| {
            this.0.include_loops(on);
            Ok(())
        });
        // drives:include_fixed(true): the internal disks too, by their
        // volumes mounted outside the system.
        methods.add_method("include_fixed", |_, this, on: bool| {
            this.0.include_fixed(on);
            Ok(())
        });
    }
}

struct ProcessesRef(Rc<Processes>);

impl UserData for ProcessesRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("list", |lua, this| {
            let list = lua.create_table()?;
            for (i, p) in this.0.list.get().iter().enumerate() {
                let t = lua.create_table_with_capacity(0, 17)?;
                t.set("pid", p.pid)?;
                t.set("parent", p.parent)?;
                t.set("uid", p.uid)?;
                t.set("name", p.name.as_str())?;
                t.set("command", lua.create_sequence_from(p.command.iter().map(String::as_str))?)?;
                t.set("exe", p.exe.as_deref())?;
                t.set("state", p.state.to_string())?;
                t.set("kernel", p.kernel)?;
                t.set("threads", p.threads)?;
                t.set("started", p.started)?;
                t.set("cpu", p.cpu)?;
                t.set("memory", p.memory)?;
                t.set("gpu", p.gpu)?;
                t.set("vram", p.vram)?;
                t.set("read", p.read)?;
                t.set("written", p.written)?;
                t.set("cgroup", p.cgroup.as_str())?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        fields.add_field_method_get("uid", |_, _| Ok(processes::uid()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // processes:watch(true, 2): read every two seconds; false stops.
        methods.add_method("watch", |_, this, (on, interval): (bool, Option<f64>)| {
            let interval = interval.filter(|s| s.is_finite() && *s > 0.0).map(|s| std::time::Duration::from_secs_f64(s.min(3600.0)));
            this.0.watch(on, interval);
            Ok(())
        });
        // processes:signal(pid, started, "term") → true, or false and why.
        methods.add_method("signal", |_, this, (pid, started, name): (i32, u64, String)| {
            let number = processes::signal_number(&name)
                .ok_or_else(|| err(format!("processes:signal: no signal \"{name}\" (term, kill, stop, continue, interrupt, hangup)")))?;
            Ok(match this.0.signal(pid, started, number) {
                Ok(()) => (true, None),
                Err(e) => (false, Some(e)),
            })
        });
    }
}

/// The controllers, and whose what a handler starts is.
struct GamepadRef(Rc<Gamepad>, Rc<std::cell::Cell<Option<usize>>>);

impl UserData for GamepadRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // gamepad.pads → { { id, name, kind }, … }, in the order they came.
        fields.add_field_method_get("pads", |lua, this| {
            let list = lua.create_table()?;
            for (i, p) in this.0.pads.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("id", p.id)?;
                t.set("name", p.name)?;
                t.set("kind", p.kind)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        fields.add_field_method_get("used", |_, this| Ok(this.0.used.get()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // gamepad:axes(pad?) → { left_x, left_y, right_x, right_y,
        // left_trigger, right_trigger }; the one used last without a pad.
        methods.add_method("axes", |lua, this, pad: Option<u32>| {
            let t = lua.create_table()?;
            for (axis, v) in gamepad::AXES.into_iter().zip(this.0.axes(pad)) {
                t.set(axis, v)?;
            }
            Ok(t)
        });
        // gamepad:on_button(function(button, down, pad) end): from now on,
        // until what asks is disposed.
        methods.add_method("on_button", |_, this, f: Function| {
            let (pads, owner) = (this.0.clone(), this.1.clone());
            let first = std::cell::Cell::new(true);
            Effect::new(move || {
                let press = pads.press.get();
                // The last press before it asked is not its business.
                let (false, Some(p)) = (first.replace(false), press) else { return };
                owned_by(owner.get(), || {
                    if let Err(e) = f.call::<()>((gamepad::BUTTONS[p.button], p.down, p.pad)) {
                        log::error!("gamepad:on_button: {e}");
                    }
                });
            });
            Ok(())
        });
        methods.add_method("listen", |_, this, when: String| {
            this.0.listen(match when.as_str() {
                "focused" => Listen::Focused,
                "always" => Listen::Always,
                "never" => Listen::Never,
                other => return Err(err(format!("gamepad:listen: \"focused\", \"always\" or \"never\", not {other:?}"))),
            });
            Ok(())
        });
        methods.add_method("navigate", |_, this, on: bool| {
            this.0.navigates.set(on);
            Ok(())
        });
    }
}

struct TypingRef(Rc<Typing>);

impl UserData for TypingRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("can_follow", |_, this| Ok(this.0.can_follow.get()));
        fields.add_field_method_get("can_press", |_, this| Ok(this.0.can_press.get()));
        fields.add_field_method_get("following", |_, this| {
            Ok(match this.0.follows.get() {
                Follows::No => "no",
                Follows::Yes => "yes",
                Follows::Taken => "taken",
            })
        });
        // typing.wanted → { purpose, secret, multiline, before, selected,
        // after }, or nil while no field wants text.
        fields.add_field_method_get("wanted", |lua, this| {
            let Some(w) = this.0.wanted.get() else { return Ok(LuaValue::Nil) };
            let t = lua.create_table()?;
            t.set("purpose", w.purpose)?;
            t.set("secret", w.secret)?;
            t.set("multiline", w.multiline)?;
            t.set("before", w.before)?;
            t.set("selected", w.selected)?;
            t.set("after", w.after)?;
            Ok(LuaValue::Table(t))
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("follow", |_, this, on: bool| {
            this.0.follow.set(on);
            Ok(())
        });
        methods.add_method("text", |_, this, text: String| {
            this.0.ask(TypingRequest::Text(text));
            Ok(())
        });
        methods.add_method("compose", |_, this, text: String| {
            this.0.ask(TypingRequest::Compose(text));
            Ok(())
        });
        methods.add_method("erase", |_, this, n: Option<u32>| {
            this.0.ask(TypingRequest::Erase(n.unwrap_or(1)));
            Ok(())
        });
        // typing:key("c", { ctrl = true }); typing:key("Left", { down = true })
        // holds it until down = false.
        methods.add_method("key", |_, this, (name, how): (String, Option<Table>)| {
            let on = |k: &str| how.as_ref().map_or(Ok(None), |t| t.get::<Option<bool>>(k));
            let mods = TypingMods {
                ctrl: on("ctrl")?.unwrap_or(false),
                shift: on("shift")?.unwrap_or(false),
                alt: on("alt")?.unwrap_or(false),
                logo: on("logo")?.unwrap_or(false),
            };
            this.0.ask(TypingRequest::Key(name, mods, on("down")?));
            Ok(())
        });
    }
}

struct LocalSendRef(Rc<LocalSend>);

fn localsend_device(lua: &Lua, d: &LocalSendDevice) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("id", d.fingerprint.as_str())?;
    t.set("alias", d.alias.as_str())?;
    t.set("model", d.model.as_str())?;
    t.set("type", d.kind.as_str())?;
    t.set("address", d.address.to_string())?;
    t.set("port", d.port)?;
    Ok(t)
}

fn localsend_transfer(lua: &Lua, x: &LocalSendTransfer) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("id", x.id)?;
    t.set("outgoing", x.outgoing)?;
    t.set("peer", localsend_device(lua, &x.peer)?)?;
    t.set("stage", x.stage.name())?;
    t.set("over", x.stage.over())?;
    t.set("total", x.total)?;
    t.set("moved", x.moved)?;
    t.set("rate", x.rate)?;
    t.set("error", x.error.as_str())?;
    if let Some(folder) = &x.folder {
        t.set("folder", folder.to_string_lossy())?;
    }
    let files = lua.create_table()?;
    for (i, item) in x.items.iter().enumerate() {
        let f = lua.create_table()?;
        f.set("name", item.name.as_str())?;
        f.set("size", item.size)?;
        f.set("type", item.kind.as_str())?;
        if let Some(path) = &item.path {
            f.set("path", path.to_string_lossy())?;
        }
        files.set(i + 1, f)?;
    }
    t.set("files", files)?;
    Ok(t)
}

impl UserData for LocalSendRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("running", |_, this| Ok(this.0.running()));
        fields.add_field_method_get("error", |_, this| Ok(this.0.error()));
        fields.add_field_method_get("fingerprint", |_, this| Ok(this.0.fingerprint()));
        // localsend.devices → { { id, alias, model, type, address, port }, … }
        fields.add_field_method_get("devices", |lua, this| {
            let list = lua.create_table()?;
            for (i, d) in this.0.devices().iter().enumerate() {
                list.set(i + 1, localsend_device(lua, d)?)?;
            }
            Ok(list)
        });
        // localsend.remembered → { { id, alias }, … }
        fields.add_field_method_get("remembered", |lua, this| {
            let list = lua.create_table()?;
            for (i, (id, alias)) in this.0.remembered().into_iter().enumerate() {
                let d = lua.create_table()?;
                d.set("id", id)?;
                d.set("alias", alias)?;
                list.set(i + 1, d)?;
            }
            Ok(list)
        });
        // localsend.transfers → { { id, outgoing, peer, stage, … }, … }
        fields.add_field_method_get("transfers", |lua, this| {
            let list = lua.create_table()?;
            for (i, x) in this.0.transfers().iter().enumerate() {
                list.set(i + 1, localsend_transfer(lua, x)?)?;
            }
            Ok(list)
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // localsend:start({ alias, folder, receive, port, discovery }).
        methods.add_method("start", |_, this, with: Option<Table>| {
            let mut o = LocalSendOptions::default();
            if let Some(with) = with {
                if let Some(alias) = with.get::<Option<String>>("alias")?.filter(|a| !a.trim().is_empty()) {
                    o.alias = alias.trim().to_string();
                }
                if let Some(folder) = with.get::<Option<String>>("folder")?.filter(|f| !f.is_empty()) {
                    let home = std::env::var("HOME").unwrap_or_default();
                    o.folder = PathBuf::from(folder.strip_prefix("~/").map_or(folder.clone(), |r| format!("{home}/{r}")));
                }
                if let Some(receive) = with.get::<Option<bool>>("receive")? {
                    o.receive = receive;
                }
                if let Some(port) = with.get::<Option<u16>>("port")? {
                    o.port = port;
                }
                match with.get::<LuaValue>("discovery")? {
                    LuaValue::Boolean(false) => o.discovery = None,
                    LuaValue::Integer(p) => o.discovery = u16::try_from(p).ok(),
                    LuaValue::Number(p) => o.discovery = Some(p as u16),
                    _ => {}
                }
                if let Some(state) = with.get::<Option<String>>("state")? {
                    o.state = PathBuf::from(state);
                }
            }
            this.0.start(o);
            Ok(())
        });
        methods.add_method("stop", |_, this, ()| {
            this.0.stop();
            Ok(())
        });
        methods.add_method("scan", |_, this, ()| {
            this.0.scan();
            Ok(())
        });
        // localsend:send(device_id, { paths }) → the transfer's id, or nil
        // and why not.
        methods.add_method("send", |_, this, (id, paths): (String, Vec<String>)| {
            let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
            match this.0.send(&id, &paths) {
                Ok(t) => Ok((Some(t), None)),
                Err(why) => Ok((None, Some(why))),
            }
        });
        methods.add_method("answer", |_, this, (id, yes): (u64, bool)| {
            this.0.answer(id, yes);
            Ok(())
        });
        // localsend:pin(id, pin, remember): what a transfer in "pin" waits for.
        methods.add_method("pin", |_, this, (id, pin, remember): (u64, String, Option<bool>)| {
            this.0.pin(id, &pin, remember.unwrap_or(false));
            Ok(())
        });
        methods.add_method("forget_pin", |_, this, id: String| {
            this.0.forget_pin(&id);
            Ok(())
        });
        methods.add_method("cancel", |_, this, id: u64| {
            this.0.cancel(id);
            Ok(())
        });
        methods.add_method("forget", |_, this, id: u64| {
            this.0.forget(id);
            Ok(())
        });
    }
}

struct SharesRef(Rc<Shares>);

impl UserData for SharesRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // shares.list → { { uri, name, kind, path }, … }
        fields.add_field_method_get("list", |lua, this| {
            let list = lua.create_table()?;
            for (i, m) in this.0.list().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("uri", m.address.uri())?;
                t.set("name", m.address.name())?;
                t.set("kind", m.address.kind.scheme())?;
                t.set("path", m.path)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        fn address(uri: &str) -> mlua::Result<Address> {
            Address::parse(uri).map_err(err)
        }
        // shares:parse([[\\nas\films]]) → { uri, name, kind, host, user }, or
        // nil and why not.
        methods.add_method("parse", |lua, _, typed: String| match Address::parse(&typed) {
            Ok(a) => {
                let t = lua.create_table()?;
                t.set("uri", a.uri())?;
                t.set("name", a.name())?;
                t.set("kind", a.kind.scheme())?;
                t.set("host", a.host)?;
                t.set("user", a.user)?;
                Ok((Some(t), None))
            }
            Err(why) => Ok((None, Some(why))),
        });
        // shares:at(uri) → { path, busy, error, message, question, free, size }.
        methods.add_method("at", |lua, this, uri: String| {
            let a = address(&uri)?;
            let t = lua.create_table()?;
            t.set("path", this.0.path(&a))?;
            let state = this.0.state(&a);
            t.set("busy", state.busy)?;
            t.set("error", state.error)?;
            t.set("message", state.message)?;
            if let Some(q) = state.question {
                let qt = lua.create_table()?;
                qt.set("message", q.message)?;
                qt.set("choices", lua.create_sequence_from(q.choices)?)?;
                t.set("question", qt)?;
            }
            if let Some((free, size)) = this.0.room(&a) {
                t.set("free", free)?;
                t.set("size", size)?;
            }
            Ok(t)
        });
        // shares:connect(uri, { user, password, remember }).
        methods.add_method("connect", |_, this, (uri, with): (String, Option<Table>)| {
            let mut a = address(&uri)?;
            let mut login = Login::default();
            if let Some(with) = with {
                // As Windows writes it too: WORK\me.
                if let Some(user) = with.get::<Option<String>>("user")?.filter(|u| !u.is_empty()) {
                    let (domain, user) = match user.split_once('\\') {
                        Some((d, u)) => (Some(d.to_owned()).filter(|d| !d.is_empty()), u.to_owned()),
                        None => (a.domain.take(), user),
                    };
                    (a.domain, a.user) = (domain, Some(user));
                }
                login.password = with.get::<Option<String>>("password")?.filter(|p| !p.is_empty());
                login.remember = with.get::<Option<bool>>("remember")?.unwrap_or(false);
            }
            let uri = a.uri();
            this.0.connect(a, login).map_err(err)?;
            Ok(uri)
        });
        methods.add_method("cancel", |_, this, uri: String| {
            this.0.cancel(&address(&uri)?);
            Ok(())
        });
        // shares:answer(uri, 1): the first of its question's choices.
        methods.add_method("answer", |_, this, (uri, choice): (String, u32)| {
            this.0.answer(&address(&uri)?, choice.saturating_sub(1));
            Ok(())
        });
        methods.add_method("disconnect", |_, this, (uri, force): (String, Option<bool>)| {
            this.0.disconnect(&address(&uri)?, force.unwrap_or(false)).map_err(err)
        });
        methods.add_method("measure", |_, this, uri: String| {
            this.0.measure(&address(&uri)?);
            Ok(())
        });
        methods.add_method("forget", |_, this, uri: String| {
            this.0.forget(&address(&uri)?);
            Ok(())
        });
    }
}

/// An icon of the theme's, for a size when one is given.
pub(crate) fn themed(name: &str, size: Option<f64>) -> Option<PathBuf> {
    match size {
        Some(s) if s >= 1.0 => genoma_services::icons::icon_path_at(name, s.round() as u32),
        _ => genoma_services::icons::icon_path(name),
    }
}

struct PortalRef(Rc<Portal>);

impl UserData for PortalRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("available", |_, this| Ok(this.0.available.get()));
        // portal.color_scheme → "dark", "light" or "default".
        fields.add_field_method_get("color_scheme", |_, this| Ok(this.0.appearance.get().color_scheme));
        // portal.accent → "#rrggbb" or nil.
        fields.add_field_method_get("accent", |_, this| Ok(this.0.appearance.get().accent));
        fields.add_field_method_get("high_contrast", |_, this| Ok(this.0.appearance.get().high_contrast));
        fields.add_field_method_get("reduced_motion", |_, this| Ok(this.0.appearance.get().reduced_motion));
        // portal.icon_theme → its name; once it changes, icons are found in
        // the new one.
        fields.add_field_method_get("icon_theme", |_, this| Ok(this.0.icon_theme.get()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // portal:open_file({ title, accept, multiple, folders, filters,
        // folder }, function(paths, error) end): the desktop's own dialog;
        // paths is nil when it was dismissed.
        methods.add_method("open_file", |_, this, (t, f): (Option<Table>, Function)| {
            let ask = portal_ask(t, false)?;
            this.0.choose(ask, move |chosen| portal_answer(&f, chosen.map(|paths| paths.map(LuaChosen::Many))));
            Ok(())
        });
        // portal:screenshot({ interactive }, function(path, error) end): a
        // picture of the screen through the desktop's portal, for a
        // compositor without wlr-screencopy.
        methods.add_method("screenshot", |_, this, (t, f): (Option<Table>, Function)| {
            let interactive = match t {
                Some(t) => t.get::<Option<bool>>("interactive")?.unwrap_or(false),
                None => false,
            };
            this.0.screenshot(interactive, move |chosen| portal_answer(&f, chosen.map(|paths| paths.and_then(|p| p.into_iter().next()).map(LuaChosen::One))));
            Ok(())
        });
        // portal:save_file({ title, accept, name, folder, filters },
        // function(path, error) end).
        methods.add_method("save_file", |_, this, (t, f): (Option<Table>, Function)| {
            let ask = portal_ask(t, true)?;
            this.0.choose(ask, move |chosen| portal_answer(&f, chosen.map(|paths| paths.and_then(|p| p.into_iter().next()).map(LuaChosen::One))));
            Ok(())
        });
    }
}

enum LuaChosen {
    One(String),
    Many(Vec<String>),
}

/// A file chooser's options from Luau; `folder` takes `~/` and `$NAME`.
fn portal_ask(t: Option<Table>, save: bool) -> mlua::Result<genoma_services::portal::Ask> {
    use genoma_services::portal::{Ask, Filter};
    let Some(t) = t else { return Ok(Ask { save, title: if save { "Save File" } else { "Open File" }.into(), ..Ask::default() }) };
    let mut filters = Vec::new();
    if let Some(list) = t.get::<Option<Table>>("filters")? {
        for f in list.sequence_values::<Table>() {
            let f = f?;
            filters.push(Filter {
                name: f.get::<Option<String>>("name")?.unwrap_or_default(),
                patterns: f.get::<Option<Vec<String>>>("patterns")?.unwrap_or_default(),
                mime: f.get::<Option<Vec<String>>>("mime")?.unwrap_or_default(),
            });
        }
    }
    let folders: bool = t.get::<Option<bool>>("folders")?.unwrap_or(false);
    let default_title = match (save, folders) {
        (true, _) => "Save File",
        (false, true) => "Open Folder",
        (false, false) => "Open File",
    };
    Ok(Ask {
        save,
        title: t.get::<Option<String>>("title")?.unwrap_or_else(|| default_title.into()),
        accept: t.get("accept")?,
        multiple: t.get::<Option<bool>>("multiple")?.unwrap_or(false),
        folders,
        filters,
        folder: t.get::<Option<String>>("folder")?.map(|p| io::expand(&p).to_string_lossy().into_owned()),
        name: t.get("name")?,
    })
}

/// Hands a chooser's answer to its Luau callback, unless the load that
/// asked has been replaced since.
fn portal_answer(f: &Function, chosen: Result<Option<LuaChosen>, String>) {
    let Some(lua) = f.weak_lua().try_upgrade() else { return };
    let result = (|| -> mlua::Result<()> {
        let value = match &chosen {
            Ok(Some(LuaChosen::One(p))) => LuaValue::String(lua.create_string(p)?),
            Ok(Some(LuaChosen::Many(ps))) => LuaValue::Table(lua.create_sequence_from(ps.iter().map(String::as_str))?),
            _ => LuaValue::Nil,
        };
        f.call::<()>((value, chosen.as_ref().err().cloned()))
    })();
    if let Err(e) = result {
        log::error!("portal file chooser callback: {e}");
    }
}

struct AccountsRef(Rc<Accounts>);

fn user_table(lua: &Lua, u: genoma_services::accounts::User) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("uid", u.uid)?;
    t.set("login", u.login)?;
    t.set("name", u.name)?;
    t.set("icon", u.icon)?;
    t.set("email", u.email)?;
    t.set("language", u.language)?;
    t.set("administrator", u.administrator)?;
    t.set("locked", u.locked)?;
    t.set("home", u.home)?;
    t.set("shell", u.shell)?;
    t.set("logins", u.logins)?;
    Ok(t)
}

impl UserData for AccountsRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("available", |_, this| Ok(this.0.available.get()));
        // accounts.me → { uid, login, name, icon, email, language,
        // administrator, locked, home, shell, logins }
        fields.add_field_method_get("me", |lua, this| user_table(lua, this.0.me.get()));
        // accounts.users → the people, most logged in first.
        fields.add_field_method_get("users", |lua, this| {
            let list = lua.create_table()?;
            for (i, u) in this.0.users.get().into_iter().enumerate() {
                list.set(i + 1, user_table(lua, u)?)?;
            }
            Ok(list)
        });
        fields.add_field_method_get("error", |_, this| Ok(this.0.error.get()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // accounts:set_icon(path), :set_name(name): this user's, through
        // AccountsService (which may ask polkit).
        methods.add_method("set_icon", |_, this, path: String| this.0.set_icon(path).map_err(err));
        methods.add_method("set_name", |_, this, name: String| this.0.set_name(name).map_err(err));
    }
}

struct SessionRef(Rc<Session>);

/// An inhibitor held: `:release()` lets it go.
struct Inhibition(Rc<Session>, u64);

impl UserData for Inhibition {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // Whether logind has given it and it is not let go.
        fields.add_field_method_get("held", |_, this| Ok(this.0.holds(this.1)));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("release", |_, this, ()| {
            this.0.release(this.1);
            Ok(())
        });
    }
}

impl UserData for SessionRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // Whether logind answers.
        fields.add_field_method_get("available", |_, this| Ok(this.0.available.get()));
        // session.can → { suspend, hibernate, hybrid_sleep, reboot, power_off },
        // each "yes", "no", "challenge" (a password, through polkit) or "na".
        fields.add_field_method_get("can", |lua, this| {
            let c = this.0.can.get();
            let t = lua.create_table()?;
            t.set("suspend", c.suspend)?;
            t.set("hibernate", c.hibernate)?;
            t.set("hybrid_sleep", c.hybrid_sleep)?;
            t.set("reboot", c.reboot)?;
            t.set("power_off", c.power_off)?;
            Ok(t)
        });
        // True from logind's PrepareForSleep(true) to (false): lock now.
        fields.add_field_method_get("preparing_for_sleep", |_, this| Ok(this.0.preparing_for_sleep.get()));
        fields.add_field_method_get("preparing_for_shutdown", |_, this| Ok(this.0.preparing_for_shutdown.get()));
        // Moves on each request to lock (or unlock) this session.
        fields.add_field_method_get("lock_requests", |_, this| Ok(this.0.lock_requests.get()));
        fields.add_field_method_get("unlock_requests", |_, this| Ok(this.0.unlock_requests.get()));
        // session.inhibitors → { { what, who, why, mode, uid, pid }, … }
        fields.add_field_method_get("inhibitors", |lua, this| {
            let list = lua.create_table()?;
            for (i, x) in this.0.inhibitors.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("what", x.what)?;
                t.set("who", x.who)?;
                t.set("why", x.why)?;
                t.set("mode", x.mode)?;
                t.set("uid", x.uid)?;
                t.set("pid", x.pid)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        for (name, action) in [
            ("suspend", SessionAction::Suspend),
            ("hibernate", SessionAction::Hibernate),
            ("hybrid_sleep", SessionAction::HybridSleep),
            ("reboot", SessionAction::Reboot),
            ("power_off", SessionAction::PowerOff),
        ] {
            methods.add_method(name, move |_, this, ()| {
                this.0.act(action);
                Ok(())
            });
        }
        // session:lock_session(): logind asked to lock this session; every
        // listener (a lock screen, lock_requests) hears it.
        methods.add_method("lock_session", |_, this, ()| {
            this.0.lock_session();
            Ok(())
        });
        // session:inhibit("sleep", "Locking first", "delay") → an inhibitor,
        // held until :release().
        methods.add_method("inhibit", |_, this, (what, why, mode): (String, String, Option<String>)| {
            let who = std::env::args().next().and_then(|a| std::path::Path::new(&a).file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| "genoma".into());
            let handle = this.0.inhibit(what, why, mode.unwrap_or_else(|| "block".into()), who);
            Ok(Inhibition(this.0.clone(), handle))
        });
    }
}

struct ToplevelsRef(Rc<Toplevels>);

impl UserData for ToplevelsRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // Whether the compositor offers ext-foreign-toplevel-list.
        fields.add_field_method_get("available", |_, this| Ok(this.0.available.get()));
        // toplevels.list → { { identifier, title, app_id }, … }
        fields.add_field_method_get("list", |lua, this| {
            let list = lua.create_table()?;
            for (i, w) in this.0.list.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("identifier", w.identifier)?;
                t.set("title", w.title)?;
                t.set("app_id", w.app_id)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
    }
}

struct DisplaysRef(Rc<Displays>);

fn mode_table(lua: &Lua, m: &genoma_services::displays::Mode) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("width", m.width)?;
    t.set("height", m.height)?;
    t.set("refresh", m.refresh)?;
    t.set("preferred", m.preferred)?;
    Ok(t)
}

fn head_table(lua: &Lua, h: Head) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("name", h.name)?;
    t.set("description", h.description)?;
    t.set("make", h.make)?;
    t.set("model", h.model)?;
    t.set("serial", h.serial)?;
    t.set("width_mm", h.width_mm)?;
    t.set("height_mm", h.height_mm)?;
    t.set("enabled", h.enabled)?;
    let modes = lua.create_table()?;
    for (i, m) in h.modes.iter().enumerate() {
        modes.set(i + 1, mode_table(lua, m)?)?;
    }
    t.set("modes", modes)?;
    if let Some(m) = &h.mode {
        t.set("mode", mode_table(lua, m)?)?;
    }
    t.set("x", h.x)?;
    t.set("y", h.y)?;
    t.set("scale", h.scale)?;
    t.set("transform", h.transform)?;
    t.set("adaptive_sync", h.adaptive_sync)?;
    Ok(t)
}

/// `{ ["DP-1"] = { enabled, mode = { width, height, refresh }, position =
/// { x, y }, scale, transform, adaptive_sync } }` as changes.
fn changes_arg(t: Table) -> mlua::Result<Vec<Change>> {
    let mut out = Vec::new();
    for pair in t.pairs::<String, Table>() {
        let (name, c) = pair?;
        let mode = match c.get::<Option<Table>>("mode")? {
            Some(m) => Some((
                m.get::<Option<i32>>("width")?.map_or_else(|| m.get(1), Ok)?,
                m.get::<Option<i32>>("height")?.map_or_else(|| m.get(2), Ok)?,
                m.get::<Option<f64>>("refresh")?.or(m.get::<Option<f64>>(3)?),
            )),
            None => None,
        };
        let position = match c.get::<Option<Table>>("position")? {
            Some(p) => Some((p.get::<Option<i32>>("x")?.map_or_else(|| p.get(1), Ok)?, p.get::<Option<i32>>("y")?.map_or_else(|| p.get(2), Ok)?)),
            None => None,
        };
        out.push(Change {
            name,
            enabled: c.get("enabled")?,
            mode,
            position,
            scale: c.get("scale")?,
            transform: c.get("transform")?,
            adaptive_sync: c.get("adaptive_sync")?,
        });
    }
    Ok(out)
}

fn display_list(lua: &Lua, d: &Displays) -> mlua::Result<Table> {
    let list = lua.create_table()?;
    for (i, h) in d.heads.get().into_iter().enumerate() {
        list.set(i + 1, head_table(lua, h)?)?;
    }
    Ok(list)
}

impl UserData for DisplaysRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // Whether the compositor offers wlr-output-management.
        fields.add_field_method_get("available", |_, this| Ok(this.0.available.get()));
        // displays.list → { { name, description, make, model, serial,
        // width_mm, height_mm, enabled, modes, mode, x, y, scale, transform,
        // adaptive_sync }, … }
        fields.add_field_method_get("list", |lua, this| display_list(lua, &this.0));
        fields.add_field_method_get("heads", |lua, this| {
            renamed(lua, "displays.heads", "displays.list");
            display_list(lua, &this.0)
        });
        // displays.result → { id, test, status } for the latest
        // configuration, or nil.
        fields.add_field_method_get("result", |lua, this| match this.0.result.get() {
            Some(o) => {
                let t = lua.create_table()?;
                t.set("id", o.id)?;
                t.set("test", o.test)?;
                t.set("status", o.status)?;
                Ok(LuaValue::Table(t))
            }
            None => Ok(LuaValue::Nil),
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // displays:apply(changes) → id: the heads not named keep their setup;
        // the answer comes as displays.result with this id.
        methods.add_method("apply", |_, this, changes: Table| this.0.configure(changes_arg(changes)?, false).map_err(err));
        // displays:test(changes) → id: only asks whether it would work.
        methods.add_method("test", |_, this, changes: Table| this.0.configure(changes_arg(changes)?, true).map_err(err));
    }
}

struct CaptureRef(Rc<Capture>);

/// Hands a capture's answer to its Luau callback, unless the load that
/// asked has been replaced since.
fn capture_answer(f: &Function, taken: Result<String, String>) {
    if f.weak_lua().try_upgrade().is_none() {
        return;
    }
    let (value, error) = match taken {
        Ok(v) => (Some(v), None),
        Err(e) => (None, Some(e)),
    };
    if let Err(e) = f.call::<()>((value, error)) {
        log::error!("capture callback: {e}");
    }
}

impl UserData for CaptureRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // Whether the compositor offers wlr-screencopy.
        fields.add_field_method_get("available", |_, this| Ok(this.0.available.get()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // capture:screenshot({ path, output, area = { x, y, w, h }, cursor },
        // function(path, error) end): a PNG of every output, of one, or of a
        // logical area across them.
        methods.add_method("screenshot", |_, this, (t, f): (Table, Function)| {
            let path: String = t.get::<Option<String>>("path")?.ok_or_else(|| err("capture:screenshot needs path"))?;
            let output: Option<String> = t.get("output")?;
            let area: Option<Table> = t.get("area")?;
            let of = match (output, area) {
                (Some(_), Some(_)) => return Err(err("capture:screenshot takes output or area, not both")),
                (Some(name), None) => Of::Output(name),
                (None, Some(a)) => Of::Area(Area { x: a.get("x")?, y: a.get("y")?, w: a.get("w")?, h: a.get("h")? }),
                (None, None) => Of::Everything,
            };
            let cursor = t.get::<Option<bool>>("cursor")?.unwrap_or(false);
            this.0.take(Shot { of, keep: Keep::File(io::expand(&path)), cursor }, move |taken| capture_answer(&f, taken));
            Ok(())
        });
        // capture:colour(x, y, function(hex, error) end): the colour on
        // screen at a logical point, "#rrggbb".
        methods.add_method("colour", |_, this, (x, y, f): (f64, f64, Function)| {
            let shot = Shot { of: Of::Area(Area { x, y, w: 1.0, h: 1.0 }), keep: Keep::Colour, cursor: false };
            this.0.take(shot, move |taken| capture_answer(&f, taken));
            Ok(())
        });
    }
}

struct GammaRef(Rc<Gamma>);

fn setting_table(lua: &Lua, s: Setting) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("temperature", s.temperature)?;
    t.set("brightness", s.brightness)?;
    t.set("gamma", s.gamma)?;
    Ok(t)
}

impl UserData for GammaRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // Whether the compositor offers wlr-gamma-control.
        fields.add_field_method_get("available", |_, this| Ok(this.0.available.get()));
        // gamma.held → { ["DP-1"] = { temperature, brightness, gamma } or
        // "failed" }: the displays whose ramp is ours, or held by another
        // program. A display at its own ramp is not listed.
        fields.add_field_method_get("held", |lua, this| {
            let t = lua.create_table()?;
            for (name, held) in this.0.held.get() {
                match held {
                    Held::Set(s) => t.set(name, setting_table(lua, s)?)?,
                    Held::Failed => t.set(name, "failed")?,
                }
            }
            Ok(t)
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // gamma:get("DP-1") → { temperature, brightness, gamma }: what that
        // display is asked to show (every display's without one).
        methods.add_method("get", |lua, this, output: Option<String>| {
            let _ = this.0.settings.get();
            setting_table(lua, this.0.wanted(output.as_deref().unwrap_or("*")))
        });
        // gamma:set({ temperature = 4000, brightness = 0.9, gamma = 1 },
        // "DP-1"): what is left out stays as it was; without an output, every
        // display without its own setting.
        methods.add_method("set", |_, this, (t, output): (Table, Option<String>)| {
            let now = this.0.wanted(output.as_deref().unwrap_or("*"));
            let setting = Setting {
                temperature: t.get::<Option<f64>>("temperature")?.unwrap_or(now.temperature),
                brightness: t.get::<Option<f64>>("brightness")?.unwrap_or(now.brightness),
                gamma: t.get::<Option<f64>>("gamma")?.unwrap_or(now.gamma),
            };
            this.0.set(output.as_deref(), setting);
            Ok(())
        });
        // gamma:reset("DP-1"): that display back to every display's setting;
        // gamma:reset(): every display back to its own ramp.
        methods.add_method("reset", |_, this, output: Option<String>| {
            this.0.reset(output.as_deref());
            Ok(())
        });
    }
}

struct TrayRef(Rc<Tray>);

fn menu_table(lua: &Lua, e: &MenuEntry) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("id", e.id)?;
    t.set("label", e.label.as_str())?;
    t.set("enabled", e.enabled)?;
    t.set("visible", e.visible)?;
    t.set("separator", e.separator)?;
    t.set("toggle_type", e.toggle_type.as_str())?;
    t.set("toggle_state", e.toggle_state)?;
    t.set("icon_name", e.icon_name.as_str())?;
    let children = lua.create_table()?;
    for (i, c) in e.children.iter().enumerate() {
        children.set(i + 1, menu_table(lua, c)?)?;
    }
    t.set("children", children)?;
    Ok(t)
}

impl UserData for TrayRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // tray.items → { { key, id, title, status, category, icon_name,
        // icon_theme_path, attention_icon_name, has_pixmap, pixmap, tooltip_title,
        // tooltip_description, only_menu, has_menu }, … }
        fields.add_field_method_get("items", |lua, this| {
            let list = lua.create_table()?;
            for (i, it) in this.0.items.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("key", it.key)?;
                t.set("id", it.id)?;
                t.set("title", it.title)?;
                t.set("status", it.status)?;
                t.set("category", it.category)?;
                t.set("icon_name", it.icon_name)?;
                t.set("icon_theme_path", it.icon_theme_path)?;
                t.set("attention_icon_name", it.attention_icon_name)?;
                t.set("has_pixmap", it.has_pixmap)?;
                t.set("pixmap", it.pixmap)?;
                t.set("tooltip_title", it.tooltip_title)?;
                t.set("tooltip_description", it.tooltip_description)?;
                t.set("only_menu", it.only_menu)?;
                t.set("has_menu", !it.menu.is_empty())?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        fields.add_field_method_get("serving_watcher", |_, this| Ok(this.0.serving_watcher.get()));
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // tray:menu(key) → the opened menu's tree, { id, label, …, children },
        // or nil before tray:open_menu(key) has read it.
        methods.add_method("menu", |lua, this, key: String| {
            match this.0.menus.get().get(&key) {
                Some(tree) => Ok(LuaValue::Table(menu_table(lua, tree)?)),
                None => Ok(LuaValue::Nil),
            }
        });
        methods.add_method("open_menu", |_, this, key: String| {
            this.0.open_menu(&key);
            Ok(())
        });
        methods.add_method("close_menu", |_, this, key: String| {
            this.0.close_menu(&key);
            Ok(())
        });
        methods.add_method("menu_click", |_, this, (key, id): (String, i32)| {
            this.0.menu_click(&key, id);
            Ok(())
        });
        for (method, call) in [("activate", "Activate"), ("secondary_activate", "SecondaryActivate"), ("context_menu", "ContextMenu")] {
            methods.add_method(method, move |_, this, (key, x, y): (String, Option<i32>, Option<i32>)| {
                this.0.act(&key, call, x.unwrap_or(0), y.unwrap_or(0));
                Ok(())
            });
        }
        methods.add_method("scroll", |_, this, (key, delta, orientation): (String, i32, Option<String>)| {
            this.0.scroll(&key, delta, orientation.unwrap_or_else(|| "vertical".into()));
            Ok(())
        });
    }
}

struct PolkitRef(Rc<Polkit>);

impl UserData for PolkitRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("registered", |_, this| Ok(this.0.registered.get()));
        // Why it is not registered: another agent holds the session.
        fields.add_field_method_get("error", |_, this| Ok(this.0.error.get()));
        // polkit.request → { cookie, action_id, message, icon_name, user,
        // prompt, echo, failed, info }, or nil when nothing is asked.
        fields.add_field_method_get("request", |lua, this| {
            let Some(r) = this.0.request.get() else { return Ok(LuaValue::Nil) };
            let t = lua.create_table()?;
            t.set("cookie", r.cookie)?;
            t.set("action_id", r.action_id)?;
            t.set("message", r.message)?;
            t.set("icon_name", r.icon_name)?;
            t.set("user", r.user)?;
            t.set("prompt", r.prompt)?;
            t.set("echo", r.echo)?;
            t.set("failed", r.failed)?;
            t.set("info", r.info)?;
            Ok(LuaValue::Table(t))
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // polkit:retry(): registers again when not registered, after another
        // agent has let the session go.
        methods.add_method("retry", |_, this, ()| {
            this.0.retry();
            Ok(())
        });
        // polkit:respond(cookie, password); polkit:cancel(cookie).
        methods.add_method("respond", |_, this, (cookie, answer): (String, String)| {
            this.0.respond(&cookie, answer);
            Ok(())
        });
        methods.add_method("cancel", |_, this, cookie: String| {
            this.0.cancel(&cookie);
            Ok(())
        });
    }
}

struct NotificationsRef(Rc<Notifications>);

impl UserData for NotificationsRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // Whether Genoma owns the session's notification name.
        fields.add_field_method_get("serving", |_, this| Ok(this.0.serving.get()));
        fields.add_field_method_get("error", |_, this| Ok(this.0.error.get()));
        // notifications.list → { { id, app_name, app_icon, summary, body,
        // actions = { { key, label }, … }, urgency (0 low, 1 normal, 2
        // critical), expire_timeout, desktop_entry, category, image_path,
        // image (the sender's pixels as a PNG, or nil), has_image, resident,
        // transient, value, sound_name, sound_file, suppress_sound,
        // replaced, can_reply, reply_placeholder, at }, … }, in arrival
        // order.
        fields.add_field_method_get("list", |lua, this| {
            let list = lua.create_table()?;
            for (i, n) in this.0.list.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("id", n.id)?;
                t.set("app_name", n.app_name)?;
                t.set("app_icon", n.app_icon)?;
                t.set("summary", n.summary)?;
                t.set("body", n.body)?;
                let actions = lua.create_table()?;
                for (j, (key, label)) in n.actions.into_iter().enumerate() {
                    let a = lua.create_table()?;
                    a.set("key", key)?;
                    a.set("label", label)?;
                    actions.set(j + 1, a)?;
                }
                t.set("actions", actions)?;
                t.set("urgency", n.urgency)?;
                t.set("expire_timeout", n.expire_timeout)?;
                t.set("desktop_entry", n.desktop_entry)?;
                t.set("category", n.category)?;
                t.set("image_path", n.image_path)?;
                t.set("has_image", !n.image.is_empty())?;
                t.set("image", (!n.image.is_empty()).then_some(n.image))?;
                t.set("resident", n.resident)?;
                t.set("transient", n.transient)?;
                t.set("value", n.value)?;
                t.set("sound_name", n.sound_name)?;
                t.set("sound_file", n.sound_file)?;
                t.set("suppress_sound", n.suppress_sound)?;
                t.set("replaced", n.replaced)?;
                t.set("can_reply", n.can_reply)?;
                t.set("reply_placeholder", n.reply_placeholder)?;
                t.set("at", n.at)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
        // notifications.history → { { key, id, app_name, app_icon,
        // desktop_entry, summary, body, image_path, image, urgency, at }, … },
        // newest first, once notifications:keep has asked for it.
        fields.add_field_method_get("history", |lua, this| {
            let list = lua.create_table()?;
            for (i, k) in this.0.history.get().into_iter().enumerate() {
                let t = lua.create_table()?;
                t.set("key", k.key)?;
                t.set("id", k.id)?;
                t.set("app_name", k.app_name)?;
                t.set("app_icon", k.app_icon)?;
                t.set("desktop_entry", k.desktop_entry)?;
                t.set("summary", k.summary)?;
                t.set("body", k.body)?;
                t.set("image_path", k.image_path)?;
                t.set("image", (!k.image.is_empty()).then_some(k.image))?;
                t.set("urgency", k.urgency)?;
                t.set("at", k.at)?;
                list.set(i + 1, t)?;
            }
            Ok(list)
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // notifications:close(id, "expired" | "dismissed")
        methods.add_method("close", |_, this, (id, reason): (u32, Option<String>)| {
            this.0.close(id, reason.as_deref().unwrap_or("dismissed"));
            Ok(())
        });
        // notifications:invoke(id, key, token?): the action; then dismissed
        // unless the notification is resident. A token from
        // g.activation_token lets the sender's window take the focus.
        methods.add_method("invoke", |_, this, (id, key, token): (u32, String, Option<String>)| {
            this.0.invoke(id, key, token);
            Ok(())
        });
        // notifications:reply(id, text): the typed answer to one that
        // can_reply; then dismissed unless resident.
        methods.add_method("reply", |_, this, (id, text): (u32, String)| this.0.reply(id, text).map_err(err));
        // notifications:rules({ { app, mute, silent, urgency, timeout }, … }):
        // by application name or desktop entry, the first that matches.
        methods.add_method("rules", |_, this, list: Table| {
            let mut rules = Vec::new();
            for r in list.sequence_values::<Table>() {
                let r = r?;
                rules.push(genoma_services::notifications::Rule {
                    app: r.get::<Option<String>>("app")?.ok_or_else(|| err("notifications:rules: each rule needs app"))?,
                    mute: r.get::<Option<bool>>("mute")?.unwrap_or(false),
                    silent: r.get::<Option<bool>>("silent")?.unwrap_or(false),
                    urgency: r.get("urgency")?,
                    timeout: r.get("timeout")?,
                });
            }
            this.0.set_rules(rules);
            Ok(())
        });
        // notifications:keep({ limit = 100, path = "~/.local/state/…" }): a
        // history, on disk when a path is given.
        methods.add_method("keep", |_, this, t: Option<Table>| {
            let (limit, path) = match t {
                Some(t) => (t.get::<Option<usize>>("limit")?.unwrap_or(100), t.get::<Option<String>>("path")?),
                None => (100, None),
            };
            this.0.keep(limit, path.map(|p| io::expand(&p))).map_err(err)
        });
        // notifications:forget(key?): one history entry, or all.
        methods.add_method("forget", |_, this, key: Option<String>| {
            this.0.forget(key.as_deref());
            Ok(())
        });
    }
}

struct ClockRef(Rc<Clock>);

impl UserData for ClockRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("hour", |_, this| Ok(this.0.hour.get()));
        fields.add_field_method_get("minute", |_, this| Ok(this.0.minute.get()));
        fields.add_field_method_get("second", |_, this| Ok(this.0.second.get()));
    }
}

pub struct Script {
    lua: Lua,
    /// A file evaluated and not yet mounted: its Luau state, the surface
    /// table it returned, and the scope of what its top-level code started.
    pending: Option<(Lua, Vec<Table>, Scope)>,
    dir: PathBuf,
    /// The file the interface starts from: `shell.luau`, or another entry
    /// point of the same interface (Bioma's greeter).
    entry: String,
    scope: Option<Scope>,
    /// What the mounted load's top-level code started (processes, files,
    /// sockets, timers): stopped when the next load is mounted.
    io_scope: Option<Scope>,
    host: io::HostRef,
    /// `g.dbus`'s callbacks and channel, made on first use and kept across
    /// loads.
    dbus: Rc<RefCell<Option<Rc<dbus::Dbus>>>>,
    states: Rc<RefCell<HashMap<String, Signal<StateValue>>>>,
    /// `@genoma/files`' jobs, kept across loads.
    files: files::Shared,
    /// The load's own scope, which owns every module: a module is evaluated
    /// once per load and cached, so what it creates must live as long as the
    /// load, wherever it was first required from.
    module_owner: Rc<std::cell::Cell<Option<usize>>>,
    services: Services,
    wanted: Rc<RefCell<Vec<&'static str>>>,
    handlers: Handlers,
    icon_dirs: Rc<RefCell<Vec<PathBuf>>>,
    /// The scenes mounted last, in the order of the targets: a handler is
    /// found by (target, node).
    scenes: Vec<Rc<RefCell<Scene>>>,
    /// The outputs at the moment of the load: a load is evaluated again
    /// whenever they change.
    outputs: Rc<RefCell<Vec<OutputInfo>>>,
    /// What each target's surface asks for now, by target: whether it has
    /// anything to be (`present`) and the strip it keeps (`reserve`), when
    /// the description gave either as a function of the output; and whether
    /// that changed since the runtime last took it.
    wishes: Rc<RefCell<Vec<Wish>>>,
    wishes_changed: Rc<std::cell::Cell<bool>>,
    focus: FocusQueue,
    modifiers: Signal<Modifiers>,
    glass: Signal<Glass>,
    /// Where the last press was, on its surface.
    pressed_at: Rc<std::cell::Cell<(f32, f32)>>,
    /// Modules to give in place of `@genoma/…` ones (`genoma snapshot
    /// --mock`): a test's fake service, by name, read from this path.
    mocks: Rc<RefCell<HashMap<String, PathBuf>>>,
    /// Activation tokens asked for and not yet given, and who waits for each.
    activation: ActivationQueue,
    /// The tokens its window is to be given the focus with (`g.activate`).
    activate: Rc<RefCell<Vec<String>>>,
    activation_waiting: Rc<RefCell<HashMap<u64, Function>>>,
    activation_next: Rc<std::cell::Cell<u64>>,
    /// The mounted load's surface contents, each target's own scope, and
    /// the load's owner: one target can be built again alone.
    contents: Vec<LuaValue>,
    target_scopes: Vec<Option<Scope>>,
    load_owner: Option<usize>,
    /// By surface description: whether its content takes its size as it
    /// changes (`fluid = true`); and by target, that size, for those that do.
    fluid: Vec<bool>,
    /// By surface description: whether it is a window, whose content is
    /// stretched across the size the compositor gave it.
    windows: Vec<bool>,
    /// By surface description: a popup's `on_dismiss`, called when the
    /// compositor closed it (a press elsewhere).
    dismissers: Vec<Option<Function>>,
    /// Each window's `on_fullscreen`, by description.
    fullscreeners: Vec<Option<Function>>,
    /// Each window's `on_scale`, by description.
    scalers: Vec<Option<Function>>,
    sizes: Vec<Option<Signal<(f64, f64)>>>,
}

/// A surface's wish, as its description's functions answer it: `present`
/// false puts the surface to sleep (nothing drawn, nothing kept, nothing
/// taking the pointer; its tree stays mounted), and `reserve`, when the
/// function gave one, is the strip to keep windows out of (`None` for
/// none) in place of the description's.
#[derive(Clone, Debug, PartialEq)]
pub struct Wish {
    pub present: bool,
    pub reserve: Option<Option<i32>>,
    /// A popup's anchor, when its description gave a function for it: the
    /// id of the node it opens from now.
    pub anchor: Option<String>,
    /// A window's title, when its description gave a function for it.
    pub title: Option<String>,
    /// Whether a window wants the whole screen, when its description said
    /// (`fullscreen`, a boolean or a function).
    pub fullscreen: Option<bool>,
    /// A window's parent, when its description gave a function for it:
    /// the handle it answers now (`None` inside for none). Read each time
    /// the window opens, so one window can belong to a different program
    /// each time it is shown (a portal's dialog).
    pub parent: Option<Option<String>>,
    /// A popup moved from where its side and alignment put it, logical
    /// units right and down, when its description gave `offset`.
    pub offset: Option<(i32, i32)>,
    /// What a window adds to its own size now, logical units, when its
    /// description gave `extend`; `None` leaves the size it has.
    pub extend: Option<(i32, i32)>,
}

impl Default for Wish {
    fn default() -> Self {
        Wish { present: true, reserve: None, anchor: None, title: None, fullscreen: None, parent: None, offset: None, extend: None }
    }
}

/// One tree to mount: the output it is for, and the scene it goes into.
/// The output's logical size rides along: a surface spanning its output lays
/// out against its length (Bioma's membranes).
pub type Target = (usize, Option<String>, Rc<RefCell<Scene>>, Option<(u32, u32)>);

/// Where `g.ipc` keeps its targets, in each load's state.
const IPC: &str = "genoma.ipc";

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

impl Script {
    pub fn new(dir: &Path, services: Services, host: io::HostRef) -> Script {
        Script {
            lua: Lua::new(),
            pending: None,
            dir: dir.to_owned(),
            entry: "shell.luau".into(),
            scope: None,
            io_scope: None,
            host,
            dbus: Rc::default(),
            states: Rc::default(),
            files: files::Shared::default(),
            module_owner: Rc::default(),
            services,
            wanted: Rc::default(),
            handlers: Rc::default(),
            icon_dirs: Rc::default(),
            scenes: Vec::new(),
            outputs: Rc::default(),
            wishes: Rc::default(),
            wishes_changed: Rc::default(),
            focus: (Rc::default(), Rc::default()),
            modifiers: detached(|| Signal::new(Modifiers::default())),
            glass: detached(|| Signal::new(Glass::default())),
            pressed_at: Rc::default(),
            mocks: Rc::default(),
            activation: Rc::default(),
            activate: Rc::default(),
            activation_waiting: Rc::default(),
            activation_next: Rc::default(),
            contents: Vec::new(),
            target_scopes: Vec::new(),
            load_owner: None,
            fluid: Vec::new(),
            dismissers: Vec::new(),
            fullscreeners: Vec::new(),
            scalers: Vec::new(),
            windows: Vec::new(),
            sizes: Vec::new(),
        }
    }

    /// Builds target `index`'s tree again for its area, alone: a surface the
    /// compositor gave another area (another surface took or let go of a
    /// zone) is laid out for what it has, and nothing else in the interface
    /// is touched. On an error its last tree stays.
    pub fn remount(&mut self, index: usize, target: &Target) -> Result<(), String> {
        let (spec, output, scene, size) = target;
        // A fluid surface is told its new size, and its tree follows it.
        if let (Some(Some(signal)), Some((w, h))) = (self.sizes.get(index), size) {
            signal.set((*w as f64, *h as f64));
            return Ok(());
        }
        let Some(content) = self.contents.get(*spec).cloned() else { return Err("a surface with no description".into()) };
        // The last tree lives until the new one stands.
        let last: std::collections::HashSet<genoma_scene::NodeId> = self.handlers.borrow().keys().filter(|(t, _)| *t == index).map(|(_, n)| *n).collect();
        scene.borrow_mut().trying();
        let handlers = self.handlers.clone();
        let stretch = self.windows.get(*spec).copied().unwrap_or(false);
        let (scope, result) = owned_by(self.load_owner, || Scope::new(|| build_tree(&content, output, size, None, stretch, scene, &handlers, index)));
        match result {
            Ok(holder) => {
                if let Some(old) = self.target_scopes.get_mut(index).and_then(Option::take) {
                    old.dispose();
                }
                self.handlers.borrow_mut().retain(|(t, n), _| *t != index || !last.contains(n));
                let mut s = scene.borrow_mut();
                s.tried(true);
                let root = s.root();
                s.clear();
                s.append(root, holder);
                s.set_icon_dirs(self.icon_dirs.borrow().clone());
                if let Some(slot) = self.target_scopes.get_mut(index) {
                    *slot = Some(scope);
                }
                Ok(())
            }
            Err(e) => {
                scope.dispose();
                scene.borrow_mut().tried(false);
                self.handlers.borrow_mut().retain(|(t, n), _| *t != index || last.contains(n));
                Err(e.to_string())
            }
        }
    }

    /// Where the runtime says where the last press was.
    pub fn pressed_at(&self) -> Rc<std::cell::Cell<(f32, f32)>> {
        self.pressed_at.clone()
    }

    /// Where the runtime says which modifiers are held.
    pub fn modifiers(&self) -> Signal<Modifiers> {
        self.modifiers
    }

    /// What the shell asks of the compositor's glass (`g.glass`).
    pub fn glass(&self) -> Signal<Glass> {
        self.glass
    }

    /// Every target's wish, once something changed since the last call.
    /// The keyboard focus's requests and state, shared with the host.
    pub fn focus_queue(&self) -> FocusQueue {
        (self.focus.0.clone(), self.focus.1.clone())
    }

    /// `require(name)` gives the module at `path` instead, from the next
    /// load: a fake service for a test (`@genoma/vitals` with the numbers
    /// a cell is to be seen with).
    pub fn mock(&mut self, name: &str, path: PathBuf) {
        self.mocks.borrow_mut().insert(name.to_owned(), path);
    }

    /// Where `g.activate` leaves the tokens for the host.
    pub fn activate_queue(&self) -> Rc<RefCell<Vec<String>>> {
        self.activate.clone()
    }

    /// Where `g.activation_token` leaves its requests for the host.
    pub fn activation_queue(&self) -> ActivationQueue {
        self.activation.clone()
    }

    /// The compositor's token for request `id`, or none when it gave none
    /// (no xdg-activation): told to whoever asked.
    pub fn activation_done(&self, id: u64, token: Option<String>) {
        let waiting = self.activation_waiting.borrow_mut().remove(&id);
        if let Some(f) = waiting
            && let Err(e) = f.call::<()>(token)
        {
            log::error!("g.activation_token on_token: {e}");
        }
    }

    pub fn take_wishes(&self) -> Option<Vec<Wish>> {
        self.wishes_changed.replace(false).then(|| self.wishes.borrow().clone())
    }

    /// What `g.outputs()` answers in the next load.
    pub fn set_outputs(&mut self, outputs: Vec<OutputInfo>) {
        *self.outputs.borrow_mut() = outputs;
    }

    /// Delivers pointer input to the node hit in target `at`'s tree, or to
    /// the nearest ancestor that handles it: a wheel over a row reaches the
    /// list.
    /// Delivers `input` to `node`, or up to the nearest node that listens.
    /// Whether one took it.
    pub fn dispatch(&self, target: usize, node: genoma_scene::NodeId, input: Input) -> bool {
        let Some(scene) = self.scenes.get(target) else { return false };
        let name = input.handler();
        let mut at = Some(node);
        while let Some(id) = at {
            let handler = self.handlers.borrow().get(&(target, id)).and_then(|h| h.get(name)).cloned();
            if let Some(f) = handler {
                let result = match &input {
                    Input::Outside | Input::Ready => f.call::<()>(()),
                    // on_key(name, text, { ctrl, shift, alt, logo, code })
                    Input::Key(key) => (|| {
                        let lua = f.weak_lua().upgrade();
                        let mods = lua.create_table()?;
                        mods.set("ctrl", key.ctrl)?;
                        mods.set("shift", key.shift)?;
                        mods.set("alt", key.alt)?;
                        mods.set("logo", key.logo)?;
                        mods.set("code", key.code)?;
                        f.call::<()>((key.name.as_str(), key.text.clone(), mods))
                    })(),
                    Input::Hover(entered) => f.call::<()>(*entered),
                    Input::Press(b, x, y, touch) => f.call::<()>((*b, *x, *y, *touch)),
                    Input::Release(b, x, y) => f.call::<()>((*b, *x, *y)),
                    Input::Click(b, x, y, count) => f.call::<()>((*b, *x, *y, *count)),
                    Input::Drag(x, y) => f.call::<()>((*x, *y)),
                    Input::Move(x, y) => {
                        let (lx, ly) = scene.borrow().local(id, *x, *y);
                        f.call::<()>((lx, ly))
                    }
                    // A wheel or a fling a handler answers `false` to goes on
                    // to the node around it: a scroller at its end, or one
                    // the gesture runs across, gives it to the one outside.
                    Input::Wheel(dx, dy, steps) => match f.call::<LuaValue>((*dx, *dy, *steps)) {
                        Ok(LuaValue::Boolean(false)) => {
                            at = scene.borrow().parent(id);
                            continue;
                        }
                        other => other.map(|_| ()),
                    },
                    Input::Fling(dx, dy) => match f.call::<LuaValue>((*dx, *dy)) {
                        Ok(LuaValue::Boolean(false)) => {
                            at = scene.borrow().parent(id);
                            continue;
                        }
                        other => other.map(|_| ()),
                    },
                    Input::Size(w, h) => f.call::<()>((*w, *h)),
                    Input::KeyUp(text) | Input::Change(text) | Input::Submit(text) => f.call::<()>(text.as_str()),
                    Input::Caret(c) => f.call::<()>((c.from, c.to, c.line, c.column)),
                    Input::Scrolled([x, y, w, h]) => f.call::<()>((*x, *y, *w, *h)),
                    Input::Focus(on) => f.call::<()>(*on),
                    Input::DropHover(on, own) => f.call::<()>((*on, *own)),
                    Input::Drop(d) => (|| {
                        let lua = f.weak_lua().upgrade();
                        let t = lua.create_table()?;
                        let files = lua.create_table()?;
                        for p in &d.files {
                            files.raw_push(lua.create_string(std::os::unix::ffi::OsStrExt::as_bytes(p.as_os_str()))?)?;
                        }
                        t.set("files", files)?;
                        t.set("action", if d.moves { "move" } else { "copy" })?;
                        t.set("own", d.own)?;
                        t.set("uris", d.uris.clone())?;
                        t.set("text", d.text.clone())?;
                        let (lx, ly) = scene.borrow().local(id, d.x, d.y);
                        t.set("x", lx)?;
                        t.set("y", ly)?;
                        f.call::<()>(t)
                    })(),
                    Input::FocusWithin(x, y, w, h) => {
                        let (lx, ly) = scene.borrow().local(id, *x, *y);
                        f.call::<()>((lx, ly, *w, *h))
                    }
                    Input::DragStart(x, y) => f.call::<()>((*x, *y)),
                    // Answered false it was not taken: the press goes on, and
                    // is a click when it is let go.
                    Input::LongPress(x, y, touch) => match f.call::<LuaValue>((*x, *y, *touch)) {
                        Ok(LuaValue::Boolean(false)) => {
                            at = scene.borrow().parent(id);
                            continue;
                        }
                        other => other.map(|_| ()),
                    },
                    Input::DragEnd(vx, vy) => f.call::<()>((*vx, *vy)),
                    Input::Swipe(direction, speed) => f.call::<()>((*direction, *speed)),
                    Input::Pinch(scale, turn, phase, x, y) => {
                        let (lx, ly) = scene.borrow().local(id, *x, *y);
                        f.call::<()>((*scale, *turn, *phase, lx, ly))
                    }
                    // A hold a handler answers false to (nothing of its own
                    // was moving) goes on to the scroller around it.
                    Input::Hold(on) => match f.call::<LuaValue>(*on) {
                        Ok(LuaValue::Boolean(false)) => {
                            at = scene.borrow().parent(id);
                            continue;
                        }
                        other => other.map(|_| ()),
                    },
                };
                if let Err(e) = result {
                    log::error!("{name}: {e}");
                }
                return true;
            }
            // Hover stays with its own node: the host tells each node the
            // pointer enters or leaves, the ancestors of the one hit
            // included, so it never climbs to a parent here.
            if matches!(
                input,
                Input::Hover(_) | Input::Ready | Input::Size(..) | Input::Focus(_) | Input::Change(_) | Input::Submit(_) | Input::Caret(_) | Input::Scrolled(_) | Input::Drop(_) | Input::DropHover(..)
            ) {
                return false;
            }
            at = scene.borrow().parent(id);
        }
        false
    }

    /// What a finger dragged from `node` moves: the nearest node around it
    /// that carries a fling (a `scroll` node, a `g.list`), unless one that
    /// takes the drag itself (`on_drag`, `on_drag_start`, `on_swipe`) is
    /// nearer — a slider in a list keeps its finger.
    pub fn pans(&self, target: usize, node: genoma_scene::NodeId) -> Option<genoma_scene::NodeId> {
        scroll::pans(self.scenes.get(target)?, &self.handlers, target, node)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// A call from outside (`genoma ipc`): the function `g.ipc` registered
    /// under `target`, with the words as strings. Its value, as text, is
    /// the reply.
    pub fn ipc(&self, target: &str, function: &str, args: &[String]) -> Result<String, String> {
        let targets: Table = self.lua.named_registry_value(IPC).map_err(|_| "nothing answers yet".to_owned())?;
        let Some(functions) = targets.get::<Option<Table>>(target).map_err(|e| e.to_string())? else {
            return Err(format!("no target \"{target}\""));
        };
        let Some(f) = functions.get::<Option<Function>>(function).map_err(|e| e.to_string())? else {
            return Err(format!("\"{target}\" has no function \"{function}\""));
        };
        let args = args.iter().map(|a| self.lua.create_string(a).map(LuaValue::String)).collect::<mlua::Result<Vec<_>>>();
        let value: LuaValue = f.call(mlua::MultiValue::from_iter(args.map_err(|e| e.to_string())?)).map_err(|e| e.to_string())?;
        Ok(match value {
            LuaValue::Nil => String::new(),
            other => other.to_string().map_err(|e| e.to_string())?,
        })
    }

    /// The compositor closed a popup (description `spec`, on `output`): its
    /// `on_dismiss` is told, and is where the interface lets it go.
    pub fn dismissed(&self, spec: usize, output: Option<String>) {
        if let Some(Some(f)) = self.dismissers.get(spec) {
            if let Err(e) = f.call::<()>(output) {
                log::error!("g.popup on_dismiss / g.window on_close: {e}");
            }
        }
    }

    /// The compositor put a window (description `spec`, on `output`) on the
    /// whole screen or took it off: its `on_fullscreen` is told, so what
    /// the interface wants can follow what the compositor did.
    pub fn fullscreened(&self, spec: usize, on: bool) {
        if let Some(Some(f)) = self.fullscreeners.get(spec)
            && let Err(e) = f.call::<()>(on)
        {
            log::error!("g.window on_fullscreen: {e}");
        }
    }

    /// A window (description `spec`) is drawn at `scale` pixels to a logical
    /// unit: its `on_scale` is told.
    pub fn scaled(&self, spec: usize, scale: f64) {
        if let Some(Some(f)) = self.scalers.get(spec)
            && let Err(e) = f.call::<()>(scale)
        {
            log::error!("g.window on_scale: {e}");
        }
    }

    /// Whether an interface has required the service (`"clock"`, `"niri"`,
    /// `"vitals"`): a service nobody required has no source running.
    pub fn wants(&self, service: &str) -> bool {
        self.wanted.borrow().contains(&service)
    }

    /// Starts from `entry` instead of `shell.luau`: another entry point of
    /// the same interface, its modules shared.
    pub fn set_entry(&mut self, entry: &str) {
        self.entry = entry.to_owned();
    }

    /// Evaluates the entry (`shell.luau`) and returns where its surfaces go. Nothing is
    /// mounted until [`Script::mount`]: the runtime first makes a surface for
    /// each output the description asks for.
    pub fn evaluate(&mut self) -> Result<Vec<SurfaceSpec>, String> {
        // A fresh state for each load: modules are evaluated again and
        // nothing of the old chunks survives but the `g.state` signals.
        let lua = Lua::new();
        self.install(&lua).map_err(|e| e.to_string())?;
        let path = self.dir.join(&self.entry);
        let source = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        // What the top-level code starts belongs to this load, and is stopped
        // if the load fails or when the next one is mounted.
        // One g.surface, or a list of them: a shell has several surfaces on
        // each output (a membrane on each edge, the floats, the wallpaper).
        let module_owner = self.module_owner.clone();
        let (scope, result) = Scope::new(|| -> Result<(Vec<Table>, Vec<SurfaceSpec>), String> {
            module_owner.set(current_owner());
            io::set_load_owner(current_owner());
            let returned: Table =
                lua.load(&source).set_name(format!("@{}", path.display())).eval().map_err(|e| e.to_string())?;
            let is_surface = |t: &Table| t.get::<Option<bool>>("__surface").ok().flatten() == Some(true);
            let surfaces: Vec<Table> = if is_surface(&returned) {
                vec![returned]
            } else {
                returned.sequence_values::<Table>().collect::<mlua::Result<_>>().map_err(|e| e.to_string())?
            };
            if surfaces.iter().any(|t| !is_surface(t)) {
                return Err(format!("{} must return g.surface {{ … }}, or a list of them", self.entry));
            }
            let surfaces = hoist_popups(surfaces).map_err(|e| e.to_string())?;
            let specs = surfaces.iter().map(surface_spec).collect::<mlua::Result<Vec<_>>>().map_err(|e| e.to_string())?;
            Ok((surfaces, specs))
        });
        match result {
            Ok((surfaces, specs)) => {
                if let Some((_, _, stale)) = self.pending.replace((lua, surfaces, scope)) {
                    stale.dispose();
                }
                Ok(specs)
            }
            Err(e) => {
                scope.dispose();
                Err(e)
            }
        }
    }

    /// Mounts the evaluated file's content into each target, replacing the
    /// last trees. Content that is a function is called with each target's
    /// output; a table is one tree for one surface. On an error the last
    /// trees stay as they were, and so do the scenes.
    pub fn mount(&mut self, targets: &[Target]) -> Result<(), String> {
        let Some((lua, surfaces, io_scope)) = self.pending.take() else { return Err("nothing evaluated".into()) };
        let mut contents: Vec<LuaValue> = Vec::with_capacity(surfaces.len());
        for (i, surface) in surfaces.iter().enumerate() {
            let content: LuaValue = match surface.get(1) {
                Ok(content) => content,
                Err(e) => {
                    io_scope.dispose();
                    return Err(e.to_string());
                }
            };
            if matches!(content, LuaValue::Table(_)) && targets.iter().filter(|t| t.0 == i).count() > 1 {
                io_scope.dispose();
                return Err("g.surface for several outputs holds a function of the output".into());
            }
            contents.push(content);
        }
        let handlers: Handlers = Rc::default();
        let (wishes, wishes_changed) = (self.wishes.clone(), self.wishes_changed.clone());
        let fluid: Vec<bool> = surfaces.iter().map(|t| t.get::<Option<bool>>("fluid").ok().flatten() == Some(true)).collect();
        let windows: Vec<bool> = surfaces.iter().map(|t| t.get::<Option<bool>>("__window").ok().flatten() == Some(true)).collect();
        // A popup's on_dismiss, a window's on_close: the compositor closed it,
        // or asks to.
        let dismissers: Vec<Option<Function>> = surfaces
            .iter()
            .map(|t| {
                let key = if t.get::<Option<bool>>("__window").ok().flatten() == Some(true) { "on_close" } else { "on_dismiss" };
                t.get::<Option<Function>>(key).ok().flatten()
            })
            .collect();
        let of_windows = |key: &str| -> Vec<Option<Function>> {
            surfaces
                .iter()
                .map(|t| {
                    if t.get::<Option<bool>>("__window").ok().flatten() != Some(true) {
                        return None;
                    }
                    t.get::<Option<Function>>(key).ok().flatten()
                })
                .collect()
        };
        let fullscreeners = of_windows("on_fullscreen");
        let scalers = of_windows("on_scale");
        for (_, _, scene, _) in targets {
            scene.borrow_mut().trying();
        }
        let (scope, result) = Scope::new(|| -> mlua::Result<(Vec<genoma_scene::NodeId>, Vec<Scope>, Option<usize>, Vec<Option<Signal<(f64, f64)>>>)> {
            let load_owner = current_owner();
            let mut holders = Vec::new();
            // Each target's tree in a scope of its own, inside the load's:
            // one can be built again alone.
            let mut target_scopes: Vec<Scope> = Vec::new();
            let mut sizes: Vec<Option<Signal<(f64, f64)>>> = Vec::new();
            for (index, (spec, output, scene, size)) in targets.iter().enumerate() {
                let Some(content) = contents.get(*spec) else { return Err(err("a surface with no description")) };
                let signal = match (fluid.get(*spec), size) {
                    (Some(true), Some((w, h))) => Some(Signal::new((*w as f64, *h as f64))),
                    _ => None,
                };
                sizes.push(signal);
                let stretch = windows.get(*spec).copied().unwrap_or(false);
                let (target_scope, built) = Scope::new(|| build_tree(content, output, size, signal, stretch, scene, &handlers, index));
                match built {
                    Ok(holder) => {
                        holders.push(holder);
                        target_scopes.push(target_scope);
                    }
                    Err(e) => {
                        target_scope.dispose();
                        return Err(e);
                    }
                }
            }
            // present = function(output), reserve = function(output): asked
            // again whenever what they read changes.
            *wishes.borrow_mut() = vec![Wish::default(); targets.len()];
            wishes_changed.set(true);
            for (index, (spec, output, _, _)) in targets.iter().enumerate() {
                let Some(surface) = surfaces.get(*spec) else { continue };
                let present = surface.get::<Option<Function>>("present")?;
                let reserve = match surface.get::<LuaValue>("reserve")? {
                    LuaValue::Function(f) => Some(f),
                    _ => None,
                };
                let anchor = match surface.get::<LuaValue>("anchor")? {
                    LuaValue::Function(f) if surface.get::<Option<bool>>("__popup")? == Some(true) => Some(f),
                    _ => None,
                };
                let title = match surface.get::<LuaValue>("title")? {
                    LuaValue::Function(f) if surface.get::<Option<bool>>("__window")? == Some(true) => Some(f),
                    _ => None,
                };
                // offset = { x, y } or a function giving it: a popup moved
                // from its place (dragged by its content).
                let offset = match surface.get::<LuaValue>("offset")? {
                    v @ (LuaValue::Function(_) | LuaValue::Table(_)) if surface.get::<Option<bool>>("__popup")? == Some(true) => Some(v),
                    _ => None,
                };
                let fullscreen = match surface.get::<LuaValue>("fullscreen")? {
                    v @ (LuaValue::Function(_) | LuaValue::Boolean(_)) if surface.get::<Option<bool>>("__window")? == Some(true) => Some(v),
                    _ => None,
                };
                let parent = match surface.get::<LuaValue>("parent")? {
                    LuaValue::Function(f) if surface.get::<Option<bool>>("__window")? == Some(true) => Some(f),
                    _ => None,
                };
                // extend = function: a window that grows for something it
                // opens (a keypad), where its size is its own.
                let extend = match surface.get::<LuaValue>("extend")? {
                    LuaValue::Function(f) if surface.get::<Option<bool>>("__window")? == Some(true) => Some(f),
                    _ => None,
                };
                if present.is_none() && reserve.is_none() && anchor.is_none() && title.is_none() && fullscreen.is_none() && parent.is_none() && offset.is_none() && extend.is_none() {
                    continue;
                }
                let (wishes, changed, output) = (wishes.clone(), wishes_changed.clone(), output.clone());
                Effect::new(move || {
                    let is_present = match &present {
                        Some(f) => f.call::<Option<bool>>(output.clone()).unwrap_or_else(|e| {
                            log::error!("g.surface present: {e}");
                            Some(true)
                        }) != Some(false),
                        None => true,
                    };
                    let reserving = reserve.as_ref().map(|f| match f.call::<LuaValue>(output.clone()) {
                        Ok(LuaValue::Integer(n)) if n > 0 => Some(n as i32),
                        Ok(LuaValue::Number(n)) if n > 0.0 => Some(n.round() as i32),
                        Ok(_) => None,
                        Err(e) => {
                            log::error!("g.surface reserve: {e}");
                            None
                        }
                    });
                    let anchoring = anchor.as_ref().and_then(|f| match f.call::<Option<String>>(output.clone()) {
                        Ok(id) => id,
                        Err(e) => {
                            log::error!("g.popup anchor: {e}");
                            None
                        }
                    });
                    let titled = title.as_ref().and_then(|f| match f.call::<Option<String>>(output.clone()) {
                        Ok(t) => t,
                        Err(e) => {
                            log::error!("g.window title: {e}");
                            None
                        }
                    });
                    let whole = fullscreen.as_ref().map(|v| match v {
                        LuaValue::Function(f) => f.call::<Option<bool>>(output.clone()).unwrap_or_else(|e| {
                            log::error!("g.window fullscreen: {e}");
                            None
                        }) == Some(true),
                        other => matches!(other, LuaValue::Boolean(true)),
                    });
                    let parented = parent.as_ref().map(|f| match f.call::<Option<String>>(output.clone()) {
                        Ok(handle) => handle.as_deref().and_then(parent_handle),
                        Err(e) => {
                            log::error!("g.window parent: {e}");
                            None
                        }
                    });
                    let moved = offset.as_ref().and_then(|v| {
                        let t = match v {
                            LuaValue::Function(f) => match f.call::<Option<Table>>(output.clone()) {
                                Ok(t) => t,
                                Err(e) => {
                                    log::error!("g.popup offset: {e}");
                                    None
                                }
                            },
                            LuaValue::Table(t) => Some(t.clone()),
                            _ => None,
                        }?;
                        let at = |k: &str, i: i64| -> f64 {
                            t.get::<Option<f64>>(k).ok().flatten().or_else(|| t.get::<Option<f64>>(i).ok().flatten()).unwrap_or(0.0)
                        };
                        Some((at("x", 1).round() as i32, at("y", 2).round() as i32))
                    });
                    let extending = extend.as_ref().and_then(|f| match f.call::<Option<Table>>(output.clone()) {
                        Ok(t) => t.map(|t| {
                            let at = |k: &str, i: i64| -> f64 {
                                t.get::<Option<f64>>(k).ok().flatten().or_else(|| t.get::<Option<f64>>(i).ok().flatten()).unwrap_or(0.0)
                            };
                            (at("w", 1).round() as i32, at("h", 2).round() as i32)
                        }),
                        Err(e) => {
                            log::error!("g.window extend: {e}");
                            None
                        }
                    });
                    let wish = Wish { present: is_present, reserve: reserving, anchor: anchoring, title: titled, fullscreen: whole, parent: parented, offset: moved, extend: extending };
                    let mut all = wishes.borrow_mut();
                    if let Some(w) = all.get_mut(index) {
                        if *w != wish {
                            *w = wish;
                            changed.set(true);
                        }
                    }
                });
            }
            Ok((holders, target_scopes, load_owner, sizes))
        });
        match result {
            Ok((holders, target_scopes, load_owner, sizes)) => {
                for (_, _, scene, _) in targets {
                    scene.borrow_mut().tried(true);
                }
                self.sizes = sizes;
                self.fluid = fluid;
                self.windows = windows;
                self.dismissers = dismissers;
                self.fullscreeners = fullscreeners;
                self.scalers = scalers;
                self.target_scopes = target_scopes.into_iter().map(Some).collect();
                self.load_owner = load_owner;
                if let Some(old) = self.scope.take() {
                    old.dispose();
                }
                if let Some(old) = self.io_scope.replace(io_scope) {
                    old.dispose();
                }
                for ((_, _, scene, _), holder) in targets.iter().zip(holders) {
                    let mut s = scene.borrow_mut();
                    let root = s.root();
                    s.clear();
                    s.append(root, holder);
                    s.set_icon_dirs(self.icon_dirs.borrow().clone());
                }
                self.scenes = targets.iter().map(|(_, _, s, _)| s.clone()).collect();
                self.contents = contents;
                self.scope = Some(scope);
                self.lua = lua;
                // The map itself, not its contents: a keyed list adds and
                // drops its rows' handlers in it after the mount.
                self.handlers = handlers;
                Ok(())
            }
            Err(e) => {
                scope.dispose();
                io_scope.dispose();
                for (_, _, scene, _) in targets {
                    scene.borrow_mut().tried(false);
                }
                Err(e.to_string())
            }
        }
    }

    fn install(&self, lua: &Lua) -> mlua::Result<()> {
        list::set_host(self.host.clone());
        let g = lua.create_table()?;
        // g.focus.move(1 | -1), g.focus.press(), g.focus.clear(): the
        // keyboard's way through the open cell's buttons, done once the key
        // that asked is handled. g.focus.held(): whether one has it.
        let focus = lua.create_table()?;
        for (verb, request) in [("press", FocusRequest::Press), ("clear", FocusRequest::Clear)] {
            let queue = self.focus.0.clone();
            focus.set(verb, lua.create_function(move |_, ()| {
                queue.borrow_mut().push(request);
                Ok(())
            })?)?;
        }
        let queue = self.focus.0.clone();
        focus.set("move", lua.create_function(move |_, step: i32| {
            queue.borrow_mut().push(FocusRequest::Move(if step < 0 { -1 } else { 1 }));
            Ok(())
        })?)?;
        let held = self.focus.1.clone();
        focus.set("held", lua.create_function(move |_, ()| Ok(held.get()))?)?;
        old_name(lua, &g, "focus_move", "g.focus_move", "g.focus.move", &focus.get("move")?)?;
        old_name(lua, &g, "focus_press", "g.focus_press", "g.focus.press", &focus.get("press")?)?;
        old_name(lua, &g, "focus_clear", "g.focus_clear", "g.focus.clear", &focus.get("clear")?)?;
        old_name(lua, &g, "has_focus", "g.has_focus", "g.focus.held", &focus.get("held")?)?;
        g.set("focus", focus)?;
        // g.modifiers() → { ctrl, shift, alt, logo }: held now, for a press or
        // a wheel step to be read with; reactive, so a release is seen too.
        let modifiers = self.modifiers;
        g.set(
            "modifiers",
            lua.create_function(move |lua, ()| {
                let m = modifiers.get();
                let t = lua.create_table()?;
                t.set("ctrl", m.ctrl)?;
                t.set("shift", m.shift)?;
                t.set("alt", m.alt)?;
                t.set("logo", m.logo)?;
                Ok(t)
            })?,
        )?;
        // g.glass { blur = 20, saturation = 1.2, contrast = 1, brightness = 1,
        // noise = 0.02 }: the glass under the blurred shapes, for a
        // compositor that draws them itself (Stroma); elsewhere the
        // compositor's own settings say. Left out is what changes nothing.
        let glass = self.glass;
        g.set(
            "glass",
            lua.create_function(move |_, t: mlua::Table| {
                let n = |k: &str, d: f32| t.get::<Option<f32>>(k).map(|v| v.unwrap_or(d));
                glass.set(Glass { blur: n("blur", 0.0)?.max(0.0), saturation: n("saturation", 1.0)?, contrast: n("contrast", 1.0)?, brightness: n("brightness", 1.0)?, noise: n("noise", 0.0)?.max(0.0) });
                Ok(())
            })?,
        )?;
        // Now compositor:windows_look and compositor:windows_soften.
        let look = lua.create_function(|_, t: Table| windows_look(&t))?;
        old_name(lua, &g, "windows_look", "g.windows_look", "compositor:windows_look (@genoma/compositor)", &look)?;
        let soften = lua.create_function(|_, (output, blur): (String, f64)| {
            genoma_core::soften::set(&output, blur);
            Ok(())
        })?;
        old_name(lua, &g, "windows_soften", "g.windows_soften", "compositor:windows_soften (@genoma/compositor)", &soften)?;
        // g.pressed_at() → x, y: where on its surface the last press was, of
        // the pointer or a finger: where a menu opens.
        let pressed_at = self.pressed_at.clone();
        g.set("pressed_at", lua.create_function(move |_, ()| Ok(pressed_at.get()))?)?;
        // g.activation_token { app_id = "…", on_token = function(token) … end }:
        // a token from the compositor for a program about to start, its
        // window then given the focus (XDG_ACTIVATION_TOKEN in its
        // environment). nil where the compositor gives none. The requests of
        // an older load go with it.
        self.activation_waiting.borrow_mut().clear();
        self.activation.borrow_mut().clear();
        let (queue, waiting, next) = (self.activation.clone(), self.activation_waiting.clone(), self.activation_next.clone());
        g.set(
            "activation_token",
            lua.create_function(move |_, t: Table| {
                let on_token: Function = t.get("on_token").map_err(|_| err("g.activation_token needs on_token, a function"))?;
                let id = next.get() + 1;
                next.set(id);
                waiting.borrow_mut().insert(id, on_token);
                queue.borrow_mut().push((id, t.get::<Option<String>>("app_id")?));
                Ok(())
            })?,
        )?;
        // g.activate(token): the interface's window given the focus with a
        // token another program passed, now or as soon as it is open.
        let queue = self.activate.clone();
        g.set(
            "activate",
            lua.create_function(move |_, token: String| {
                if !token.is_empty() {
                    queue.borrow_mut().push(token);
                }
                Ok(())
            })?,
        )?;
        // g.ipc("cell", { toggle = function(domain) … end }): what a call
        // from outside reaches, for this load.
        lua.set_named_registry_value(IPC, lua.create_table()?)?;
        // g.outputs() → { { name, description, make, model, width, height } }:
        // the outputs now, in the compositor's order. A change reloads.
        let outputs = self.outputs.clone();
        g.set(
            "outputs",
            lua.create_function(move |lua, ()| {
                let list = lua.create_table()?;
                for (i, o) in outputs.borrow().iter().enumerate() {
                    let t = lua.create_table()?;
                    t.set("name", o.name.as_str())?;
                    t.set("description", o.description.as_str())?;
                    t.set("make", o.make.as_str())?;
                    t.set("model", o.model.as_str())?;
                    if let Some((w, h)) = o.size {
                        t.set("width", w)?;
                        t.set("height", h)?;
                    }
                    list.set(i + 1, t)?;
                }
                Ok(list)
            })?,
        )?;
        g.set(
            "ipc",
            lua.create_function(|lua, (target, functions): (String, Table)| {
                let targets: Table = lua.named_registry_value(IPC)?;
                targets.set(target, functions)
            })?,
        )?;
        // The building blocks of a service written in Luau (PRD §9.2).
        let host = self.host.clone();
        g.set("timer", lua.create_function(move |_, t: Table| io::timer(&host, t))?)?;
        let host = self.host.clone();
        g.set("process", lua.create_function(move |_, t: Table| io::process(&host, t))?)?;
        // g.player { src = …, playing, loop, muted, volume, on_ended, on_error }
        // and g.video { player = …, fit = "contain" }: docs/p3-video-plan.md.
        let video_host = self.host.clone();
        g.set("player", lua.create_function(move |_, t: Table| video::player(&video_host, t))?)?;
        g.set("video", lua.create_function(video::video)?)?;
        let picture_host = self.host.clone();
        g.set("picture", lua.create_function(move |_, t: Table| picture::picture(&picture_host, t))?)?;
        let pdf_host = self.host.clone();
        g.set("pdf", lua.create_function(move |_, t: Table| pdf::pdf(&pdf_host, t))?)?;
        // A relative path is the interface's own: `../config/default.json`
        // from Bioma's genoma/ directory.
        let (host, dir) = (self.host.clone(), self.dir.clone());
        g.set(
            "file",
            lua.create_function(move |_, t: Table| {
                let path: String = t.get("path")?;
                if !(path.starts_with('/') || path.starts_with('~') || path.starts_with('$')) {
                    t.set("path", dir.join(&path).display().to_string())?;
                }
                io::file(&host, t)
            })?,
        )?;
        let (host, dir) = (self.host.clone(), self.dir.clone());
        g.set(
            "folder",
            lua.create_function(move |_, t: Table| {
                let path: String = t.get("path")?;
                if !(path.starts_with('/') || path.starts_with('~') || path.starts_with('$')) {
                    t.set("path", dir.join(&path).display().to_string())?;
                }
                io::folder(&host, t)
            })?,
        )?;
        let (host, dir) = (self.host.clone(), self.dir.clone());
        g.set("directory", lua.create_function(move |_, t: Table| directory::directory(&host, dir.clone(), t))?)?;
        // g.computed(fn), g.animated(value):
        // an interface's own modules (Bioma's core/ singletons).
        g.set("computed", lua.create_function(|_, f: Function| Ok(values::computed(f)))?)?;
        // g.map(items, key, make): a keyed list of things made once per key.
        g.set("map", lua.create_function(values::map)?)?;
        // g.cleanup(fn): fn runs when what is being made now is disposed (a
        // row of g.map or g.each gone, the load replaced).
        g.set(
            "cleanup",
            lua.create_function(|_, f: Function| {
                on_cleanup(move || {
                    if let Err(e) = f.call::<()>(()) {
                        log::error!("g.cleanup: {e}");
                    }
                });
                Ok(())
            })?,
        )?;
        let host = self.host.clone();
        g.set("animated", lua.create_function(move |_, v: LuaValue| values::animated(&host, v))?)?;
        // g.array(t): t, marked as a list, so that empty it is still written
        // as [] and not as {}. The mark is a protected metatable: a marked
        // table is copied by hand, not with table.clone.
        g.set(
            "array",
            lua.create_function(|lua, t: Option<mlua::Table>| {
                let t = match t {
                    Some(t) => t,
                    None => lua.create_table()?,
                };
                t.set_metatable(Some(mlua::LuaSerdeExt::array_metatable(lua)))?;
                Ok(t)
            })?,
        )?;
        // g.effect(fn): runs it now and again whenever what it read changes;
        // stopped with the load. For what reacts rather than draws: the
        // timing set redefined when its speed changes, a theme transition
        // started when the palette does.
        g.set(
            "effect",
            lua.create_function(|_, f: Function| {
                Effect::new(move || {
                    if let Err(e) = profile::timed("effect", &f, || f.call::<()>(())) {
                        log::error!("g.effect: {e}");
                    }
                });
                Ok(())
            })?,
        )?;
        // g.watch(source, handler): handler(value) now and whenever what
        // source read changes — QML's onXChanged. Only the source is
        // tracked; the handler runs untracked, and what it starts (a
        // g.after) is not the watch's, so the next change does not stop it:
        // it is the load's, which the next load stops.
        let watch_owner = self.module_owner.clone();
        g.set(
            "watch",
            lua.create_function(move |_, (source, handler): (Function, Function)| {
                let watch_owner = watch_owner.clone();
                Effect::new(move || {
                    let value = match profile::timed("watch", &source, || source.call::<LuaValue>(())) {
                        Ok(v) => v,
                        Err(e) => {
                            log::error!("g.watch source: {e}");
                            return;
                        }
                    };
                    let handler = handler.clone();
                    owned_by(watch_owner.get(), || {
                        if let Err(e) = handler.call::<()>(value) {
                            log::error!("g.watch: {e}");
                        }
                    });
                });
                Ok(())
            })?,
        )?;
        // g.desktop_entries() → { { id, name, generic_name, comment, icon,
        // exec, startup_class, path, terminal, keywords, categories,
        // actions = { { id, name, icon, exec } }, file } }: the applications
        // the menu offers, read now.
        g.set(
            "desktop_entries",
            lua.create_function(|lua, ()| {
                renamed(lua, "g.desktop_entries", "apps.list (@genoma/apps)");
                let list = lua.create_table()?;
                for (i, e) in genoma_services::icons::desktop_entries().into_iter().enumerate() {
                    let t = lua.create_table()?;
                    t.set("id", e.id)?;
                    t.set("name", e.name)?;
                    t.set("generic_name", e.generic_name)?;
                    t.set("comment", e.comment)?;
                    t.set("icon", e.icon)?;
                    t.set("exec", e.exec)?;
                    t.set("startup_class", e.startup_class)?;
                    t.set("path", e.path)?;
                    t.set("terminal", e.terminal)?;
                    t.set("keywords", e.keywords)?;
                    t.set("categories", e.categories)?;
                    let actions = lua.create_table()?;
                    for (k, a) in e.actions.into_iter().enumerate() {
                        let at = lua.create_table()?;
                        at.set("id", a.id)?;
                        at.set("name", a.name)?;
                        at.set("icon", a.icon)?;
                        at.set("exec", a.exec)?;
                        actions.set(k + 1, at)?;
                    }
                    t.set("actions", actions)?;
                    t.set("file", e.file.display().to_string())?;
                    list.set(i + 1, t)?;
                }
                Ok(list)
            })?,
        )?;
        // g.icon_path("firefox", size?) → the file the icon theme gives for
        // it, the one drawn for the size when there is one, or nil.
        g.set(
            "icon_path",
            lua.create_function(|_, (name, size): (String, Option<f64>)| {
                Ok(themed(&name, size).map(|p| p.display().to_string()))
            })?,
        )?;
        // g.batch(fn): the signals fn sets are heard once it returns, so a
        // binding reading several of them runs once, not once for each.
        g.set(
            "batch",
            lua.create_function(|_, f: Function| genoma_core::reactive::batch(|| f.call::<LuaValue>(())))?,
        )?;
        // g.lasting(fn): what fn makes (a computed, a signal) belongs to the
        // load, as a module's own state does, not to the binding or effect
        // that happens to be running: a memo made the first time a binding
        // asks for it outlives that binding's next run.
        let lasting_owner = self.module_owner.clone();
        g.set(
            "lasting",
            lua.create_function(move |_, f: Function| owned_by(lasting_owner.get(), || f.call::<LuaValue>(())))?,
        )?;
        // g.crossing("theme", fn): a batch whose colours cross rather than
        // jump. What `fn` changes reaches every binding once; each colour a
        // binding then sets, whatever transition its node names, is
        // carried from the old to the new over that timing entry by the
        // scene. A palette crossed by stepping its roles in Luau re-ran
        // every binding at every step and filled the frame. Called from
        // inside a binding or an effect, the bindings would run after it,
        // once the wave under way settles: call it from a timer or a
        // callback (g.after(0, …)).
        g.set(
            "crossing",
            lua.create_function(|_, (name, f): (String, Function)| {
                let timing = timing::get(&name).ok_or_else(|| err(format!("g.crossing: no timing named {name}")))?;
                let previous = CROSSING.with(|c| c.replace(Some(timing)));
                let result = genoma_core::reactive::batch(|| f.call::<LuaValue>(()));
                CROSSING.with(|c| *c.borrow_mut() = previous);
                result
            })?,
        )?;
        // g.untracked(fn): its results, all of them, without what it read
        // becoming a dependency of the binding around it (one value only
        // until 2026-12-21: `local x, y = g.untracked(sel)` left y nil).
        g.set(
            "untracked",
            lua.create_function(|_, f: Function| genoma_core::reactive::untracked(|| f.call::<mlua::MultiValue>(())))?,
        )?;
        // g.env("XDG_CONFIG_HOME") → its value or nil: the sandbox has no
        // environment of its own.
        g.set("env", lua.create_function(|_, name: String| Ok(std::env::var(name).ok()))?)?;
        // g.colour.lift("#…", 0.05), g.colour.contrast(a, b), …: colour
        // arithmetic, Qt's, for what a theme derives (colour.rs).
        g.set("colour", colour::table(lua)?)?;
        // g.signal(value): a value bindings follow, made anew by each load
        // (g.state is the one kept across loads).
        g.set("signal", lua.create_function(|_, initial: LuaValue| Ok(State(Signal::new(StateValue::from_lua(&initial)))))?)?;
        let host = self.host.clone();
        g.set("after", lua.create_function(move |_, args: (f64, Function)| io::after(&host, args))?)?;
        // g.now(): seconds on a monotonic clock, for measuring a wait.
        let epoch = std::time::Instant::now();
        g.set("now", lua.create_function(move |_, ()| Ok(epoch.elapsed().as_secs_f64()))?)?;
        // g.text_width { text, font, size, weight, italic, tabular, tracking }:
        // logical units, as the text would be drawn.
        let host = self.host.clone();
        g.set(
            "text_width",
            lua.create_function(move |_, t: Table| {
                let text: String = t.get("text")?;
                let font: Option<String> = t.get("font")?;
                let style = genoma_scene::TextStyle {
                    font: font.as_deref(),
                    italic: t.get::<Option<bool>>("italic")?.unwrap_or(false),
                    tabular: t.get::<Option<bool>>("tabular")?.unwrap_or(false),
                    weight: t.get::<Option<f64>>("weight")?.map(|w| w.clamp(100.0, 900.0) as u16),
                    tracking: t.get::<Option<f32>>("tracking")?.unwrap_or(0.0),
                };
                Ok(host.measure(&text, t.get("size")?, &style))
            })?,
        )?;
        // g.text_height { text, font, size, weight, italic, tabular, tracking,
        // width, runs }: logical units, as the text would be drawn wrapped
        // within `width` (a text node with `wrap` and that `max_width`).
        let host = self.host.clone();
        g.set(
            "text_height",
            lua.create_function(move |_, t: Table| {
                let text: String = t.get("text")?;
                let font: Option<String> = t.get("font")?;
                let style = genoma_scene::TextStyle {
                    font: font.as_deref(),
                    italic: t.get::<Option<bool>>("italic")?.unwrap_or(false),
                    tabular: t.get::<Option<bool>>("tabular")?.unwrap_or(false),
                    weight: t.get::<Option<f64>>("weight")?.map(|w| w.clamp(100.0, 900.0) as u16),
                    tracking: t.get::<Option<f32>>("tracking")?.unwrap_or(0.0),
                };
                let runs = match convert(genoma_scene::Prop::Runs, &t.get::<LuaValue>("runs")?) {
                    Ok(genoma_scene::Value::Runs(runs)) => runs,
                    Ok(_) => Vec::new(),
                    Err(e) => return Err(mlua::Error::runtime(e)),
                };
                Ok(host.measure_wrapped(&text, t.get("size")?, &style, t.get("width")?, &runs))
            })?,
        )?;
        // g.quit(code): the interface is done and the process ends, with that
        // exit status (0 by default): a greeter once the session it started
        // has taken over. The compositor takes its surfaces down.
        g.set(
            "quit",
            lua.create_function(|_, code: Option<i32>| -> mlua::Result<()> {
                log::info!("quit, as the interface asked");
                std::process::exit(code.unwrap_or(0))
            })?,
        )?;
        // g.dir: the interface's directory.
        g.set("dir", self.dir.display().to_string())?;
        // g.json.decode(text) → the value; g.json.encode(value, pretty) →
        // text; g.json.set(text, path, value): a document with keys set.
        let json = lua.create_table()?;
        json.set(
            "decode",
            lua.create_function(|lua, text: String| {
                use mlua::LuaSerdeExt;
                let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| err(format!("g.json.decode: {e}")))?;
                // A JSON null is nil, as Luau reads absence: niri's
                // `"id": null` is no focused window, not a truthy value.
                // And a list is a plain table: mlua's marker for one is a
                // protected metatable, which table.clone refuses. An emptied
                // list is written back as a list by g.json.set all the same.
                let options = mlua::serde::SerializeOptions::new()
                    .serialize_none_to_null(false)
                    .serialize_unit_to_null(false)
                    .set_array_metatable(false);
                lua.to_value_with(&value, options)
            })?,
        )?;
        json.set(
            "encode",
            lua.create_function(|lua, (value, pretty): (LuaValue, Option<bool>)| {
                use mlua::LuaSerdeExt;
                let value: serde_json::Value = lua.from_value(value)?;
                let text = if pretty.unwrap_or(false) { serde_json::to_string_pretty(&value) } else { serde_json::to_string(&value) };
                text.map_err(|e| err(format!("g.json.encode: {e}")))
            })?,
        )?;
        json.set("set", lua.create_function(values::json_set)?)?;
        // g.sha256(data), g.base64.encode / decode, g.random_bytes(n):
        // bytes for protocols written in Luau.
        g.set("sha256", lua.create_function(bytes::sha256)?)?;
        g.set("file_uri", lua.create_function(bytes::file_uri)?)?;
        g.set("uri_path", lua.create_function(bytes::uri_path)?)?;
        let base64_table = lua.create_table()?;
        base64_table.set("encode", lua.create_function(bytes::encode)?)?;
        base64_table.set("decode", lua.create_function(bytes::decode)?)?;
        g.set("base64", base64_table)?;
        g.set("random_bytes", lua.create_function(bytes::random_bytes)?)?;
        let host = self.host.clone();
        g.set("socket", lua.create_function(move |_, t: Table| io::socket(&host, t))?)?;
        // g.serve { port, on_request }: HTTP on 127.0.0.1, read on the loop.
        let host = self.host.clone();
        g.set("serve", lua.create_function(move |lua, t: Table| serve::serve(&host, lua, t))?)?;
        // g.http { url, … }: a request off the loop, connections kept.
        let host = self.host.clone();
        g.set("http", lua.create_function(move |lua, t: Table| http::request(&host, lua, t))?)?;
        // g.websocket { url, … }: ws:// and wss://, read on the loop.
        let host = self.host.clone();
        g.set("websocket", lua.create_function(move |lua, t: Table| websocket::connect(&host, lua, t))?)?;
        // g.pty { command, … }: a program on a pseudo-terminal of its own.
        let host = self.host.clone();
        g.set("pty", lua.create_function(move |lua, t: Table| pty::open(&host, lua, t))?)?;
        // g.terminal { pty, … }: what the program writes, parsed into a grid.
        g.set("terminal", lua.create_function(move |_, t: Table| terminal::open(t))?)?;
        let host = self.host.clone();
        g.set("greetd", lua.create_function(move |_, t: Table| greetd::connect(&host, t))?)?;
        let dbus_table = lua.create_table()?;
        let get_dbus = {
            let (host, cell) = (self.host.clone(), self.dbus.clone());
            move || -> mlua::Result<Rc<dbus::Dbus>> {
                if let Some(d) = cell.borrow().as_ref() {
                    return Ok(d.clone());
                }
                let d = dbus::Dbus::new(&host)?;
                *cell.borrow_mut() = Some(d.clone());
                Ok(d)
            }
        };
        let f = get_dbus.clone();
        dbus_table.set("call", lua.create_function(move |_, t: Table| dbus::call_from(&f()?, t))?)?;
        let f = get_dbus.clone();
        dbus_table.set("get", lua.create_function(move |_, t: Table| dbus::get_from(&f()?, t))?)?;
        let f = get_dbus.clone();
        dbus_table.set("set", lua.create_function(move |_, t: Table| dbus::set_from(&f()?, t))?)?;
        let f = get_dbus.clone();
        dbus_table.set("watch", lua.create_function(move |_, t: Table| dbus::watch_from(&f()?, t))?)?;
        // g.dbus.serve { … }: an object of the interface's on the bus.
        let f = get_dbus.clone();
        dbus_table.set("serve", lua.create_function(move |lua, t: Table| dbus_serve::serve(&f()?, lua, t))?)?;
        // g.contours { … }: a picture's outlines, from a thread, through the
        // same channel into the loop.
        let f = get_dbus.clone();
        g.set("contours", lua.create_function(move |_, t: Table| contours::start(&f()?, t))?)?;
        // g.palette { … }: a picture's colours, the same way.
        let f = get_dbus.clone();
        g.set("palette", lua.create_function(move |_, t: Table| palette::start(&f()?, t))?)?;
        // g.tags { … }: what sound files say of themselves, the same way.
        let f = get_dbus.clone();
        g.set("tags", lua.create_function(move |lua, t: Table| video::tags(&f()?, lua, t))?)?;
        // g.render { … }: nodes drawn once into a PNG, written on a thread.
        let (f, render_host) = (get_dbus.clone(), self.host.clone());
        g.set("render", lua.create_function(move |_, t: Table| render::start(&render_host, &f()?, t))?)?;
        // g.pam.start { … }: PAM, through the same channel into the loop.
        let pam_table = lua.create_table()?;
        let f = get_dbus;
        pam_table.set("start", lua.create_function(move |_, t: Table| auth::start(&f()?, t))?)?;
        g.set("pam", pam_table)?;
        // g.dbus.variant("y", 2): a value with the type it takes in a `v`.
        dbus_table.set(
            "variant",
            lua.create_function(|lua, (signature, value): (String, LuaValue)| {
                let t = lua.create_table()?;
                t.raw_set("__dbus_signature", signature)?;
                t.raw_set("__dbus_value", value)?;
                Ok(t)
            })?,
        )?;
        g.set("dbus", dbus_table)?;
        for kind in ["box", "capsule", "text", "icon", "image", "thread", "emitter", "shader", "field", "each", "list", "path", "terminal_view"] {
            g.set(
                kind,
                lua.create_function(move |_, t: Table| {
                    t.set("__kind", kind)?;
                    Ok(t)
                })?,
            )?;
        }
        g.set(
            "surface",
            lua.create_function(|_, t: Table| {
                t.set("__surface", true)?;
                Ok(t)
            })?,
        )?;
        // g.svg { src = "…svg", width, height, color, parts = { id = { … } } }:
        // a document as nodes, each part by its id.
        let svg_dir = self.dir.clone();
        g.set("svg", lua.create_function(move |lua, t: Table| svg::svg(lua, t, &svg_dir))?)?;
        // g.popup { anchor = "clock", side = "bottom", … }: a surface that
        // opens beside a node of another one, over everything, for as long
        // as its `present` says.
        g.set(
            "popup",
            lua.create_function(|_, t: Table| {
                t.set("__surface", true)?;
                t.set("__popup", true)?;
                Ok(t)
            })?,
        )?;
        // g.window { title = "Settings", app_id = "…", width, height, … }:
        // a surface the compositor manages as a program's window, for as
        // long as its `present` says; `on_close` hears the compositor ask
        // to close it. `parent = "wayland:<handle>"` puts it over another
        // program's window (xdg-foreign), `dialog`/`modal` mark it as a
        // dialog (xdg-dialog-v1).
        g.set(
            "window",
            lua.create_function(|_, t: Table| {
                t.set("__surface", true)?;
                t.set("__window", true)?;
                Ok(t)
            })?,
        )?;
        // g.drag_picture { x = 12, y = 12, node }: what is seen under the
        // pointer while something is dragged out of the interface.
        g.set(
            "drag_picture",
            lua.create_function(|_, t: Table| {
                t.set("__surface", true)?;
                t.set("__picture", true)?;
                Ok(t)
            })?,
        )?;
        // g.timing { open = { duration = 0.25, curve = { … } }, … }: the one
        // place a duration may be written. g.timing_default { … } defines
        // only the names not defined yet: what a library offers, which a
        // shell may have retimed before requiring it, or retime after.
        for (name, keep) in [("timing", false), ("timing_default", true)] {
            g.set(
                name,
                lua.create_function(move |_, set: Table| {
                    for pair in set.pairs::<String, Table>() {
                        let (name, entry) = pair?;
                        if keep && timing::get(&name).is_some() {
                            continue;
                        }
                        timing::define(&name, timing_entry(&name, &entry)?);
                    }
                    Ok(())
                })?,
            )?;
        }
        // g.icon_dir("~/…/assets/icons"): where icon names are looked up.
        let icon_dirs = self.icon_dirs.clone();
        g.set(
            "icon_dir",
            lua.create_function(move |_, dirs: mlua::Variadic<String>| {
                let home = std::env::var("HOME").unwrap_or_default();
                let dirs = dirs
                    .iter()
                    .map(|d| PathBuf::from(d.strip_prefix("~/").map_or(d.clone(), |r| format!("{home}/{r}"))))
                    .collect();
                *icon_dirs.borrow_mut() = dirs;
                Ok(())
            })?,
        )?;
        // g.app_icon("firefox") → the icon file's path, or nil.
        g.set(
            "app_icon",
            lua.create_function(|_, app_id: Option<String>| {
                Ok(app_id
                    .and_then(|id| genoma_services::icons::app_icon(&id))
                    .map(|p| p.to_string_lossy().into_owned()))
            })?,
        )?;
        // g.json.read("~/.config/bioma/generated/palette.json"): a data file read at
        // load, only from the user's configuration directory.
        json.set(
            "read",
            lua.create_function(|lua, path: String| {
                use mlua::LuaSerdeExt;
                let home = std::env::var("HOME").map_err(|_| err("no HOME"))?;
                let config = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| format!("{home}/.config"));
                let path = match path.strip_prefix("~/") {
                    Some(rest) => format!("{home}/{rest}"),
                    None => path,
                };
                let resolved = std::fs::canonicalize(&path).map_err(|e| err(format!("{path}: {e}")))?;
                if !resolved.starts_with(&config) {
                    return Err(err(format!("{path}: g.json.read reads only inside {config}")));
                }
                let text = std::fs::read_to_string(&resolved).map_err(|e| err(format!("{path}: {e}")))?;
                let value: serde_json::Value =
                    serde_json::from_str(&text).map_err(|e| err(format!("{path}: {e}")))?;
                lua.to_value(&value)
            })?,
        )?;
        // The names before 0.1.65; g.json(path) too.
        old_name(lua, &g, "parse_json", "g.parse_json", "g.json.decode", &json.get("decode")?)?;
        old_name(lua, &g, "to_json", "g.to_json", "g.json.encode", &json.get("encode")?)?;
        old_name(lua, &g, "json_set", "g.json_set", "g.json.set", &json.get("set")?)?;
        let meta = lua.create_table()?;
        let read: Function = json.get("read")?;
        meta.set("__call", lua.create_function(move |lua, (_, path): (LuaValue, String)| {
            renamed(lua, "g.json(path)", "g.json.read(path)");
            read.call::<LuaValue>(path)
        })?)?;
        json.set_metatable(Some(meta))?;
        g.set("json", json)?;
        // g.state("key", initial): a signal kept across reloads by its key.
        let states = self.states.clone();
        g.set(
            "state",
            lua.create_function(move |_, (key, initial): (String, LuaValue)| {
                let mut states = states.borrow_mut();
                let signal = *states
                    .entry(key)
                    .or_insert_with(|| detached(|| Signal::new(StateValue::from_lua(&initial))));
                Ok(State(signal))
            })?,
        )?;

        let dir = self.dir.clone();
        let services = self.services.clone();
        let wanted = self.wanted.clone();
        let module_owner = self.module_owner.clone();
        let mocks = self.mocks.clone();
        let host = self.host.clone();
        let jobs = self.files.clone();
        let cache: Table = lua.create_table()?;
        let require = lua.create_function(move |lua, name: String| -> mlua::Result<LuaValue> {
            if let Some(v) = cache.get::<Option<LuaValue>>(name.as_str())? {
                return Ok(v);
            }
            let mocked = mocks.borrow().get(&name).cloned();
            let value = match name.as_str() {
                _ if mocked.is_some() => {
                    let path = mocked.expect("checked");
                    let source = std::fs::read_to_string(&path).map_err(|e| err(format!("mock {name}: {}: {e}", path.display())))?;
                    owned_by(module_owner.get(), || lua.load(&source).set_name(format!("@{}", path.display())).eval())?
                }
                "@genoma" => LuaValue::Table(g.clone()),
                "@genoma/clock" | "@genoma/processes" | "@genoma/niri" | "@genoma/compositor" | "@genoma/vitals" | "@genoma/power" | "@genoma/network" | "@genoma/media" | "@genoma/audio" | "@genoma/bluetooth" | "@genoma/toplevels" | "@genoma/displays" | "@genoma/gamma" | "@genoma/capture" | "@genoma/idle" | "@genoma/lock" | "@genoma/tray" | "@genoma/polkit" | "@genoma/notifications" | "@genoma/clipboard" | "@genoma/apps" | "@genoma/session" | "@genoma/spectrum" | "@genoma/brightness" | "@genoma/drives" | "@genoma/shares" | "@genoma/accounts" | "@genoma/portal" | "@genoma/localsend" | "@genoma/gamepad" | "@genoma/typing" | "@genoma/mime" | "@genoma/thumbnails" | "@genoma/files" | "@genoma/trash" => {
                    let service = &name["@genoma/".len()..];
                    let key: &'static str = match service {
                        "clock" => "clock",
                        "niri" => "niri",
                        "compositor" => "compositor",
                        "power" => "power",
                        "network" => "network",
                        "media" => "media",
                        "audio" => "audio",
                        "bluetooth" => "bluetooth",
                        "toplevels" => "toplevels",
                        "displays" => "displays",
                        "gamma" => "gamma",
                        "capture" => "capture",
                        "idle" => "idle",
                        "lock" => "lock",
                        "tray" => "tray",
                        "polkit" => "polkit",
                        "notifications" => "notifications",
                        "clipboard" => "clipboard",
                        "apps" => "apps",
                        "session" => "session",
                        "spectrum" => "spectrum",
                        "brightness" => "brightness",
                        "drives" => "drives",
                        "processes" => "processes",
                        "shares" => "shares",
                        "accounts" => "accounts",
                        "portal" => "portal",
                        "localsend" => "localsend",
                        "gamepad" => "gamepad",
                        "typing" => "typing",
                        "mime" => "mime",
                        "thumbnails" => "thumbnails",
                        "files" => "files",
                        "trash" => "trash",
                        _ => "vitals",
                    };
                    if !wanted.borrow().contains(&key) {
                        wanted.borrow_mut().push(key);
                    }
                    let data = match key {
                        "clock" => lua.create_userdata(ClockRef(services.clock.clone()))?,
                        "niri" => match (renamed(lua, "@genoma/niri", "@genoma/compositor"), &services.niri).1 {
                            Some(niri) => lua.create_userdata(NiriRef(niri.clone()))?,
                            None => return Err(err("niri's socket is not available")),
                        },
                        "compositor" => match &services.compositor {
                            Some(c) => lua.create_userdata(CompositorRef(c.clone()))?,
                            None => return Err(err("no compositor service")),
                        },
                        "power" => lua.create_userdata(PowerRef(services.power.clone()))?,
                        "network" => lua.create_userdata(NetworkRef(services.network.clone()))?,
                        "media" => lua.create_userdata(MediaRef(services.media.clone()))?,
                        "audio" => lua.create_userdata(AudioRef(services.audio.clone()))?,
                        "bluetooth" => lua.create_userdata(BluetoothRef(services.bluetooth.clone()))?,
                        "toplevels" => lua.create_userdata(ToplevelsRef(services.toplevels.clone()))?,
                        "displays" => lua.create_userdata(DisplaysRef(services.displays.clone()))?,
                        "gamma" => lua.create_userdata(GammaRef(services.gamma.clone()))?,
                        "capture" => lua.create_userdata(CaptureRef(services.capture.clone()))?,
                        "idle" => lua.create_userdata(IdleRef(services.idle.clone()))?,
                        "lock" => lua.create_userdata(LockRef(services.lock.clone()))?,
                        "tray" => lua.create_userdata(TrayRef(services.tray.clone()))?,
                        "polkit" => lua.create_userdata(PolkitRef(services.polkit.clone()))?,
                        "notifications" => lua.create_userdata(NotificationsRef(services.notifications.clone()))?,
                        "clipboard" => lua.create_userdata(ClipboardRef(services.clipboard.clone()))?,
                        "apps" => lua.create_userdata(AppsRef(services.apps.clone()))?,
                        "session" => lua.create_userdata(SessionRef(services.session.clone()))?,
                        "spectrum" => lua.create_userdata(SpectrumRef(services.spectrum.clone()))?,
                        "brightness" => lua.create_userdata(BrightnessRef(services.brightness.clone()))?,
                        "drives" => lua.create_userdata(DrivesRef(services.drives.clone()))?,
                        "processes" => lua.create_userdata(ProcessesRef(services.processes.clone()))?,
                        "shares" => lua.create_userdata(SharesRef(services.shares.clone()))?,
                        "accounts" => lua.create_userdata(AccountsRef(services.accounts.clone()))?,
                        "portal" => lua.create_userdata(PortalRef(services.portal.clone()))?,
                        "localsend" => lua.create_userdata(LocalSendRef(services.localsend.clone()))?,
                        "typing" => {
                            services.typing.reset();
                            lua.create_userdata(TypingRef(services.typing.clone()))?
                        }
                        "gamepad" => {
                            services.gamepad.reset();
                            lua.create_userdata(GamepadRef(services.gamepad.clone(), module_owner.clone()))?
                        }
                        "mime" => lua.create_userdata(mime::MimeRef(services.apps.clone()))?,
                        // Made once for all loads: a reload stops no job.
                        "files" => lua.create_userdata(files::FilesRef(jobs.get(&host)?))?,
                        "trash" => {
                            let files = jobs.get(&host)?;
                            lua.create_userdata(files::TrashRef(owned_by(module_owner.get(), || files::Trash::new(&host, files))?))?
                        }
                        "thumbnails" => lua.create_userdata(thumbnails::ThumbnailsRef(thumbnails::Thumbnails::new(&host, module_owner.get())?))?,
                        _ => lua.create_userdata(VitalsRef(services.vitals.clone()))?,
                    };
                    LuaValue::UserData(data)
                }
                kit if kit == "@genoma/kit"
                    || kit.starts_with("@genoma/kit/")
                    || kit == "@genoma/async"
                    || kit == "@genoma/theme" =>
                {
                    // @genoma/async and @genoma/theme ship with the kit,
                    // modules of their own (the kit's look is kit/theme;
                    // a shell's own themes are kit/themes).
                    let part = match kit {
                        "@genoma/async" => "async",
                        "@genoma/theme" => "themes",
                        _ => kit.strip_prefix("@genoma/kit/").unwrap_or("init"),
                    };
                    let source = kit_source(part).ok_or_else(|| err(format!("no module {kit}")))?;
                    owned_by(module_owner.get(), || lua.load(&source).set_name(kit).eval())?
                }
                other if other.starts_with("@genoma") => return Err(err(format!("no module {other}"))),
                other if other.starts_with('@') => {
                    let path = find_module(&dir, other).map_err(err)?;
                    let source = std::fs::read_to_string(&path).map_err(|e| err(format!("{}: {e}", path.display())))?;
                    owned_by(module_owner.get(), || lua.load(&source).set_name(format!("@{}", path.display())).eval())?
                }
                relative => {
                    if relative.contains("..") {
                        return Err(err(format!("{relative}: modules live inside the interface directory")));
                    }
                    let path = dir.join(format!("{relative}.luau"));
                    let source = std::fs::read_to_string(&path)
                        .map_err(|e| err(format!("{}: {e}", path.display())))?;
                    owned_by(module_owner.get(), || lua.load(&source).set_name(format!("@{}", path.display())).eval())?
                }
            };
            cache.set(name.as_str(), value.clone())?;
            Ok(value)
        })?;
        lua.globals().set("require", require)?;
        // print goes to the log, under the interface's name, rather than to
        // a stdout nobody reads.
        let print = lua.create_function(|lua, args: mlua::MultiValue| {
            let tostring: Function = lua.globals().get("tostring")?;
            let mut parts = Vec::with_capacity(args.len());
            for v in args {
                parts.push(tostring.call::<String>(v)?);
            }
            log::info!(target: "luau", "{}", parts.join("\t"));
            Ok(())
        })?;
        lua.globals().set("print", print)?;
        lua.sandbox(true)?;
        Ok(())
    }
}

/// Where shared modules are looked for, in order: the interface's own
/// `modules/` (what `genoma module` installs, pinned in `modules.json`),
/// then the user's and the system's `genoma/modules` under the XDG data
/// folders.
pub fn module_roots(dir: &Path) -> Vec<PathBuf> {
    let mut roots = vec![dir.join("modules")];
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".local/share"));
    roots.push(data_home.join("genoma/modules"));
    let data_dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    roots.extend(data_dirs.split(':').map(PathBuf::from).filter(|p| p.is_absolute()).map(|p| p.join("genoma/modules")));
    roots
}

/// A shared module's file: `@name` is `name/init.luau`, `@name/part` is
/// `name/part.luau` or `name/part/init.luau`, in the first root that has
/// the module. A module requires its own parts the same way, by its name.
pub fn find_module(dir: &Path, required: &str) -> Result<PathBuf, String> {
    let name = required.strip_prefix('@').unwrap_or(required);
    let (package, part) = name.split_once('/').map_or((name, None), |(p, rest)| (p, Some(rest)));
    let plain = |s: &str| !s.is_empty() && s.split('/').all(|c| !c.is_empty() && c != "." && c != "..");
    if !plain(package) || package.contains('/') || part.is_some_and(|p| !plain(p)) {
        return Err(format!("{required}: not a module name"));
    }
    for root in module_roots(dir) {
        let base = root.join(package);
        if !base.is_dir() {
            continue;
        }
        let candidates = match part {
            None => vec![base.join("init.luau")],
            Some(p) => vec![base.join(format!("{p}.luau")), base.join(p).join("init.luau")],
        };
        // The first root with the module is the one used, whole: parts of
        // one version are never mixed with another's.
        return candidates.into_iter().find(|c| c.is_file()).ok_or_else(|| format!("no module {required} in {}", base.display()));
    }
    Err(format!("no module {required}"))
}

/// Genoma's Luau API as types: what `genoma types` prints after the nodes'
/// and `genoma reference` documents.
pub const API: &str = include_str!("../api.luau");

/// Each `require("@genoma/<name>")` service and the type it has in [`API`].
pub const SERVICES: &[(&str, &str)] = &[
    ("clock", "Clock"),
    ("niri", "Niri"),
    ("compositor", "Compositor"),
    ("vitals", "Vitals"),
    ("power", "Power"),
    ("network", "Network"),
    ("media", "Media"),
    ("audio", "Audio"),
    ("bluetooth", "Bluetooth"),
    ("toplevels", "Toplevels"),
    ("displays", "Displays"),
    ("gamma", "Gamma"),
    ("capture", "Capture"),
    ("idle", "Idle"),
    ("lock", "Lock"),
    ("tray", "Tray"),
    ("polkit", "Polkit"),
    ("notifications", "Notifications"),
    ("clipboard", "Clipboard"),
    ("apps", "Apps"),
    ("session", "Session"),
    ("spectrum", "Spectrum"),
    ("brightness", "Brightness"),
    ("drives", "Drives"),
    ("processes", "Processes"),
    ("shares", "Shares"),
    ("accounts", "Accounts"),
    ("portal", "Portal"),
    ("localsend", "LocalSend"),
    ("gamepad", "Gamepad"),
    ("typing", "Typing"),
    ("mime", "Mime"),
    ("thumbnails", "Thumbnails"),
    ("files", "Files"),
    ("trash", "Trash"),
];

/// The kit's modules by name, as built in.
/// A Luau file compiled, not run: a syntax mistake and its line
/// (`genoma check`). Types are luau-analyze's business (`genoma types`).
pub fn check_luau(name: &str, source: &str) -> Result<(), String> {
    let lua = Lua::new();
    lua.load(source).set_name(format!("={name}")).into_function().map(|_| ()).map_err(|e| {
        let message = match e {
            mlua::Error::SyntaxError { message, .. } => message,
            other => other.to_string(),
        };
        // "name:3: …" as "line 3: …", as a shader's mistake is told.
        match message.strip_prefix(&format!("{name}:")).and_then(|rest| rest.split_once(": ")) {
            Some((line, what)) if line.chars().all(|c| c.is_ascii_digit()) => format!("line {line}: {what}"),
            _ => message,
        }
    })
}

pub fn kit_modules() -> &'static [(&'static str, &'static str)] {
    KIT
}

/// The component kit's modules, built in. `GENOMA_KIT_DIR` reads them from
/// a directory instead, for working on the kit itself: read at each load,
/// so saving the interface's own files brings an edit of the kit in.
const KIT: &[(&str, &str)] = &[
    ("init", include_str!("../../../kit/init.luau")),
    ("theme", include_str!("../../../kit/theme.luau")),
    ("button", include_str!("../../../kit/button.luau")),
    ("toggle", include_str!("../../../kit/toggle.luau")),
    ("slider", include_str!("../../../kit/slider.luau")),
    ("progress", include_str!("../../../kit/progress.luau")),
    ("menu", include_str!("../../../kit/menu.luau")),
    ("dropdown", include_str!("../../../kit/dropdown.luau")),
    ("tooltip", include_str!("../../../kit/tooltip.luau")),
    ("list", include_str!("../../../kit/list.luau")),
    ("dialog", include_str!("../../../kit/dialog.luau")),
    ("tabs", include_str!("../../../kit/tabs.luau")),
    ("effects", include_str!("../../../kit/effects.luau")),
    ("field", include_str!("../../../kit/field.luau")),
    ("titlebar", include_str!("../../../kit/titlebar.luau")),
    ("async", include_str!("../../../kit/async.luau")),
    ("chart", include_str!("../../../kit/chart.luau")),
    ("themes", include_str!("../../../kit/themes.luau")),
    ("gestures", include_str!("../../../kit/gestures.luau")),
    ("tree", include_str!("../../../kit/tree.luau")),
    ("calendar", include_str!("../../../kit/calendar.luau")),
    ("color_picker", include_str!("../../../kit/color_picker.luau")),
    ("file_picker", include_str!("../../../kit/file_picker.luau")),
    ("record", include_str!("../../../kit/record.luau")),
];

fn kit_source(part: &str) -> Option<String> {
    let (_, built_in) = KIT.iter().find(|(name, _)| *name == part)?;
    if let Some(dir) = std::env::var_os("GENOMA_KIT_DIR") {
        let path = Path::new(&dir).join(format!("{part}.luau"));
        match std::fs::read_to_string(&path) {
            Ok(source) => return Some(source),
            Err(e) => log::warn!("{}: {e}; the built-in kit's", path.display()),
        }
    }
    Some((*built_in).to_owned())
}

/// One entry of `g.timing`: a duration and a curve, or a spring.
fn timing_entry(name: &str, entry: &Table) -> mlua::Result<Timing> {
    let spring = match entry.get::<Option<Table>>("spring")? {
        Some(t) => Some(genoma_core::timing::Spring {
            stiffness: t.get::<Option<f64>>("stiffness")?.unwrap_or(300.0),
            damping: t.get::<Option<f64>>("damping")?.unwrap_or(26.0),
            mass: t.get::<Option<f64>>("mass")?.unwrap_or(1.0),
        }),
        None => None,
    };
    let duration: f64 = match spring {
        Some(_) => entry.get::<Option<f64>>("duration")?.unwrap_or(0.0),
        None => entry.get("duration")?,
    };
    let curve = match entry.get::<Option<Vec<f64>>>("curve")? {
        Some(c) if c.len() == 4 => Curve { x1: c[0], y1: c[1], x2: c[2], y2: c[3] },
        Some(_) => return Err(err(format!("timing {name}: a curve is four numbers"))),
        None => Curve::LINEAR,
    };
    let delay: f64 = entry.get::<Option<f64>>("delay")?.unwrap_or(0.0);
    Ok(Timing { duration, curve, delay, spring })
}

/// The popups written inside a tree, taken out to be surfaces of their own
/// beside the others: a menu declared in the button that opens it. One
/// without an `anchor` is anchored to the node it was written in, which is
/// given an id if it has none. Only the tree as written is searched; a
/// popup in a row of `g.each` or in a function of the output is refused at
/// mount.
fn hoist_popups(surfaces: Vec<Table>) -> mlua::Result<Vec<Table>> {
    fn is_popup(t: &Table) -> bool {
        t.raw_get::<Option<bool>>("__popup").ok().flatten() == Some(true)
    }
    fn walk(node: &Table, found: &mut Vec<Table>, made: &mut usize) -> mlua::Result<()> {
        let children: Vec<LuaValue> = node.sequence_values::<LuaValue>().collect::<mlua::Result<_>>()?;
        if !children.iter().any(|c| matches!(c, LuaValue::Table(t) if is_popup(t))) {
            for child in &children {
                if let LuaValue::Table(t) = child {
                    walk(t, found, made)?;
                }
            }
            return Ok(());
        }
        let mut kept = Vec::with_capacity(children.len());
        for child in children {
            match child {
                LuaValue::Table(t) if is_popup(&t) => {
                    if matches!(t.raw_get::<LuaValue>("anchor")?, LuaValue::Nil) {
                        let id = match node.raw_get::<LuaValue>("id")? {
                            LuaValue::String(id) => id.to_string_lossy(),
                            _ => {
                                *made += 1;
                                let id = format!("__popup_anchor_{made}");
                                node.raw_set("id", id.as_str())?;
                                id
                            }
                        };
                        t.raw_set("anchor", id)?;
                    }
                    found.push(t);
                }
                other => kept.push(other),
            }
        }
        let len = node.raw_len();
        for i in 1..=len {
            node.raw_set(i, kept.get(i - 1).cloned().unwrap_or(LuaValue::Nil))?;
        }
        for child in &kept {
            if let LuaValue::Table(t) = child {
                walk(t, found, made)?;
            }
        }
        Ok(())
    }
    let mut out = Vec::with_capacity(surfaces.len());
    let mut made = 0;
    let mut queue: std::collections::VecDeque<Table> = surfaces.into();
    while let Some(surface) = queue.pop_front() {
        let mut found = Vec::new();
        // The surface's own content, and below it; a popup's content may
        // hold popups of its own (a submenu).
        if let LuaValue::Table(content) = surface.raw_get::<LuaValue>(1)? {
            if is_popup(&content) {
                return Err(err("a surface's content is a node, not a g.popup"));
            }
            walk(&content, &mut found, &mut made)?;
        }
        out.push(surface);
        queue.extend(found);
    }
    Ok(out)
}

fn surface_spec(t: &Table) -> mlua::Result<SurfaceSpec> {
    // A popup's anchor is a node, read by popup_spec.
    let is_popup = t.get::<Option<bool>>("__popup")? == Some(true);
    let is_window = t.get::<Option<bool>>("__window")? == Some(true) || t.get::<Option<bool>>("__picture")? == Some(true);
    let anchor = match t.get::<LuaValue>("anchor")? {
        _ if is_popup || is_window => Vec::new(),
        LuaValue::String(s) => vec![s.to_string_lossy()],
        LuaValue::Table(list) => list.sequence_values::<String>().collect::<mlua::Result<_>>()?,
        LuaValue::Nil => vec!["top".into()],
        _ => return Err(err("anchor is an edge or a list of edges")),
    };
    let mut margin = [0; 4];
    if let Some(m) = t.get::<Option<Table>>("margin")? {
        for (i, side) in ["top", "right", "bottom", "left"].iter().enumerate() {
            margin[i] = m.get::<Option<i32>>(*side)?.unwrap_or(0);
        }
    }
    Ok(SurfaceSpec {
        anchor,
        margin,
        layer: t.get::<Option<String>>("layer")?.unwrap_or_else(|| "top".into()),
        output: t.get("output")?,
        reserve: match t.get::<LuaValue>("reserve")? {
            LuaValue::Boolean(b) => b,
            LuaValue::Integer(n) => n > 0,
            LuaValue::Number(n) => n > 0.0,
            _ => false,
        },
        reserve_strip: match t.get::<LuaValue>("reserve")? {
            LuaValue::Integer(n) => Some(n as i32),
            LuaValue::Number(n) => Some(n.round() as i32),
            _ => None,
        },
        full: t.get::<Option<bool>>("full")?.unwrap_or(false),
        above_zones: t.get::<Option<bool>>("above_zones")?.unwrap_or(false),
        namespace: t.get::<Option<String>>("namespace")?.unwrap_or_else(|| "genoma".into()),
        all_outputs: matches!(t.get::<LuaValue>("outputs")?, LuaValue::String(ref s) if s.to_string_lossy() == "all"),
        outputs: match t.get::<LuaValue>("outputs")? {
            LuaValue::Table(list) => Some(list.sequence_values::<String>().collect::<mlua::Result<_>>()?),
            _ => None,
        },
        popup: popup_spec(t)?,
        window: window_spec(t)?,
        picture: match t.get::<Option<bool>>("__picture")? {
            Some(true) => {
                let at = |k: &str| -> mlua::Result<i32> { Ok(t.get::<Option<f64>>(k)?.unwrap_or(12.0).round() as i32) };
                Some((at("x")?, at("y")?))
            }
            _ => None,
        },
        keyboard: match t.get::<Option<String>>("keyboard")?.as_deref() {
            None | Some("none") => "none".into(),
            Some(k @ ("on_demand" | "exclusive")) => k.into(),
            Some(other) => return Err(err(format!("keyboard: no mode {other} (none, on_demand, exclusive)"))),
        },
    })
}

/// A parent as a window names it: the xdg-foreign handle of
/// `wayland:<handle>` or a bare one; `x11:` handles name an X11 window,
/// which a Wayland client cannot be placed over, and empty names none.
fn parent_handle(p: &str) -> Option<String> {
    let handle = p.strip_prefix("wayland:").unwrap_or(p);
    (!handle.is_empty() && !p.starts_with("x11:")).then(|| handle.to_owned())
}

fn window_spec(t: &Table) -> mlua::Result<Option<WindowSpec>> {
    if t.get::<Option<bool>>("__window")? != Some(true) {
        return Ok(None);
    }
    let pair = |key: &str| -> mlua::Result<Option<(u32, u32)>> {
        match t.get::<LuaValue>(key)? {
            LuaValue::Nil => Ok(None),
            LuaValue::Table(p) => {
                let w = p.get::<f64>(1).map_err(|_| err(format!("g.window {key}: {{ width, height }}")))?;
                let h = p.get::<f64>(2).map_err(|_| err(format!("g.window {key}: {{ width, height }}")))?;
                Ok(Some((w.round().max(1.0) as u32, h.round().max(1.0) as u32)))
            }
            _ => Err(err(format!("g.window {key}: {{ width, height }}"))),
        }
    };
    let side = |key: &str, default: f64| -> mlua::Result<u32> {
        Ok(t.get::<Option<f64>>(key)?.unwrap_or(default).round().max(1.0) as u32)
    };
    Ok(Some(WindowSpec {
        title: match t.get::<LuaValue>("title")? {
            LuaValue::String(s) => Some(s.to_string_lossy()),
            LuaValue::Nil | LuaValue::Function(_) => None,
            _ => return Err(err("g.window title: a string, or a function giving one")),
        },
        app_id: t.get::<Option<String>>("app_id")?.unwrap_or_else(|| "genoma".into()),
        size: (side("width", 640.0)?, side("height", 480.0)?),
        min: pair("min")?,
        max: pair("max")?,
        closes_itself: !matches!(t.get::<LuaValue>("on_close")?, LuaValue::Function(_)),
        // `x11:` handles name an X11 window, which a Wayland client cannot
        // be placed over; empty names none.
        // A function is read each time the window opens (its wish).
        parent: match t.get::<LuaValue>("parent")? {
            LuaValue::String(p) => parent_handle(&p.to_str()?),
            _ => None,
        },
        dialog: t.get::<Option<bool>>("dialog")?.unwrap_or(false),
        modal: t.get::<Option<bool>>("modal")?.unwrap_or(false),
    }))
}

fn popup_spec(t: &Table) -> mlua::Result<Option<PopupSpec>> {
    if t.get::<Option<bool>>("__popup")? != Some(true) {
        return Ok(None);
    }
    let anchor = match t.get::<LuaValue>("anchor")? {
        LuaValue::String(s) => Some(s.to_string_lossy()),
        LuaValue::Function(_) => None,
        _ => return Err(err("g.popup needs an anchor: the id of the node it opens from, or a function giving it")),
    };
    let side = t.get::<Option<String>>("side")?.unwrap_or_else(|| "bottom".into());
    if !matches!(side.as_str(), "bottom" | "top" | "left" | "right") {
        return Err(err(format!("g.popup side: no side {side} (bottom, top, left, right)")));
    }
    let align = t.get::<Option<String>>("align")?.unwrap_or_else(|| "center".into());
    if !matches!(align.as_str(), "start" | "center" | "end") {
        return Err(err(format!("g.popup align: no alignment {align} (start, center, end)")));
    }
    Ok(Some(PopupSpec {
        anchor,
        side,
        align,
        gap: t.get::<Option<f64>>("gap")?.map_or(0, |g| g.round() as i32),
        grab: t.get::<Option<bool>>("grab")?.unwrap_or(true),
    }))
}

fn kind_of(t: &Table) -> mlua::Result<Kind> {
    if t.get::<Option<bool>>("__popup")? == Some(true) {
        return Err(err(
            "a g.popup inside a g.each row or a function of the output: write it in the tree a surface returns, or beside the surfaces",
        ));
    }
    if t.get::<Option<bool>>("__window")? == Some(true) {
        return Err(err("a g.window inside a tree: a window is a surface, returned beside the others"));
    }
    Ok(match t.get::<String>("__kind").map_err(|_| err("a child that is not a node"))?.as_str() {
        // A keyed list is a box whose children are its rows.
        "box" | "each" | "list" => Kind::Box,
        "path" => Kind::Path,
        "capsule" => Kind::Capsule,
        "text" => Kind::Text,
        "icon" => Kind::Icon,
        "image" => Kind::Image,
        "thread" => Kind::Thread,
        "emitter" => Kind::Emitter,
        "shader" => Kind::Shader,
        "field" => Kind::Field,
        "terminal_view" => Kind::Grid,
        other => return Err(err(format!("unknown node {other}"))),
    })
}

fn role_of(name: Option<String>) -> mlua::Result<Role> {
    let Some(name) = name else { return Ok(Role::None) };
    Role::from_name(&name).ok_or_else(|| err(format!("unknown role {name}")))
}

fn color(text: &str) -> Option<[f32; 4]> {
    let hex = text.strip_prefix('#')?;
    let channel = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok().map(|v| v as f32 / 255.0);
    match hex.len() {
        6 => Some([channel(0)?, channel(2)?, channel(4)?, 1.0]),
        8 => Some([channel(0)?, channel(2)?, channel(4)?, channel(6)?]),
        _ => None,
    }
}

/// A Luau value as the property wants it, by the type the schema gives it.
fn convert(prop: Prop, v: &LuaValue) -> Result<Value, String> {
    let info = prop.info();
    let wrong = |what: &str| format!("{} wants {what}", info.name);
    match info.ty {
        Ty::Number => match v {
            LuaValue::Integer(i) => Ok(Value::Number(*i as f32)),
            LuaValue::Number(n) => Ok(Value::Number(*n as f32)),
            _ => Err(wrong("a number")),
        },
        Ty::Color => match v {
            LuaValue::String(s) => color(&s.to_string_lossy())
                .map(Value::Color)
                .ok_or_else(|| wrong("a colour, \"#rrggbb\" or \"#rrggbbaa\"")),
            _ => Err(wrong("a colour string")),
        },
        Ty::Bool => match v {
            LuaValue::Boolean(b) => Ok(Value::Bool(*b)),
            LuaValue::Nil => Ok(Value::Bool(false)),
            _ => Err(wrong("a boolean")),
        },
        Ty::Text => match v {
            LuaValue::String(s) => Ok(Value::Text(s.to_string_lossy())),
            LuaValue::Integer(i) => Ok(Value::Text(i.to_string())),
            LuaValue::Number(n) => Ok(Value::Text(n.to_string())),
            LuaValue::Nil => Ok(Value::Text(String::new())),
            _ => Err(wrong("a string")),
        },
        Ty::Numbers => match v {
            LuaValue::Table(t) => t
                .sequence_values::<f64>()
                .map(|n| n.map(|n| n as f32))
                .collect::<mlua::Result<Vec<f32>>>()
                .map(Value::Numbers)
                .map_err(|_| wrong("a list of numbers")),
            LuaValue::Nil => Ok(Value::Numbers(Vec::new())),
            // One number is a list of one (`slice = 16`).
            LuaValue::Integer(n) => Ok(Value::Numbers(vec![*n as f32])),
            LuaValue::Number(n) => Ok(Value::Numbers(vec![*n as f32])),
            _ => Err(wrong("a number or a list of numbers")),
        },
        Ty::Stops => match v {
            LuaValue::Table(t) => {
                let mut stops = Vec::new();
                for stop in t.sequence_values::<Table>() {
                    let s = stop.map_err(|_| wrong("a list of { position, colour }"))?;
                    let at: f64 = s.get(1).map_err(|_| wrong("a stop's position, a number"))?;
                    let c: String = s.get(2).map_err(|_| wrong("a stop's colour, \"#rrggbb\""))?;
                    let c = color(&c).ok_or_else(|| wrong("a stop's colour, \"#rrggbb\""))?;
                    stops.push((at as f32, c));
                }
                Ok(Value::Stops(stops))
            }
            LuaValue::Nil => Ok(Value::Stops(Vec::new())),
            _ => Err(wrong("a list of { position, colour }")),
        },
        Ty::Runs => match v {
            LuaValue::Table(t) => {
                let mut runs = Vec::new();
                for run in t.sequence_values::<Table>() {
                    let r = run.map_err(|_| wrong("a list of runs"))?;
                    let get = |k: &str| r.get::<LuaValue>(k).map_err(|_| wrong("a list of runs"));
                    let number = |k: &str| -> Result<Option<f64>, String> {
                        Ok(match get(k)? {
                            LuaValue::Integer(i) => Some(i as f64),
                            LuaValue::Number(n) => Some(n),
                            _ => None,
                        })
                    };
                    let (Some(from), Some(to)) = (number("from")?, number("to")?) else {
                        return Err(wrong("runs with `from` and `to`"));
                    };
                    runs.push(genoma_scene::TextRun {
                        from: from.max(0.0) as usize,
                        to: to.max(0.0) as usize,
                        weight: number("weight")?.map(|w| w as u16),
                        italic: match get("italic")? {
                            LuaValue::Boolean(b) => Some(b),
                            _ => None,
                        },
                        font: match get("font")? {
                            LuaValue::String(s) => Some(s.to_string_lossy()),
                            _ => None,
                        },
                        size: number("size")?.map(|s| s as f32),
                        color: match get("color")? {
                            LuaValue::String(s) => Some(color(&s.to_string_lossy()).ok_or_else(|| wrong("a run colour, \"#rrggbb\""))?),
                            _ => None,
                        },
                        strike: matches!(get("strike")?, LuaValue::Boolean(true)),
                    });
                }
                Ok(Value::Runs(runs))
            }
            LuaValue::Nil => Ok(Value::Runs(Vec::new())),
            _ => Err(wrong("a list of runs")),
        },
        Ty::Choice(options) => match v {
            LuaValue::String(s) if options.contains(&s.to_string_lossy().as_str()) => {
                Ok(Value::Text(s.to_string_lossy()))
            }
            _ => Err(wrong(&format!("one of {}", options.join(", ")))),
        },
    }
}

/// Creates the node `t` describes under `parent`, with its bindings.
/// One target's tree: its surface's content (a node, or a function of the
/// output and its size) mounted under a holder of its own, not yet in the
/// scene's root.
#[allow(clippy::too_many_arguments)]
fn build_tree(
    content: &LuaValue,
    output: &Option<String>,
    size: &Option<(u32, u32)>,
    fluid: Option<Signal<(f64, f64)>>,
    stretch: bool,
    scene: &Rc<RefCell<Scene>>,
    handlers: &Handlers,
    index: usize,
) -> mlua::Result<genoma_scene::NodeId> {
    let tree: Table = match content {
        // f(output, { width, height }), the size when the compositor has
        // said it. A fluid surface's size is read through, so a binding that
        // read it follows a new area instead of the tree being built again.
        LuaValue::Function(f) => {
            let lua = f.weak_lua().upgrade();
            let info = match (size, fluid) {
                (Some(_), Some(signal)) => {
                    let t = lua.create_table()?;
                    let meta = lua.create_table()?;
                    meta.set(
                        "__index",
                        lua.create_function(move |_, (_, key): (LuaValue, String)| {
                            let (w, h) = signal.try_get().unwrap_or((0.0, 0.0));
                            Ok(match key.as_str() {
                                "width" => LuaValue::Number(w),
                                "height" => LuaValue::Number(h),
                                _ => LuaValue::Nil,
                            })
                        })?,
                    )?;
                    t.set_metatable(Some(meta))?;
                    LuaValue::Table(t)
                }
                (Some((w, h)), None) => {
                    let t = lua.create_table()?;
                    t.set("width", *w)?;
                    t.set("height", *h)?;
                    LuaValue::Table(t)
                }
                (None, _) => LuaValue::Nil,
            };
            f.call((output.clone(), info))?
        }
        LuaValue::Table(t) => t.clone(),
        _ => return Err(err("g.surface holds one node, or a function returning one")),
    };
    let holder = scene.borrow_mut().create(Kind::Box, Role::Group);
    // The holder takes the surface's whole span, so content that grows (a
    // membrane's row) can reach the far edge.
    let _ = scene.borrow_mut().set(holder, Prop::Grow, Value::Number(1.0), None);
    // A window's content fills it, across and down: the holder is a column
    // that stretches it, and a content that grows takes the height.
    if stretch {
        let mut s = scene.borrow_mut();
        let _ = s.set(holder, Prop::Direction, Value::Text("column".into()), None);
        let _ = s.set(holder, Prop::Align, Value::Text("stretch".into()), None);
    }
    mount(scene, handlers, index, &tree, holder)?;
    Ok(holder)
}

fn mount(
    scene: &Rc<RefCell<Scene>>,
    handlers: &Handlers,
    target: usize,
    t: &Table,
    parent: genoma_scene::NodeId,
) -> mlua::Result<genoma_scene::NodeId> {
    let kind = kind_of(t)?;
    let made_as = t.get::<Option<String>>("__kind")?;
    let each = made_as.as_deref() == Some("each");
    let list = made_as.as_deref() == Some("list");
    let role = role_of(t.get("role")?)?;
    let node = scene.borrow_mut().create(kind, role);
    // Only a string names a node for the runtime; an interface may keep
    // other ids of its own there.
    if let LuaValue::String(id) = t.get::<LuaValue>("id")? {
        scene.borrow_mut().set_id(node, Some(id.to_string_lossy()));
    }
    scene.borrow_mut().append(parent, node);
    if list {
        for taken in ["on_wheel", "on_fling"] {
            if t.contains_key(taken)? {
                return Err(err(format!("g.list scrolls by itself: {taken} is its own")));
            }
        }
        // A column of rows as wide as the list, inside it; what the
        // interface sets says otherwise.
        let mut scene = scene.borrow_mut();
        let _ = scene.set(node, Prop::Direction, Value::Text("column".into()), None);
        let _ = scene.set(node, Prop::Align, Value::Text("stretch".into()), None);
        let _ = scene.set(node, Prop::Clip, Value::Bool(true), None);
    }

    // transition = { fill = "theme" }: names from the timing set, never
    // numbers. Checked here, at load, not when the value first moves.
    let mut transitions: HashMap<Prop, TimingName> = HashMap::new();
    if let Some(table) = t.get::<Option<Table>>("transition")? {
        for pair in table.pairs::<String, LuaValue>() {
            let (key, value) = pair?;
            let prop = Prop::from_name(&key).ok_or_else(|| err(format!("transition: no property {key}")))?;
            let name = match value {
                LuaValue::String(s) => {
                    let name = s.to_string_lossy();
                    if timing::get(&name).is_none() {
                        return Err(err(format!("transition.{key}: no timing named {name}")));
                    }
                    TimingName::Fixed(name)
                }
                // A function chooses the entry when the value changes: an
                // opening and a closing move on different curves.
                LuaValue::Function(f) => TimingName::Chosen(f),
                _ => {
                    return Err(err(format!(
                        "transition.{key}: durations come from the timing set; name an entry"
                    )));
                }
            };
            transitions.insert(prop, name);
        }
    }

    // scroll = "y": Genoma scrolls it (scroll.rs); its on_scroll is the
    // scroller's, not a handler of the node's.
    let scrolls = !list && t.contains_key("scroll")?;
    // Said first: how a field takes the text it is given depends on it.
    let pages = kind == Kind::Field && t.contains_key("multiline")?;
    if pages {
        let value = t.get::<LuaValue>("multiline")?;
        if value.is_function() {
            return Err(err("multiline is true or false for a field's whole life, not bound"));
        }
        scene.borrow_mut().set(node, Prop::Multiline, convert(Prop::Multiline, &value).map_err(err)?, None).map_err(|e| err(e.0))?;
    }
    for pair in t.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        let LuaValue::String(key) = key else { continue };
        let key = key.to_string_lossy();
        if matches!(key.as_str(), "__kind" | "role" | "id" | "transition") || (pages && key == "multiline") {
            continue;
        }
        // A terminal view's terminal: drawn from it, again as it changes.
        if kind == Kind::Grid && key == "terminal" {
            terminal::attach(scene.clone(), node, &value)?;
            continue;
        }
        if (each || list) && matches!(key.as_str(), "items" | "key" | "row") {
            continue;
        }
        if list && matches!(key.as_str(), "count" | "item" | "row_height" | "reveal" | "reveal_margin" | "on_scroll") {
            continue;
        }
        if scrolls && key == "on_scroll" {
            continue;
        }
        if let Some(&name) = HANDLERS.iter().find(|h| **h == key) {
            let LuaValue::Function(f) = value else {
                return Err(err(format!("{key} wants a function")));
            };
            handlers.borrow_mut().entry((target, node)).or_default().insert(name, f);
            if name == "on_drop" {
                scene.borrow_mut().set_drop_target(node, true);
            }
            if name == "on_size" {
                scene.borrow_mut().watch_size(node);
            } else if name == "on_focus" && kind == Kind::Field {
                scene.borrow_mut().set_takes_focus(node);
            } else if matches!(name, "on_caret" | "on_scroll") {
                if kind != Kind::Field {
                    return Err(err(format!("{name} is a field's{}", if name == "on_scroll" { ", or a scroll node's" } else { "" })));
                }
                scene.borrow_mut().watch_field(node);
            } else if !matches!(name, "on_outside" | "on_key" | "on_key_up" | "on_ready" | "on_focus" | "on_focus_within") {
                scene.borrow_mut().set_interactive(node, true);
            }
            continue;
        }
        let prop = Prop::from_name(&key).ok_or_else(|| err(format!("{kind:?} has no property {key}")))?;
        let timing_name = transitions.get(&prop).cloned();
        match value {
            LuaValue::Function(f) => bind(scene.clone(), node, prop, f, timing_name),
            v => {
                let value = convert(prop, &v).map_err(err)?;
                scene.borrow_mut().set(node, prop, value, None).map_err(|e| err(e.0))?;
            }
        }
    }

    if scrolls {
        let on_scroll: Option<Function> = t.get("on_scroll")?;
        scroll::attach(&t.weak_lua().upgrade(), scene.clone(), handlers.clone(), target, node, on_scroll)?;
    }
    if pages && scene.borrow().scroll_info(node).is_some() {
        scroll::attach(&t.weak_lua().upgrade(), scene.clone(), handlers.clone(), target, node, None)?;
    }
    if each {
        if t.raw_len() > 0 {
            return Err(err("g.each draws its children from row, and holds none of its own"));
        }
        let want = |name: &str| -> mlua::Result<Function> {
            t.get::<Option<Function>>(name)?.ok_or_else(|| err(format!("g.each needs {name}, a function")))
        };
        list::each(scene.clone(), handlers.clone(), target, node, want("items")?, want("key")?, want("row")?);
        return Ok(node);
    }
    if list {
        if t.raw_len() > 0 {
            return Err(err("g.list draws its children from row, and holds none of its own"));
        }
        list::list(scene.clone(), handlers.clone(), target, node, t)?;
        return Ok(node);
    }
    for child in t.sequence_values::<Table>() {
        mount(scene, handlers, target, &child?, node)?;
    }
    Ok(node)
}

/// A property that follows a function: an effect that calls it and sets the
/// result, again whenever something it read changes.
/// A transition's timing: an entry's name, or a function that names one.
#[derive(Clone)]
enum TimingName {
    Fixed(String),
    Chosen(Function),
}

impl TimingName {
    fn resolve(&self) -> Option<Timing> {
        match self {
            TimingName::Fixed(name) => timing::get(name),
            TimingName::Chosen(f) => {
                let name = genoma_core::reactive::untracked(|| f.call::<String>(()));
                match name {
                    Ok(name) => timing::get(&name).or_else(|| {
                        log::error!("transition: no timing named {name}");
                        None
                    }),
                    Err(e) => {
                        log::error!("transition: {e}");
                        None
                    }
                }
            }
        }
    }
}

thread_local! {
    /// The timing colours cross over while a `g.crossing` is under way.
    static CROSSING: RefCell<Option<Timing>> = const { RefCell::new(None) };
}

fn bind(scene: Rc<RefCell<Scene>>, node: genoma_scene::NodeId, prop: Prop, f: Function, timing_name: Option<TimingName>) {
    Effect::new(move || {
        let value = match profile::timed("bind", &f, || f.call::<LuaValue>(())) {
            Ok(v) => v,
            Err(e) => {
                log::error!("binding {prop:?}: {e}");
                return;
            }
        };
        // Nothing said any more (a branch that became a leaf).
        if value.is_nil() && prop.is_told() {
            scene.borrow_mut().unsay(node, prop);
            return;
        }
        match convert(prop, &value) {
            Ok(value) => {
                // A colour set while a crossing is under way crosses over
                // its timing even where the node names one of its own (a
                // control's hover fade): the desktop crosses together, not
                // the controls first and the rest after.
                let crossing = if prop.info().ty == Ty::Color { CROSSING.with(|c| c.borrow().clone()) } else { None };
                let timing = crossing.or_else(|| timing_name.as_ref().and_then(TimingName::resolve));
                if let Err(e) = scene.borrow_mut().set(node, prop, value, timing) {
                    log::error!("binding {prop:?}: {e}");
                }
            }
            Err(e) => log::error!("binding {prop:?}: {e}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(source: &str) -> mlua::Result<SurfaceSpec> {
        let lua = Lua::new();
        let t: Table = lua.load(source).eval()?;
        surface_spec(&t)
    }

    /// `source` mounted under a fresh scene's root, in a scope of its own.
    fn mounted(lua: &Lua, source: &str) -> mlua::Result<(Rc<RefCell<Scene>>, Handlers, genoma_scene::NodeId, Scope)> {
        let fonts = std::sync::Arc::new(std::sync::Mutex::new(genoma_render::cosmic_text::FontSystem::new_with_fonts(std::iter::empty())));
        let scene = Rc::new(RefCell::new(Scene::new(fonts)));
        let handlers: Handlers = Rc::default();
        let t: Table = lua.load(source).eval()?;
        let root = scene.borrow().root();
        let (scope, node) = Scope::new(|| mount(&scene, &handlers, 0, &t, root));
        Ok((scene, handlers, node?, scope))
    }

    #[test]
    fn an_old_name_answers_as_the_new_one() {
        let lua = Lua::new();
        let g = lua.create_table().unwrap();
        let f = lua.create_function(|_, (a, b): (i64, i64)| Ok((a + b, a * b))).unwrap();
        old_name(&lua, &g, "sum_and_product", "g.sum_and_product", "g.both", &f).unwrap();
        lua.globals().set("g", g).unwrap();
        assert_eq!(lua.load("return g.sum_and_product(3, 4)").eval::<(i64, i64)>().unwrap(), (7, 12));
        let ws = lua.create_table().unwrap();
        ws.set("index", 3).unwrap();
        old_idx(&lua, &ws).unwrap();
        lua.globals().set("ws", ws).unwrap();
        // A copy too, and nothing else is made up.
        assert_eq!(lua.load("local c = table.clone(ws) return ws.idx, c.idx, ws.other == nil").eval::<(i64, i64, bool)>().unwrap(), (3, 3, true));
    }

    #[test]
    fn shared_modules_are_found_by_name() {
        let dir = std::env::temp_dir().join(format!("genoma-test-modules-{}", std::process::id()));
        let module = dir.join("modules/widgets");
        std::fs::create_dir_all(module.join("dial")).unwrap();
        for f in ["init.luau", "button.luau", "dial/init.luau"] {
            std::fs::write(module.join(f), "return {}").unwrap();
        }
        assert_eq!(find_module(&dir, "@widgets"), Ok(module.join("init.luau")));
        assert_eq!(find_module(&dir, "@widgets/button"), Ok(module.join("button.luau")));
        assert_eq!(find_module(&dir, "@widgets/dial"), Ok(module.join("dial/init.luau")));
        assert!(find_module(&dir, "@widgets/none").unwrap_err().contains("in "), "the module found, the part not");
        for bad in ["@", "@../x", "@widgets/../../etc", "@widgets//button", "@/abs"] {
            assert!(find_module(&dir, bad).unwrap_err().contains("not a module name"), "{bad}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tree_that_fails_leaves_nothing_in_the_scene() {
        let lua = Lua::new();
        let (scene, handlers, node, scope) = mounted(&lua, "return { __kind = 'box', { __kind = 'box' } }").unwrap();
        let before = scene.borrow().node_count();
        let t: Table = lua.load("return { __kind = 'box', { __kind = 'box', { __kind = 'box' } }, { __kind = 'box', no_such_thing = 1 } }").eval().unwrap();
        scene.borrow_mut().trying();
        let holder = scene.borrow_mut().create(Kind::Box, Role::Group);
        let (failed, result) = Scope::new(|| mount(&scene, &handlers, 0, &t, holder));
        assert!(result.is_err());
        failed.dispose();
        assert!(scene.borrow().node_count() > before);
        scene.borrow_mut().tried(false);
        assert_eq!(scene.borrow().node_count(), before);
        assert!(scene.borrow().extent(node).is_some(), "the tree that stands is untouched");
        scope.dispose();
    }

    #[test]
    fn a_luau_mistake_is_told_at_its_line() {
        assert_eq!(check_luau("a.luau", "local x = 1\nreturn x").map_err(|e| e), Ok(()));
        let said = check_luau("a.luau", "local x = {\nreturn x\n").unwrap_err();
        assert!(said.starts_with("line 2: "), "{said}");
    }

    #[test]
    fn a_binding_follows_what_it_reads_until_its_scope_goes() {
        let lua = Lua::new();
        let level = genoma_core::reactive::Signal::new(10.0_f64);
        lua.globals().set("level", lua.create_function(move |_, ()| Ok(level.get())).unwrap()).unwrap();
        let (scene, handlers, node, scope) = mounted(
            &lua,
            r#"return { __kind = "box", width = function() return level() end, on_click = function() end,
                { __kind = "text", id = "label", text = function() return "at " .. level() end } }"#,
        )
        .unwrap();
        let width = || scene.borrow().value(node, Prop::Width);
        assert_eq!(width(), Some(Value::Number(10.0)));
        level.set(25.0);
        assert_eq!(width(), Some(Value::Number(25.0)));
        // Text reads back through the inspector.
        let label = scene.borrow().inspect().into_iter().find(|n| n.id.as_deref() == Some("label")).and_then(|n| n.text);
        assert_eq!(label.as_deref(), Some("at 25"), "Luau writes a whole number without its point");
        assert!(handlers.borrow().get(&(0, node)).is_some_and(|h| h.contains_key("on_click")));
        scope.dispose();
        level.set(40.0);
        assert_eq!(width(), Some(Value::Number(25.0)), "a disposed binding no longer follows");
    }

    #[test]
    fn a_wrong_value_is_refused_with_what_was_wanted() {
        let lua = Lua::new();
        let e = mounted(&lua, r##"return { __kind = "capsule", fill = "#335" }"##).err().expect("refused").to_string();
        assert!(e.contains("fill wants a colour"), "{e}");
        let e = mounted(&lua, r#"return { __kind = "box", direction = "diagonal" }"#).err().expect("refused").to_string();
        assert!(e.contains("diagonal") || e.contains("direction"), "{e}");
        let e = mounted(&lua, r#"return { __kind = "box", { 42 } }"#).err().expect("refused").to_string();
        assert!(e.contains("not a node"), "{e}");
    }

    #[test]
    fn a_popup_reads_its_anchor_as_a_node() {
        let s = spec(r#"return { __surface = true, __popup = true, anchor = "clock", side = "left", align = "end", gap = 6.4 }"#).unwrap();
        assert!(s.anchor.is_empty(), "no edges: the anchor is a node");
        assert_eq!(
            s.popup,
            Some(PopupSpec { anchor: Some("clock".into()), side: "left".into(), align: "end".into(), gap: 6, grab: true })
        );
        // A function gives the anchor at run time.
        let s = spec(r#"return { __surface = true, __popup = true, anchor = function() return "tray" end }"#).unwrap();
        let popup = s.popup.unwrap();
        assert_eq!((popup.anchor, popup.side.as_str(), popup.align.as_str()), (None, "bottom", "center"));
    }

    #[test]
    fn a_window_reads_its_size_and_whether_it_closes_itself() {
        let s = spec(r#"return { __surface = true, __window = true, title = "Settings", app_id = "x.settings", width = 720.4, height = 620, min = { 480, 360 } }"#).unwrap();
        assert!(s.anchor.is_empty(), "a window has no edges");
        assert_eq!(
            s.window,
            Some(WindowSpec {
                title: Some("Settings".into()),
                app_id: "x.settings".into(),
                size: (720, 620),
                min: Some((480, 360)),
                max: None,
                closes_itself: true,
                parent: None,
                dialog: false,
                modal: false,
            })
        );
        // A program's window named as its parent; an X11 one ignored.
        let s = spec(r#"return { __surface = true, __window = true, parent = "wayland:Ab12", dialog = true, modal = true }"#).unwrap();
        let w = s.window.unwrap();
        assert_eq!((w.parent.as_deref(), w.dialog, w.modal), (Some("Ab12"), true, true));
        let s = spec(r#"return { __surface = true, __window = true, parent = "x11:3a00004" }"#).unwrap();
        assert_eq!(s.window.unwrap().parent, None);
        // A parent function is a wish, read each time the window opens.
        let s = spec(r#"return { __surface = true, __window = true, parent = function() return "wayland:Cd34" end }"#).unwrap();
        assert_eq!(s.window.unwrap().parent, None);
        assert_eq!(parent_handle("wayland:Cd34").as_deref(), Some("Cd34"));
        assert_eq!(parent_handle("Cd34").as_deref(), Some("Cd34"));
        assert_eq!((parent_handle(""), parent_handle("x11:3a")), (None, None));
        // A title function comes as a wish; an on_close decides.
        let s = spec(r#"return { __surface = true, __window = true, title = function() return "t" end, on_close = function() end }"#).unwrap();
        let w = s.window.unwrap();
        assert_eq!((w.title, w.app_id.as_str(), w.size, w.closes_itself), (None, "genoma", (640, 480), false));
        assert!(spec(r#"return { __surface = true, __window = true, min = 3 }"#).is_err());
    }

    #[test]
    fn a_popup_written_in_a_tree_becomes_a_surface_anchored_to_its_parent() {
        let lua = Lua::new();
        let returned: Table = lua
            .load(
                r#"return { __surface = true, {
                    __kind = "box",
                    { __kind = "capsule", id = "save",
                        { __surface = true, __popup = true, { __kind = "box" } } },
                    { __kind = "capsule",
                        { __surface = true, __popup = true, side = "right",
                            { __kind = "box",
                                { __kind = "capsule", { __surface = true, __popup = true, { __kind = "box" } } } } } },
                    { __kind = "text" },
                } }"#,
            )
            .eval()
            .unwrap();
        let surfaces = hoist_popups(vec![returned]).unwrap();
        assert_eq!(surfaces.len(), 4, "the surface, two popups, and one inside a popup");
        let anchors: Vec<String> = surfaces[1..].iter().map(|t| t.get::<String>("anchor").unwrap()).collect();
        assert_eq!(anchors[0], "save", "an id of its own is kept");
        assert!(anchors[1].starts_with("__popup_anchor_") && anchors[2].starts_with("__popup_anchor_") && anchors[1] != anchors[2]);
        // The tree keeps its other children, in order, and loses the popups.
        let content: Table = surfaces[0].get(1).unwrap();
        assert_eq!(content.raw_len(), 3);
        let save: Table = content.get(1).unwrap();
        assert_eq!(save.raw_len(), 0);
        let last: Table = content.get(3).unwrap();
        assert_eq!(last.get::<String>("__kind").unwrap(), "text");
        for s in &surfaces {
            surface_spec(s).unwrap();
        }
    }

    #[test]
    fn every_kit_module_compiles() {
        let lua = Lua::new();
        for (name, source) in KIT {
            lua.load(*source).set_name(*name).into_function().unwrap_or_else(|e| panic!("kit/{name}: {e}"));
        }
        assert!(kit_source("button").is_some() && kit_source("nothing").is_none());
        assert!(kit_source("async").is_some_and(|s| s.contains("function M.run")), "@genoma/async ships with the kit");
    }

    #[test]
    fn a_popup_without_a_place_is_refused() {
        assert!(spec(r#"return { __surface = true, __popup = true }"#).is_err());
        assert!(spec(r#"return { __surface = true, __popup = true, anchor = "a", side = "under" }"#).is_err());
        assert!(spec(r#"return { __surface = true, __popup = true, anchor = "a", align = "middle" }"#).is_err());
    }

    #[test]
    fn a_surface_is_no_popup() {
        let s = spec(r#"return { __surface = true, anchor = { "top", "left" } }"#).unwrap();
        assert_eq!(s.anchor, vec!["top".to_string(), "left".to_string()]);
        assert_eq!(s.popup, None);
    }
}
