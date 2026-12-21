//! `g.player`: a video (and its sound) played by GStreamer, its frames
//! handed to the renderer as pictures (`genoma_render::Pictures`), shown by
//! `g.video` nodes. One player can be shown by several nodes.
//!
//! GStreamer's threads decode; the newest frame waits in an inbox, an
//! eventfd wakes the loop, and the loop brings it to the renderer under a
//! new key and tells the nodes (`frame`). A frame not yet shown when the
//! next one comes is dropped: the loop never queues behind the video.
//!
//! Phase 1 of docs/p3-video-plan.md: frames are copied, in BGRx, from
//! system memory. Zero copy (VA's dmabufs) is phase 2.

use std::{
    cell::{Cell, RefCell},
    os::fd::{AsFd, OwnedFd},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use genoma_core::reactive::Signal;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;
use mlua::{Function, Lua, Table, UserData, UserDataFields, UserDataMethods};

use crate::io::{HostRef, Stop, call, expand};

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

/// Keys and buffers of video pictures: out of the way of the scene's own
/// keys (hashes) and of Stroma's.
const BASE: u64 = 0x5649_4445_0000_0000;

thread_local! {
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

fn next_id() -> u64 {
    NEXT.with(|n| {
        n.set(n.get() + 1);
        BASE | n.get()
    })
}

/// A decoded frame: tight BGRx rows.
struct Frame {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

/// What GStreamer's threads leave for the loop.
#[derive(Default)]
struct Inbox {
    /// The newest frame not yet shown.
    frame: Option<Frame>,
    ended: bool,
    errors: Vec<String>,
    /// The pipeline's own state changed, or it learned its length.
    changed: bool,
}

struct Shared {
    inbox: Mutex<Inbox>,
    wake: OwnedFd,
}

impl Shared {
    fn post(&self, f: impl FnOnce(&mut Inbox)) {
        if let Ok(mut inbox) = self.inbox.lock() {
            f(&mut inbox);
        }
        let _ = rustix::io::write(&self.wake, &1u64.to_ne_bytes());
    }
}

/// The state a player is in, as Luau reads it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Loading,
    Playing,
    Paused,
    Ended,
    Error,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            State::Loading => "loading",
            State::Playing => "playing",
            State::Paused => "paused",
            State::Ended => "ended",
            State::Error => "error",
        }
    }
}

struct Player {
    host: HostRef,
    pipeline: RefCell<Option<gst::Element>>,
    shared: Arc<Shared>,
    stop: Rc<Stop>,
    /// The renderer's buffer the frames are brought into, and the key the
    /// newest is shown by.
    buffer: u64,
    key: Cell<Option<u64>>,
    /// Whether it is asked to play (rather than to be paused).
    wanted: Cell<bool>,
    looping: Cell<bool>,
    /// Told once per video: GStreamer posts one failure several ways.
    failed: Cell<bool>,
    /// Kept while it plays: `position` followed.
    ticking: RefCell<Option<calloop::RegistrationToken>>,
    on_ended: Option<Function>,
    on_error: Option<Function>,
    state: Signal<State>,
    frame: Signal<Option<String>>,
    size: Signal<(u32, u32)>,
    position: Signal<f64>,
    duration: Signal<Option<f64>>,
    error: Signal<String>,
    muted: Signal<bool>,
    volume: Signal<f64>,
}

fn seconds(t: gst::ClockTime) -> f64 {
    t.nseconds() as f64 / 1e9
}

/// A path (`~/`, `$NAME/` expanded) or a URI.
fn uri_of(src: &str) -> Result<String, String> {
    if src.contains("://") {
        return Ok(src.to_string());
    }
    let path = expand(src);
    let path = if path.is_absolute() { path } else { std::env::current_dir().map_err(|e| e.to_string())?.join(path) };
    if !path.is_file() {
        return Err(format!("{}: no such file", path.display()));
    }
    gst::glib::filename_to_uri(&path, None).map(|u| u.to_string()).map_err(|e| format!("{}: {e}", path.display()))
}

fn frame_of(sample: &gst::Sample) -> Option<Frame> {
    let caps = sample.caps()?;
    let info = gst_video::VideoInfo::from_caps(caps).ok()?;
    let buffer = sample.buffer()?;
    let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info).ok()?;
    let (width, height) = (frame.width(), frame.height());
    let stride = frame.plane_stride()[0] as usize;
    let plane = frame.plane_data(0).ok()?;
    let row = width as usize * 4;
    let mut data = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        data.extend_from_slice(plane.get(y * stride..y * stride + row)?);
    }
    Some(Frame { width, height, data })
}

impl Player {
    fn open(self: &Rc<Self>, src: &str) -> Result<(), String> {
        self.close_pipeline();
        self.failed.set(false);
        let uri = uri_of(src)?;
        gst::init().map_err(|e| format!("GStreamer: {e}"))?;
        // playbin, not playbin3: closed while paused, playbin3 (1.28) hung
        // in its change to NULL, a pad's lock held by the video queue
        // waiting for its preroll (2026-12-21).
        let playbin = gst::ElementFactory::make("playbin")
            .property("uri", &uri)
            .build()
            .map_err(|e| format!("GStreamer has no playbin: {e}"))?;
        let caps = gst::Caps::builder("video/x-raw").field("format", "BGRx").field("pixel-aspect-ratio", gst::Fraction::new(1, 1)).build();
        let sink = gst_app::AppSink::builder().caps(&caps).max_buffers(1).drop(true).build();
        let shared = self.shared.clone();
        let on_sample = move |sample: gst::Sample| {
            if let Some(frame) = frame_of(&sample) {
                shared.post(|inbox| inbox.frame = Some(frame));
            }
        };
        let preroll = on_sample.clone();
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    on_sample(sample);
                    Ok(gst::FlowSuccess::Ok)
                })
                .new_preroll(move |sink| {
                    let sample = sink.pull_preroll().map_err(|_| gst::FlowError::Eos)?;
                    preroll(sample);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        playbin.set_property("video-sink", &sink);
        // Turned as the file says: a phone's portrait video is stored on its
        // side with an orientation tag, and was shown lying down.
        if let Ok(flip) = gst::ElementFactory::make("videoflip").property_from_str("video-direction", "auto").build() {
            playbin.set_property("video-filter", &flip);
        }
        playbin.set_property("mute", self.muted.get_untracked().unwrap_or(false));
        playbin.set_property("volume", self.volume.get_untracked().unwrap_or(1.0).clamp(0.0, 10.0));

        let bus = playbin.bus().ok_or("no bus")?;
        let shared = self.shared.clone();
        let own = playbin.downgrade();
        bus.set_sync_handler(move |_, message| {
            use gst::MessageView as M;
            match message.view() {
                M::Eos(_) => shared.post(|i| i.ended = true),
                M::Error(e) => {
                    let mut why = e.error().to_string();
                    if let Some(debug) = e.debug() {
                        log::debug!("g.player: {why} ({debug})");
                    }
                    if why.is_empty() {
                        why = "the video could not be played".into();
                    }
                    shared.post(|i| i.errors.push(why));
                }
                // The pipeline's own state, not each element's.
                M::StateChanged(_) if own.upgrade().is_some_and(|p| message.src() == Some(p.upcast_ref::<gst::Object>())) => {
                    shared.post(|i| i.changed = true);
                }
                M::DurationChanged(_) | M::AsyncDone(_) => shared.post(|i| i.changed = true),
                _ => {}
            }
            gst::BusSyncReply::Drop
        });
        self.state.set(State::Loading);
        self.error.set(String::new());
        self.position.set(0.0);
        self.duration.set(None);
        let target = if self.wanted.get() { gst::State::Playing } else { gst::State::Paused };
        playbin.set_state(target).map_err(|_| format!("{src}: could not be played"))?;
        *self.pipeline.borrow_mut() = Some(playbin);
        Ok(())
    }

    fn close_pipeline(&self) {
        if let Some(p) = self.pipeline.borrow_mut().take() {
            if let Some(bus) = p.bus() {
                bus.unset_sync_handler();
            }
            let _ = p.set_state(gst::State::Null);
        }
        if let Some(t) = self.ticking.borrow_mut().take() {
            self.host.remove(t);
        }
        if let Ok(mut inbox) = self.shared.inbox.lock() {
            *inbox = Inbox::default();
        }
    }

    fn close(&self) {
        self.close_pipeline();
        if let Some(p) = self.host.pictures() {
            p.drop_buffer(self.buffer);
        }
        self.key.set(None);
        self.frame.set(None);
    }

    /// What GStreamer's threads left: the newest frame shown, the end and
    /// errors told.
    fn take_inbox(self: &Rc<Self>) {
        let inbox = match self.shared.inbox.lock() {
            Ok(mut i) => std::mem::take(&mut *i),
            Err(_) => return,
        };
        if let Some(frame) = inbox.frame {
            self.show(frame);
        }
        if let Some(why) = inbox.errors.into_iter().next().filter(|_| !self.failed.replace(true)) {
            log::warn!("g.player: {why}");
            self.state.set(State::Error);
            self.error.set(why.clone());
            self.stop_ticking();
            if let Some(f) = &self.on_error {
                call(f, "g.player on_error", why, self.stop.owner);
            }
        }
        if inbox.changed {
            self.learn();
        }
        if inbox.ended {
            if self.looping.get() {
                self.seek(0.0, false);
            } else {
                if let Some(d) = self.duration.get_untracked().flatten() {
                    self.position.set(d);
                }
                self.state.set(State::Ended);
                self.stop_ticking();
                if let Some(f) = &self.on_ended {
                    call(f, "g.player on_ended", (), self.stop.owner);
                }
            }
        }
    }

    fn show(&self, frame: Frame) {
        let Some(pictures) = self.host.pictures() else { return };
        let (width, height) = (frame.width, frame.height);
        if let Err(e) = pictures.bring(self.buffer, genoma_render::external::External::Pixels { width, height, data: frame.data }) {
            log::warn!("g.player: {e}");
            return;
        }
        let key = next_id();
        pictures.name(key, self.buffer, self.key.replace(Some(key)));
        if self.size.get_untracked() != Some((width, height)) {
            self.size.set((width, height));
        }
        self.frame.set(Some(format!("genoma:external/{key}/1/0,0,1,1/{width}x{height}")));
    }

    /// The pipeline's state and length, read again.
    fn learn(self: &Rc<Self>) {
        let Some(p) = self.pipeline.borrow().clone() else { return };
        if self.duration.get_untracked().flatten().is_none()
            && let Some(d) = p.query_duration::<gst::ClockTime>()
        {
            self.duration.set(Some(seconds(d)));
        }
        let (_, now, pending) = p.state(gst::ClockTime::ZERO);
        if pending != gst::State::VoidPending {
            return;
        }
        let was = self.state.get_untracked().unwrap_or(State::Loading);
        if was == State::Error || was == State::Ended {
            return;
        }
        let state = match now {
            gst::State::Playing => State::Playing,
            gst::State::Paused => State::Paused,
            _ => return,
        };
        if was != state {
            self.state.set(state);
        }
        self.read_position();
        if state == State::Playing { self.start_ticking() } else { self.stop_ticking() }
    }

    fn read_position(&self) {
        if let Some(p) = self.pipeline.borrow().as_ref()
            && let Some(t) = p.query_position::<gst::ClockTime>()
        {
            let s = seconds(t);
            if self.position.get_untracked() != Some(s) {
                self.position.set(s);
            }
        }
    }

    /// `position` followed while it plays, ten times a second.
    fn start_ticking(self: &Rc<Self>) {
        if self.ticking.borrow().is_some() {
            return;
        }
        let me = Rc::downgrade(self);
        let token = self.host.timer(
            Duration::from_millis(100),
            Box::new(move || {
                let me = me.upgrade()?;
                me.read_position();
                Some(Duration::from_millis(100))
            }),
        );
        *self.ticking.borrow_mut() = token;
    }

    fn stop_ticking(&self) {
        if let Some(t) = self.ticking.borrow_mut().take() {
            self.host.remove(t);
        }
    }

    fn set_playing(self: &Rc<Self>, on: bool) {
        self.wanted.set(on);
        let Some(p) = self.pipeline.borrow().clone() else { return };
        if on && self.state.get_untracked() == Some(State::Ended) {
            self.state.set(State::Loading);
            self.seek(0.0, false);
        }
        let _ = p.set_state(if on { gst::State::Playing } else { gst::State::Paused });
    }

    fn seek(&self, at: f64, exact: bool) {
        let Some(p) = self.pipeline.borrow().clone() else { return };
        let at = at.max(0.0);
        let at = self.duration.get_untracked().flatten().map_or(at, |d| at.min(d));
        let flags = gst::SeekFlags::FLUSH | if exact { gst::SeekFlags::ACCURATE } else { gst::SeekFlags::KEY_UNIT };
        if p.seek_simple(flags, gst::ClockTime::from_nseconds((at * 1e9) as u64)).is_ok() {
            if self.state.get_untracked() == Some(State::Ended) {
                self.state.set(if self.wanted.get() { State::Playing } else { State::Paused });
            }
            self.position.set(at);
        }
    }
}

/// What Luau holds: the player, closed with the block that made it.
pub struct PlayerRef(Rc<Player>);

impl UserData for PlayerRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("state", |_, this| Ok(this.0.state.get().name()));
        fields.add_field_method_get("playing", |_, this| Ok(this.0.state.get() == State::Playing));
        fields.add_field_method_get("position", |_, this| Ok(this.0.position.get()));
        fields.add_field_method_get("duration", |_, this| Ok(this.0.duration.get()));
        fields.add_field_method_get("width", |_, this| Ok(this.0.size.get().0));
        fields.add_field_method_get("height", |_, this| Ok(this.0.size.get().1));
        fields.add_field_method_get("error", |_, this| Ok(this.0.error.get()));
        // What a g.video node shows: the newest frame, nil before the first.
        fields.add_field_method_get("frame", |_, this| Ok(this.0.frame.get()));
        fields.add_field_method_get("muted", |_, this| Ok(this.0.muted.get()));
        fields.add_field_method_set("muted", |_, this, on: bool| {
            this.0.muted.set(on);
            if let Some(p) = this.0.pipeline.borrow().as_ref() {
                p.set_property("mute", on);
            }
            Ok(())
        });
        fields.add_field_method_get("volume", |_, this| Ok(this.0.volume.get()));
        fields.add_field_method_set("volume", |_, this, v: f64| {
            let v = if v.is_finite() { v.clamp(0.0, 10.0) } else { 1.0 };
            this.0.volume.set(v);
            if let Some(p) = this.0.pipeline.borrow().as_ref() {
                p.set_property("volume", v);
            }
            Ok(())
        });
        fields.add_field_method_get("loop", |_, this| Ok(this.0.looping.get()));
        fields.add_field_method_set("loop", |_, this, on: bool| {
            this.0.looping.set(on);
            Ok(())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("play", |_, this, ()| {
            this.0.set_playing(true);
            Ok(())
        });
        methods.add_method("pause", |_, this, ()| {
            this.0.set_playing(false);
            Ok(())
        });
        methods.add_method("toggle", |_, this, ()| {
            this.0.set_playing(!this.0.wanted.get());
            Ok(())
        });
        // player:seek(seconds, { exact = true }): to the keyframe before by
        // default (fast), to the very frame with exact (scrubbing a still).
        methods.add_method("seek", |_, this, (at, with): (f64, Option<Table>)| {
            let exact = with.map(|t| t.get::<Option<bool>>("exact")).transpose()?.flatten().unwrap_or(false);
            if at.is_finite() {
                this.0.seek(at, exact);
            }
            Ok(())
        });
        // player:open(src): another video in the same player.
        methods.add_method("open", |_, this, src: String| this.0.open(&src).map_err(err));
        methods.add_method("close", |_, this, ()| {
            this.0.close();
            Ok(())
        });
    }
}

/// `g.player { src = "~/Videos/clip.mp4", playing = true, loop = false,
/// muted = false, volume = 1, on_ended = …, on_error = … }`.
pub fn player(host: &HostRef, t: Table) -> mlua::Result<PlayerRef> {
    if host.pictures().is_none() {
        return Err(err("g.player: no renderer to show frames with"));
    }
    let (wake, reader) = {
        let fd = rustix::event::eventfd(0, rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK)
            .map_err(|e| err(format!("g.player eventfd: {e}")))?;
        let reader = fd.try_clone().map_err(|e| err(format!("g.player eventfd: {e}")))?;
        (fd, reader)
    };
    let stop = Stop::new(host);
    let player = Rc::new(Player {
        host: host.clone(),
        pipeline: RefCell::new(None),
        shared: Arc::new(Shared { inbox: Mutex::default(), wake }),
        stop: stop.clone(),
        buffer: next_id(),
        key: Cell::new(None),
        wanted: Cell::new(t.get::<Option<bool>>("playing")?.unwrap_or(true)),
        looping: Cell::new(t.get::<Option<bool>>("loop")?.unwrap_or(false)),
        failed: Cell::new(false),
        ticking: RefCell::new(None),
        on_ended: t.get("on_ended")?,
        on_error: t.get("on_error")?,
        state: Signal::new(State::Loading),
        frame: Signal::new(None),
        size: Signal::new((0, 0)),
        position: Signal::new(0.0),
        duration: Signal::new(None),
        error: Signal::new(String::new()),
        muted: Signal::new(t.get::<Option<bool>>("muted")?.unwrap_or(false)),
        volume: Signal::new(t.get::<Option<f64>>("volume")?.unwrap_or(1.0)),
    });
    let me = Rc::downgrade(&player);
    stop.hold(host.readable(
        reader,
        Box::new(move |fd| {
            let mut count = [0u8; 8];
            let _ = rustix::io::read(fd.as_fd(), &mut count);
            match me.upgrade() {
                Some(p) => {
                    p.take_inbox();
                    true
                }
                None => false,
            }
        }),
    ));
    let me = Rc::downgrade(&player);
    *stop.also.borrow_mut() = Some(Box::new(move || {
        if let Some(p) = me.upgrade() {
            p.close();
        }
    }));
    if let Some(src) = t.get::<Option<String>>("src")?.filter(|s| !s.is_empty()) {
        if let Err(why) = player.open(&src) {
            log::warn!("g.player: {why}");
            player.state.set(State::Error);
            player.error.set(why);
        }
    }
    Ok(PlayerRef(player))
}

/// `g.video { player = p, fit = "contain", … }`: an image node showing a
/// player's frames. `fit` is contain unless said.
pub fn video(lua: &Lua, t: Table) -> mlua::Result<Table> {
    let p: mlua::AnyUserData = t.get("player").map_err(|_| err("g.video: player = g.player { … } is needed"))?;
    if !p.is::<PlayerRef>() {
        return Err(err("g.video: player is not a g.player"));
    }
    t.set("player", mlua::Value::Nil)?;
    let frame = lua.create_function(move |_, ()| Ok(p.borrow::<PlayerRef>()?.0.frame.get()))?;
    t.set("src", frame)?;
    if t.get::<mlua::Value>("fit")?.is_nil() {
        t.set("fit", "contain")?;
    }
    t.set("__kind", "image")?;
    Ok(t)
}
