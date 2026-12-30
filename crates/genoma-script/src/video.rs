//! `g.player`: a video (and its sound) played by GStreamer, its frames
//! handed to the renderer as pictures (`genoma_render::Pictures`), shown by
//! `g.video` nodes. One player can be shown by several nodes.
//!
//! GStreamer's threads decode; the newest frame waits in an inbox, an
//! eventfd wakes the loop, and the loop brings it to the renderer under a
//! new key and tells the nodes (`frame`). A frame not yet shown when the
//! next one comes is dropped: the loop never queues behind the video.
//!
//! Without a copy where it can (docs/p3-video-plan.md, phase 2): VA
//! decodes on the GPU that draws and its postprocessor turns each frame
//! into one RGB plane, a dmabuf the renderer reads where it lies (each of
//! the pool's buffers imported once). Without VA on that GPU, or if that
//! fails before the first frame, frames are copied from memory in BGRx.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use genoma_core::reactive::Signal;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_allocators as gst_allocators;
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

pub(crate) fn next_id() -> u64 {
    NEXT.with(|n| {
        n.set(n.get() + 1);
        BASE | n.get()
    })
}

/// Waits, on GStreamer's own thread, for the GPU to have written a frame.
/// It is handed over while the decoder still works on it, and Vulkan does
/// not wait for that by itself: drawn at once, it was the frame that was in
/// the buffer before, for good when paused.
fn written(sample: &gst::Sample) {
    let Some(memory) = sample.buffer().filter(|b| b.n_memory() > 0).map(|b| b.peek_memory(0)) else { return };
    let raw = memory
        .downcast_memory_ref::<gst_allocators::DmaBufMemory>()
        .map(|m| m.fd())
        .or_else(|| memory.downcast_memory_ref::<gst_allocators::FdMemory>().map(|m| m.fd()));
    let Some(raw) = raw else { return };
    // Safety: the sample keeps the memory and its fd open.
    let fd = unsafe { BorrowedFd::borrow_raw(raw) };
    let long = rustix::event::Timespec { tv_sec: 0, tv_nsec: 100_000_000 };
    let _ = rustix::event::poll(&mut [rustix::event::PollFd::new(&fd, rustix::event::PollFlags::IN)], Some(&long));
}

/// A frame where the decoder left it, for the compositor to show as it is
/// (`crates/genoma/src/wayland/straight.rs`).
pub struct Straight {
    /// Which of the pool's buffers it is in.
    pub buffer: u64,
    pub fd: Rc<OwnedFd>,
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub stride: u32,
    pub offset: u32,
    /// Kept while the frame is read: the decoder writes there again after.
    pub held: Arc<dyn std::any::Any + Send + Sync>,
}

thread_local! {
    /// Each player's newest frame, by the key it is drawn by.
    static STRAIGHT: RefCell<HashMap<u64, Straight>> = RefCell::default();
    /// Buffers no player has any more.
    static GONE: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// Whether any player's frames can be shown so.
pub fn any_straight() -> bool {
    STRAIGHT.with(|s| !s.borrow().is_empty())
}

/// The frame drawn by `key`, if a player shows it where it was decoded.
pub fn straight<T>(key: u64, f: impl FnOnce(&Straight) -> T) -> Option<T> {
    STRAIGHT.with(|s| s.borrow().get(&key).map(f))
}

/// The buffers let go of since the last time asked.
pub fn gone() -> Vec<u64> {
    GONE.with(|g| std::mem::take(&mut *g.borrow_mut()))
}

/// A decoded frame: tight BGRx rows.
struct Frame {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

/// A frame as GStreamer hands it over.
enum Picture {
    Pixels(Frame),
    /// A sample whose one memory is a dmabuf of one plane, held while it is
    /// shown.
    Dmabuf(gst::Sample),
}

/// What GStreamer's threads leave for the loop.
#[derive(Default)]
struct Inbox {
    /// The newest frame not yet shown.
    frame: Option<Picture>,
    ended: bool,
    errors: Vec<String>,
    /// The pipeline's own state changed, or it learned its length.
    changed: bool,
    /// A subtitle line now due, and for how long (None: until the next).
    subtitle: Option<(String, Option<f64>)>,
    /// What the file says of itself, in the parts it comes in.
    tags: Vec<Tags>,
    /// The one queued plays now (its src).
    next: Option<String>,
}

/// What plays after this one, with no silence between.
#[derive(Default)]
struct Line {
    /// Asked for, as src and URI: taken when this one is nearly read.
    next: Option<(String, String)>,
    /// Given to playbin, not heard yet.
    coming: Option<String>,
    /// The streams heard now: another group is the next one's.
    group: Option<gst::GroupId>,
}

struct Shared {
    inbox: Mutex<Inbox>,
    line: Mutex<Line>,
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
    /// What it plays, opened again copying if the GPU's way fails.
    src: RefCell<String>,
    /// Frames copied from memory rather than read where they lie.
    copying: Cell<bool>,
    /// The pool's dmabufs brought in, by inode, and the shape they share
    /// (width, height, DRM format, modifier).
    imports: RefCell<HashMap<u64, (u64, Rc<OwnedFd>)>>,
    shape: Cell<Option<(u32, u32, u32, u64)>>,
    /// The samples last shown: their buffers stay out of the pool while a
    /// frame drawn from them may still be on its way to the screen.
    held: RefCell<VecDeque<gst::Sample>>,
    /// Plays on with no node showing it (its sound wanted alone).
    background: bool,
    /// Opened again to go on from here, once it is ready.
    resume: Cell<Option<f64>>,
    /// And what to queue then.
    after: RefCell<Option<String>>,
    /// Held still because no node shows it: decoding resumes, where it
    /// stopped, when one does. Its `state` stays what was asked.
    idle: Cell<bool>,
    idle_check: RefCell<Option<calloop::RegistrationToken>>,
    /// Frames read where they lie (VA's way): playbin's flags differ.
    gpu: Cell<bool>,
    /// Subtitles asked for (playbin's `text` flag).
    text_on: Cell<bool>,
    /// A subtitle file asked for (else one beside the video is looked for).
    subtitles: RefCell<Option<String>>,
    rate: Signal<f64>,
    audio_tracks: Signal<Vec<Track>>,
    /// 0-based, as playbin counts; -1 none.
    audio_track: Signal<i32>,
    text_tracks: Signal<Vec<Track>>,
    tags: Signal<Tags>,
    /// -1: subtitles off.
    text_track: Signal<i32>,
    subtitle: Signal<String>,
    subtitle_clear: RefCell<Option<calloop::RegistrationToken>>,
    /// Kept while it plays: `position` followed.
    ticking: RefCell<Option<calloop::RegistrationToken>>,
    on_ended: Option<Function>,
    on_next: Option<Function>,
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

/// What a file says of itself: a song's name, whose it is, its picture.
#[derive(Clone, PartialEq, Debug, Default)]
struct Tags {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    album_artist: Option<String>,
    genre: Option<String>,
    track: Option<u32>,
    disc: Option<u32>,
    year: Option<i32>,
    /// The picture it carries, written out as a file.
    cover: Option<String>,
}

impl Tags {
    fn of(list: &gst::TagListRef, with_cover: bool) -> Tags {
        fn text<'a, T: gst::tags::Tag<'a, TagType = &'a str>>(list: &'a gst::TagListRef) -> Option<String> {
            list.get::<T>().map(|v| v.get().trim().to_owned()).filter(|v| !v.is_empty())
        }
        // The front cover, where it says which of several is.
        let mut cover = None;
        for sample in list.iter_tag::<gst::tags::Image>().take(if with_cover { usize::MAX } else { 0 }) {
            let sample = sample.get();
            let front = sample.info().and_then(|i| i.value("image-type").ok()?.serialize().ok()).is_some_and(|t| t.contains("front-cover"));
            if cover.is_none() || front {
                cover = Some(sample);
            }
            if front {
                break;
            }
        }
        Tags {
            title: text::<gst::tags::Title>(list),
            artist: text::<gst::tags::Artist>(list),
            album: text::<gst::tags::Album>(list),
            album_artist: text::<gst::tags::AlbumArtist>(list),
            genre: text::<gst::tags::Genre>(list),
            track: list.get::<gst::tags::TrackNumber>().map(|v| v.get()).filter(|n| *n > 0),
            disc: list.get::<gst::tags::AlbumVolumeNumber>().map(|v| v.get()).filter(|n| *n > 0),
            year: list
                .get::<gst::tags::DateTime>()
                .map(|v| v.get().year())
                .or_else(|| list.get::<gst::tags::Date>().map(|v| i32::from(v.get().year()))),
            cover: cover.and_then(|s| {
                let buffer = s.buffer()?;
                let kind = s.caps()?.structure(0)?.name().to_string();
                let bytes = buffer.map_readable().ok()?;
                cover_file(&kind, bytes.as_slice()).map_err(|e| log::warn!("g.player: a cover could not be kept: {e}")).ok()
            }),
        }
    }

    /// What `later` says, over this: a file tells it in several parts.
    fn with(self, later: Tags) -> Tags {
        Tags {
            title: later.title.or(self.title),
            artist: later.artist.or(self.artist),
            album: later.album.or(self.album),
            album_artist: later.album_artist.or(self.album_artist),
            genre: later.genre.or(self.genre),
            track: later.track.or(self.track),
            disc: later.disc.or(self.disc),
            year: later.year.or(self.year),
            cover: later.cover.or(self.cover),
        }
    }
}

/// What a file says of itself, and its length in seconds: opened as far as
/// its first sound, nothing heard. For a thread of its own.
fn tags_of(path: &str) -> Result<(Tags, Option<f64>), String> {
    let make = |name: &str| gst::ElementFactory::make(name).build().map_err(|e| e.to_string());
    let playbin = make("playbin")?;
    playbin.set_property("uri", uri_of(path)?);
    playbin.set_property_from_str("flags", "audio");
    playbin.set_property("audio-sink", make("fakesink")?);
    playbin.set_property("video-sink", make("fakesink")?);
    let bus = playbin.bus().ok_or("no bus")?;
    let mut tags = Tags::default();
    let mut outcome = playbin.set_state(gst::State::Paused).map(|_| ()).map_err(|e| e.to_string());
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while outcome.is_ok() {
        use gst::MessageView as M;
        let left = until.saturating_duration_since(std::time::Instant::now());
        let Some(message) = bus.timed_pop(gst::ClockTime::from_mseconds(left.as_millis() as u64)) else {
            outcome = Err("it took over 5 seconds".into());
            break;
        };
        match message.view() {
            M::Tag(t) => tags = tags.with(Tags::of(&t.tags(), false)),
            M::Error(e) => outcome = Err(e.error().to_string()),
            M::AsyncDone(_) | M::Eos(_) => break,
            _ => {}
        }
    }
    let length = playbin.query_duration::<gst::ClockTime>().map(|t| t.nseconds() as f64 / 1e9);
    let _ = playbin.set_state(gst::State::Null);
    outcome.map(|()| (tags, length))
}

/// `g.tags { files = { path, … }, on_file = function(path, tags) end,
/// on_done = function() end }`: read on a few threads, each told as it is
/// read, in no order; `tags` nil for a file that cannot be.
pub fn tags(inbox: &Rc<crate::dbus::Dbus>, lua: &Lua, t: Table) -> mlua::Result<()> {
    use crate::dbus::{Delivery, Dyn};
    gst::init().map_err(|e| err(format!("g.tags: {e}")))?;
    let files: Vec<String> = t.get("files")?;
    let on_file: Option<Function> = t.get("on_file")?;
    let on_done: Option<Function> = t.get("on_done")?;
    // One callback for both, so the end comes after every file: told by
    // no path.
    let told = lua.create_function(move |_, (path, tags): (Option<String>, mlua::Value)| {
        match (path, &on_file, &on_done) {
            (Some(path), Some(f), _) => f.call::<()>((path, tags)),
            (None, _, Some(f)) => f.call::<()>(()),
            _ => Ok(()),
        }
    })?;
    let (id, out) = inbox.listen(told);
    std::thread::Builder::new()
        .name("genoma-tags".into())
        .spawn(move || {
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..files.len().min(4) {
                    let (next, files, out) = (&next, &files, out.clone());
                    s.spawn(move || {
                        while let Some(path) = files.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                            let said = match tags_of(path) {
                                Ok((tags, length)) => {
                                    let mut map = Vec::new();
                                    let mut say = |k: &str, v: Option<Dyn>| {
                                        if let Some(v) = v {
                                            map.push((Dyn::Str(k.into()), v));
                                        }
                                    };
                                    say("title", tags.title.map(Dyn::Str));
                                    say("artist", tags.artist.map(Dyn::Str));
                                    say("album", tags.album.map(Dyn::Str));
                                    say("album_artist", tags.album_artist.map(Dyn::Str));
                                    say("genre", tags.genre.map(Dyn::Str));
                                    say("track", tags.track.map(|n| Dyn::Int(n.into())));
                                    say("disc", tags.disc.map(|n| Dyn::Int(n.into())));
                                    say("year", tags.year.map(|n| Dyn::Int(n.into())));
                                    say("duration", length.map(Dyn::Num));
                                    Dyn::Map(map)
                                }
                                Err(why) => {
                                    log::debug!("g.tags {path}: {why}");
                                    Dyn::Nil
                                }
                            };
                            let _ = out.send(Delivery { id, result: Ok(vec![Dyn::Str(path.clone()), said]), last: false });
                        }
                    });
                }
            });
            let _ = out.send(Delivery { id, result: Ok(vec![Dyn::Nil]), last: true });
        })
        .map_err(|e| err(format!("g.tags: no thread: {e}")))?;
    Ok(())
}

/// A cover's bytes as a file of the session's (`$XDG_RUNTIME_DIR/genoma/
/// covers`), named by what is in it: an album's is written once.
fn cover_file(kind: &str, bytes: &[u8]) -> Result<String, String> {
    use sha2::Digest;
    let end = match kind {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        other => return Err(format!("{other} is no picture shown here")),
    };
    if bytes.len() > 32 << 20 {
        return Err("it is over 32 MiB".into());
    }
    let folder = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir).join("genoma").join("covers");
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let name: String = sha2::Sha256::digest(bytes).iter().take(16).map(|b| format!("{b:02x}")).collect();
    let path = folder.join(format!("{name}.{end}"));
    if !path.exists() {
        let part = folder.join(format!("{name}.{}.part", next_part()));
        std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &path)).map_err(|e| e.to_string())?;
    }
    Ok(path.display().to_string())
}

/// Tells apart two threads writing one cover.
fn next_part() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!("{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

/// A track of sound or of subtitles, as its tags name it.
#[derive(Clone, PartialEq, Debug, Default)]
struct Track {
    language: String,
    title: String,
    codec: String,
}

/// The tracks of one kind ("audio", "text") playbin has found.
fn tracks_of(p: &gst::Element, kind: &str) -> Vec<Track> {
    let n: i32 = p.property(&format!("n-{kind}"));
    (0..n.max(0))
        .map(|i| {
            let tags = p.emit_by_name::<Option<gst::TagList>>(&format!("get-{kind}-tags"), &[&i]);
            let mut t = Track::default();
            if let Some(tags) = tags {
                if let Some(v) = tags.get::<gst::tags::LanguageCode>() {
                    t.language = v.get().to_string();
                } else if let Some(v) = tags.get::<gst::tags::LanguageName>() {
                    t.language = v.get().to_string();
                }
                if let Some(v) = tags.get::<gst::tags::Title>() {
                    t.title = v.get().to_string();
                }
                let codec = if kind == "audio" { tags.get::<gst::tags::AudioCodec>() } else { tags.get::<gst::tags::SubtitleCodec>() };
                if let Some(v) = codec {
                    t.codec = v.get().to_string();
                }
            }
            t
        })
        .collect()
}

/// A subtitle line as text: Pango's markup (subparse's) taken off.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for c in text.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&").trim().to_string()
}

/// A subtitle file beside a video, named as it is (`film.mkv`,
/// `film.srt`), as a URI.
fn subtitles_beside(src: &str) -> Option<String> {
    if src.contains("://") {
        return None;
    }
    let path = expand(src);
    ["srt", "vtt", "ass", "ssa", "sub"].iter().find_map(|ext| {
        let s = path.with_extension(ext);
        s.is_file().then(|| gst::glib::filename_to_uri(&s, None).ok().map(|u| u.to_string())).flatten()
    })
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

/// The render node of the GPU at `pci` ("renderD128").
fn render_node(pci: &str) -> Option<String> {
    let link = std::fs::read_link(format!("/dev/dri/by-path/pci-{}-render", pci.to_lowercase())).ok()?;
    Some(link.file_name()?.to_str()?.to_string())
}

/// The VA elements of the GPU that draws: "va" for VA's first device,
/// "varenderD129" for another, none if VA has none there. A frame decoded
/// on the other GPU would be a dmabuf this one cannot read.
fn va_prefix(pci: &str) -> Option<String> {
    let registry = gst::Registry::get();
    let factory = |name: &str| registry.find_feature(name, gst::ElementFactory::static_type()).is_some();
    let node = render_node(pci);
    if let Some(node) = &node
        && factory(&format!("va{node}postproc"))
    {
        return Some(format!("va{node}"));
    }
    if !factory("vapostproc") {
        return None;
    }
    // VA's first device: is it this GPU?
    let probe = gst::ElementFactory::make("vapostproc").build().ok()?;
    let path: String = probe.property("device-path");
    match &node {
        Some(node) => path.ends_with(node.as_str()).then(|| "va".to_string()),
        None => Some("va".to_string()),
    }
}

/// VA's decoders on the GPU that draws first, on any other never: playbin
/// takes the decoder of highest rank.
fn prefer_decoders(prefix: &str) {
    for feature in gst::Registry::get().features_by_plugin("va") {
        let Ok(factory) = feature.downcast::<gst::ElementFactory>() else { continue };
        if !factory.klass().contains("Decoder") {
            continue;
        }
        let name = factory.name();
        let ours = if prefix == "va" { !name.starts_with("varender") } else { name.starts_with(prefix) };
        factory.set_rank(if ours { gst::Rank::PRIMARY + 1 } else { gst::Rank::NONE });
    }
}

/// The video direction that undoes a file's orientation tag.
fn direction_of(orientation: &str) -> &'static str {
    match orientation {
        "rotate-90" => "90r",
        "rotate-180" => "180",
        "rotate-270" => "90l",
        "flip-rotate-0" => "horiz",
        "flip-rotate-90" => "ul-lr",
        "flip-rotate-180" => "vert",
        "flip-rotate-270" => "ur-ll",
        _ => "identity",
    }
}

/// The formats a frame may be handed over in without a copy: one RGB
/// plane the renderer reads, opaque first.
fn dmabuf_caps(formats: &[(u32, u64)]) -> Option<gst::Caps> {
    let mut list: Vec<(usize, String)> = formats
        .iter()
        .filter_map(|&(fourcc, modifier)| {
            let rank = [b"XR24", b"XB24", b"AR24", b"AB24"].iter().position(|f| **f == fourcc.to_le_bytes())?;
            Some((rank, gst_video::dma_drm_fourcc_to_string(fourcc, modifier).to_string()))
        })
        .collect();
    if list.is_empty() {
        return None;
    }
    list.sort();
    Some(
        gst::Caps::builder("video/x-raw")
            .features([gst_allocators::CAPS_FEATURE_MEMORY_DMABUF])
            .field("format", "DMA_DRM")
            .field("drm-format", gst::List::new(list.into_iter().map(|(_, f)| f)))
            .build(),
    )
}

impl Player {
    fn open(self: &Rc<Self>, src: &str) -> Result<(), String> {
        self.close_pipeline();
        self.failed.set(false);
        *self.src.borrow_mut() = src.to_string();
        let uri = uri_of(src)?;
        gst::init().map_err(|e| format!("GStreamer: {e}"))?;
        // playbin, not playbin3: closed while paused, playbin3 (1.28) hung
        // in its change to NULL, a pad's lock held by the video queue
        // waiting for its preroll (2026-12-21).
        let playbin = gst::ElementFactory::make("playbin")
            .property("uri", &uri)
            .build()
            .map_err(|e| format!("GStreamer has no playbin: {e}"))?;
        let zero_copy = if self.copying.get() { None } else { self.gpu_sink() };
        let copying = zero_copy.is_none();
        let sink = match &zero_copy {
            Some((_, sink)) => sink.clone(),
            None => {
                let caps = gst::Caps::builder("video/x-raw").field("format", "BGRx").field("pixel-aspect-ratio", gst::Fraction::new(1, 1)).build();
                gst_app::AppSink::builder().caps(&caps).max_buffers(1).drop(true).build()
            }
        };
        let shared = self.shared.clone();
        let on_sample = move |sample: gst::Sample| {
            let picture = if copying {
                frame_of(&sample).map(Picture::Pixels)
            } else {
                written(&sample);
                Some(Picture::Dmabuf(sample))
            };
            if let Some(picture) = picture {
                shared.post(|inbox| inbox.frame = Some(picture));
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
        match zero_copy {
            Some((bin, _)) => {
                playbin.set_property("video-sink", &bin);
            }
            None => {
                playbin.set_property("video-sink", &sink);
                // Turned as the file says: a phone's portrait video is stored
                // on its side with an orientation tag, and was shown lying
                // down.
                if let Ok(flip) = gst::ElementFactory::make("videoflip").property_from_str("video-direction", "auto").build() {
                    playbin.set_property("video-filter", &flip);
                }
            }
        }
        self.gpu.set(!copying);
        playbin.set_property_from_str("flags", &self.flags(self.text_on.get()));
        // Subtitles come to the interface as text (`subtitle`), drawn in its
        // own type over the picture: playbin's overlay draws in memory, and
        // would take the frames off the GPU.
        let text = gst_app::AppSink::builder().caps(&gst::Caps::builder("text/x-raw").build()).sync(true).build();
        let shared = self.shared.clone();
        text.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if let Some(buffer) = sample.buffer()
                        && let Ok(map) = buffer.map_readable()
                    {
                        let line = plain(&String::from_utf8_lossy(map.as_slice()));
                        let lasts = buffer.duration().map(seconds);
                        shared.post(|i| i.subtitle = Some((line, lasts)));
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        playbin.set_property("text-sink", &text);
        if let Some(uri) = self.subtitles.borrow().as_deref().and_then(|s| uri_of(s).ok()).or_else(|| subtitles_beside(src)) {
            playbin.set_property("suburi", &uri);
        }
        // Faster or slower, voices keep their pitch.
        if let Ok(tempo) = gst::ElementFactory::make("scaletempo").build() {
            playbin.set_property("audio-filter", &tempo);
        }
        playbin.set_property("mute", self.muted.get_untracked().unwrap_or(false));
        playbin.set_property("volume", self.volume.get_untracked().unwrap_or(1.0).clamp(0.0, 10.0));

        // Nearly read: the one queued goes on in the same sinks. Called on
        // a thread of GStreamer's.
        let shared = self.shared.clone();
        playbin.connect("about-to-finish", false, move |values| {
            let playbin = values.first()?.get::<gst::Element>().ok()?;
            let mut line = shared.line.lock().ok()?;
            let (src, uri) = line.next.take()?;
            line.coming = Some(src);
            drop(line);
            playbin.set_property("uri", &uri);
            None
        });

        let bus = playbin.bus().ok_or("no bus")?;
        let shared = self.shared.clone();
        let own = playbin.downgrade();
        bus.set_sync_handler(move |_, message| {
            use gst::MessageView as M;
            match message.view() {
                M::Eos(_) => shared.post(|i| i.ended = true),
                M::StreamStart(s) => {
                    let group = s.group_id();
                    let started = shared.line.lock().ok().and_then(|mut l| {
                        let other = l.group.is_some() && l.group != group;
                        l.group = group;
                        if other { l.coming.take() } else { None }
                    });
                    if let Some(src) = started {
                        shared.post(|i| {
                            // What was still to be told was of the one before.
                            i.tags.clear();
                            i.ended = false;
                            i.changed = true;
                            i.next = Some(src);
                        });
                    }
                }
                M::Tag(t) => {
                    let tags = Tags::of(&t.tags(), true);
                    if tags != Tags::default() {
                        shared.post(|i| i.tags.push(tags));
                    }
                }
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
        self.tags.set(Tags::default());
        self.audio_tracks.set(Vec::new());
        self.audio_track.set(-1);
        self.text_tracks.set(Vec::new());
        self.text_track.set(-1);
        self.clear_subtitle();
        let target = if self.wanted.get() && self.resume.get().is_none() { gst::State::Playing } else { gst::State::Paused };
        playbin.set_state(target).map_err(|_| format!("{src}: could not be played"))?;
        *self.pipeline.borrow_mut() = Some(playbin);
        Ok(())
    }

    /// The sink of the GPU's way: VA's postprocessor of the GPU that draws,
    /// turning frames into one RGB plane the renderer reads, and an appsink
    /// taking them as dmabufs. None where that GPU has no VA, or when
    /// GENOMA_VIDEO_COPY asks for copies.
    fn gpu_sink(&self) -> Option<(gst::Element, gst_app::AppSink)> {
        if std::env::var_os("GENOMA_VIDEO_COPY").is_some() {
            return None;
        }
        let pictures = self.host.pictures()?;
        let prefix = va_prefix(pictures.pci())?;
        static PREFERRED: std::sync::Once = std::sync::Once::new();
        PREFERRED.call_once(|| prefer_decoders(&prefix));
        let caps = dmabuf_caps(&pictures.formats())?;
        let postproc = gst::ElementFactory::make(&format!("{prefix}postproc")).build().ok()?;
        let sink = gst_app::AppSink::builder().caps(&caps).max_buffers(1).drop(true).build();
        // VA hands dmabufs only to a sink that reads their strides and
        // offsets from the frame's VideoMeta (as show_dmabuf does): told in
        // the answer to its allocation query.
        sink.static_pad("sink")?.add_probe(gst::PadProbeType::QUERY_DOWNSTREAM, |_, info| {
            if let Some(gst::PadProbeData::Query(query)) = &mut info.data
                && let gst::QueryViewMut::Allocation(allocation) = query.view_mut()
            {
                allocation.add_allocation_meta::<gst_video::VideoMeta>(None);
            }
            gst::PadProbeReturn::Ok
        });
        let bin = gst::Bin::new();
        bin.add_many([&postproc, sink.upcast_ref()]).ok()?;
        postproc.link(&sink).ok()?;
        let ghost = gst::GhostPad::with_target(&postproc.static_pad("sink")?).ok()?;
        // VA's "auto" direction does not read the file's orientation (1.28):
        // the tag is read here and the turn asked for by name.
        let turn = postproc.clone();
        ghost.add_probe(gst::PadProbeType::EVENT_DOWNSTREAM, move |_, info| {
            if let Some(gst::PadProbeData::Event(event)) = &info.data
                && let gst::EventView::Tag(tag) = event.view()
                && let Some(o) = tag.tag().get::<gst::tags::ImageOrientation>()
            {
                turn.set_property_from_str("video-direction", direction_of(o.get()));
            }
            gst::PadProbeReturn::Ok
        });
        bin.add_pad(&ghost).ok()?;
        log::info!("g.player: decoding on {prefix} (the GPU that draws), frames read without a copy");
        Some((bin.upcast(), sink))
    }

    fn close_pipeline(&self) {
        self.wake_from_rest();
        self.held.borrow_mut().clear();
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
        if let Ok(mut line) = self.shared.line.lock() {
            *line = Line::default();
        }
    }

    fn close(&self) {
        self.resume.set(None);
        self.after.take();
        self.close_pipeline();
        if let Some(p) = self.host.pictures() {
            p.drop_buffer(self.buffer);
            for (_, (id, _)) in self.imports.borrow_mut().drain() {
                p.drop_buffer(id);
                GONE.with(|g| g.borrow_mut().push(id));
            }
        }
        self.shape.set(None);
        if let Some(key) = self.key.take() {
            STRAIGHT.with(|s| s.borrow_mut().remove(&key));
        }
        self.frame.set(None);
    }

    /// What GStreamer's threads left: the newest frame shown, the end and
    /// errors told.
    fn take_inbox(self: &Rc<Self>) {
        let mut inbox = match self.shared.inbox.lock() {
            Ok(mut i) => std::mem::take(&mut *i),
            Err(_) => return,
        };
        if let Some((line, lasts)) = inbox.subtitle {
            self.show_subtitle(line, lasts);
        }
        // A file that fails while it is made ready is the next one's fault,
        // not of the one heard: this one goes on from here to its end, with
        // nothing after it (on_ended).
        if !inbox.errors.is_empty() && inbox.next.is_none() && self.shared.line.lock().is_ok_and(|l| l.coming.is_some()) {
            log::warn!("g.player: the one queued cannot be played: {}", inbox.errors[0]);
            self.take_back(self.position.get_untracked().unwrap_or(0.0));
            return;
        }
        if let Some(src) = inbox.next.take() {
            self.src.replace(src.clone());
            self.failed.set(false);
            self.tags.set(Tags::default());
            self.duration.set(None);
            self.position.set(0.0);
            if let Some(f) = &self.on_next {
                call(f, "g.player on_next", src, self.stop.owner);
            }
        }
        if !inbox.tags.is_empty() {
            let known = self.tags.get_untracked().unwrap_or_default();
            let now = inbox.tags.into_iter().fold(known.clone(), Tags::with);
            if now != known {
                self.tags.set(now);
            }
        }
        let shown = inbox.frame.is_some();
        match inbox.frame {
            Some(Picture::Pixels(frame)) => self.show(frame),
            Some(Picture::Dmabuf(sample)) => {
                if let Err(why) = self.show_dmabuf(sample) {
                    log::warn!("g.player: a frame could not be read where it lies ({why}): copying instead");
                    self.copy_instead();
                    return;
                }
            }
            None => {}
        }
        if shown {
            self.rest_if_unseen();
        }
        // The GPU's way failing before its first frame (formats that do not
        // meet, a driver's refusal): copied instead, nothing told.
        if !inbox.errors.is_empty() && !self.failed.get() && !self.copying.get() && self.key.get().is_none() {
            log::warn!("g.player: the GPU's way failed ({}): copying instead", inbox.errors[0]);
            self.copy_instead();
            return;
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

    /// No g.video reads its frames (none made, or all gone): decoding
    /// stops until one does, checked four times a second meanwhile.
    fn rest_if_unseen(self: &Rc<Self>) {
        if self.background || self.idle.get() || !self.wanted.get() || self.frame.subscriber_count() > 0 {
            return;
        }
        let Some(p) = self.pipeline.borrow().clone() else { return };
        self.idle.set(true);
        let _ = p.set_state(gst::State::Paused);
        self.stop_ticking();
        let me = Rc::downgrade(self);
        let token = self.host.timer(
            Duration::from_millis(250),
            Box::new(move || {
                let me = me.upgrade()?;
                if !me.idle.get() {
                    return None;
                }
                if me.frame.subscriber_count() == 0 {
                    return Some(Duration::from_millis(250));
                }
                me.idle.set(false);
                me.idle_check.borrow_mut().take();
                if me.wanted.get()
                    && let Some(p) = me.pipeline.borrow().as_ref()
                {
                    let _ = p.set_state(gst::State::Playing);
                }
                None
            }),
        );
        *self.idle_check.borrow_mut() = token;
    }

    fn wake_from_rest(&self) {
        self.idle.set(false);
        if let Some(t) = self.idle_check.borrow_mut().take() {
            self.host.remove(t);
        }
    }

    fn copy_instead(self: &Rc<Self>) {
        self.copying.set(true);
        let at = self.position.get_untracked().unwrap_or(0.0);
        let src = self.src.borrow().clone();
        self.close();
        if let Err(why) = self.open(&src) {
            self.state.set(State::Error);
            self.error.set(why);
        } else if at > 0.0 {
            self.seek(at, true);
        }
    }

    /// A frame where VA left it: its dmabuf brought in once (the pool hands
    /// the same buffers round), named by a new key, its sample held a few
    /// frames.
    fn show_dmabuf(&self, sample: gst::Sample) -> Result<(), String> {
        let pictures = self.host.pictures().ok_or("no renderer")?;
        let caps = sample.caps().ok_or("no caps")?;
        let info = gst_video::VideoInfoDmaDrm::from_caps(caps).map_err(|e| e.to_string())?;
        let structure = caps.structure(0).ok_or("no caps")?;
        let width = structure.get::<i32>("width").map_err(|e| e.to_string())? as u32;
        let height = structure.get::<i32>("height").map_err(|e| e.to_string())? as u32;
        let buffer = sample.buffer().ok_or("no buffer")?;
        if buffer.n_memory() != 1 {
            return Err(format!("{} memories", buffer.n_memory()));
        }
        let memory = buffer.peek_memory(0);
        let raw = memory
            .downcast_memory_ref::<gst_allocators::DmaBufMemory>()
            .map(|m| m.fd())
            .or_else(|| memory.downcast_memory_ref::<gst_allocators::FdMemory>().map(|m| m.fd()))
            .ok_or("not a dmabuf")?;
        // Safety: the sample, held below while the frame is shown, keeps
        // the memory and its fd open.
        let fd = unsafe { BorrowedFd::borrow_raw(raw) };
        let (stride, offset) = buffer
            .meta::<gst_video::VideoMeta>()
            .map_or((width * 4, 0), |m| (m.stride()[0] as u32, m.offset()[0] as u32));
        let offset = offset + memory.offset() as u32;
        let shape = (width, height, info.fourcc(), info.modifier());
        if self.shape.get() != Some(shape) {
            for (_, (id, _)) in self.imports.borrow_mut().drain() {
                pictures.drop_buffer(id);
                GONE.with(|g| g.borrow_mut().push(id));
            }
            self.shape.set(Some(shape));
        }
        let inode = rustix::fs::fstat(fd).map_err(|e| e.to_string())?.st_ino;
        let known = self.imports.borrow().get(&inode).cloned();
        let (id, own) = match known {
            Some(known) => known,
            None => {
                let id = next_id();
                let own = Rc::new(fd.try_clone_to_owned().map_err(|e| e.to_string())?);
                let dmabuf = genoma_render::external::Dmabuf {
                    fd: fd.try_clone_to_owned().map_err(|e| e.to_string())?,
                    width,
                    height,
                    fourcc: info.fourcc(),
                    modifier: info.modifier(),
                    stride,
                    offset,
                };
                pictures.bring(id, genoma_render::external::External::Dmabuf(dmabuf))?;
                self.imports.borrow_mut().insert(inode, (id, own.clone()));
                (id, own)
            }
        };
        let key = next_id();
        let before = self.key.replace(Some(key));
        pictures.name(key, id, before);
        let opaque = genoma_render::external::opaque(info.fourcc());
        STRAIGHT.with(|s| {
            let mut s = s.borrow_mut();
            if let Some(before) = before {
                s.remove(&before);
            }
            if opaque {
                let (fourcc, modifier) = (info.fourcc(), info.modifier());
                s.insert(key, Straight { buffer: id, fd: own, width, height, fourcc, modifier, stride, offset, held: Arc::new(sample.clone()) });
            }
        });
        let mut held = self.held.borrow_mut();
        held.push_back(sample);
        while held.len() > 3 {
            held.pop_front();
        }
        drop(held);
        if self.size.get_untracked() != Some((width, height)) {
            self.size.set((width, height));
        }
        let opaque = opaque as u8;
        self.frame.set(Some(format!("genoma:external/{key}/{opaque}/0,0,1,1/{width}x{height}")));
        Ok(())
    }

    /// The pipeline's state and length, read again.
    fn learn(self: &Rc<Self>) {
        let Some(p) = self.pipeline.borrow().clone() else { return };
        let audio = tracks_of(&p, "audio");
        if self.audio_tracks.get_untracked().as_ref() != Some(&audio) {
            self.audio_tracks.set(audio);
        }
        self.audio_track.set(p.property::<i32>("current-audio"));
        let text = tracks_of(&p, "text");
        if self.text_tracks.get_untracked().as_ref() != Some(&text) {
            self.text_tracks.set(text);
        }
        self.text_track.set(if self.text_on.get() { p.property::<i32>("current-text") } else { -1 });
        if self.duration.get_untracked().flatten().is_none()
            && let Some(d) = p.query_duration::<gst::ClockTime>()
        {
            self.duration.set(Some(seconds(d)));
        }
        let (_, now, pending) = p.state(gst::ClockTime::ZERO);
        if pending != gst::State::VoidPending {
            return;
        }
        if self.resume.get().is_some() {
            if now == gst::State::Paused
                && let Some(at) = self.resume.take()
            {
                self.seek(at, true);
                if let Some(src) = self.after.take()
                    && let Ok(uri) = uri_of(&src)
                    && let Ok(mut line) = self.shared.line.lock()
                {
                    line.next = Some((src, uri));
                }
                if self.wanted.get() {
                    let _ = p.set_state(gst::State::Playing);
                }
            }
            return;
        }
        let was = self.state.get_untracked().unwrap_or(State::Loading);
        if was == State::Error || was == State::Ended {
            return;
        }
        let state = match now {
            gst::State::Playing => State::Playing,
            // Resting unseen: still playing, as far as anyone asked.
            gst::State::Paused if self.idle.get() => State::Playing,
            gst::State::Paused => State::Paused,
            _ => return,
        };
        if was != state {
            self.state.set(state);
        }
        self.read_position();
        if state == State::Playing && !self.idle.get() { self.start_ticking() } else { self.stop_ticking() }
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
        if self.resume.get().is_some() {
            // Being opened again: it plays, or not, once it is there.
            self.state.set(if on { State::Playing } else { State::Paused });
            return;
        }
        let Some(p) = self.pipeline.borrow().clone() else { return };
        if self.idle.get() {
            // Resting unseen: it plays when shown, or stays paused.
            if !on {
                self.wake_from_rest();
                self.state.set(State::Paused);
            }
            return;
        }
        if on && self.state.get_untracked() == Some(State::Ended) {
            self.state.set(State::Loading);
            self.seek(0.0, false);
        }
        let _ = p.set_state(if on { gst::State::Playing } else { gst::State::Paused });
    }

    /// The length of one of the video's frames, seconds, from its stream.
    fn frame_length(&self) -> Option<f64> {
        let p = self.pipeline.borrow().clone()?;
        let pad = p.emit_by_name::<Option<gst::Pad>>("get-video-pad", &[&0i32])?;
        let caps = pad.current_caps()?;
        let rate = caps.structure(0)?.get::<gst::Fraction>("framerate").ok()?;
        (rate.numer() > 0 && rate.denom() > 0).then(|| rate.denom() as f64 / rate.numer() as f64)
    }

    /// `n` frames on (back, when negative), paused there.
    fn step(self: &Rc<Self>, n: i64) {
        let Some(length) = self.frame_length() else { return };
        if self.wanted.get() {
            self.set_playing(false);
        }
        let now = self.position.get_untracked().unwrap_or(0.0);
        let frame = (now / length).round() + n as f64;
        // A quarter into the frame: an exact seek shows the one it falls in.
        self.seek((frame.max(0.0) + 0.25) * length, true);
    }

    /// The frame shown, written to `path` as a PNG: decoded again in
    /// memory on a thread (a frame on the GPU cannot be read here), and
    /// `done` told, with what went wrong if anything did.
    fn still(&self, path: std::path::PathBuf, done: Option<mlua::Function>) -> mlua::Result<()> {
        let uri = uri_of(&self.src.borrow()).map_err(err)?;
        let at = self.position.get_untracked().unwrap_or(0.0);
        crate::io::off_loop(
            &self.host,
            &self.stop,
            "player-still",
            move || {
                let (w, h, data) = frame_at(&uri, Some(at))?;
                let image = image::RgbaImage::from_raw(w, h, data).ok_or("a frame of the wrong size")?;
                image.save_with_format(&path, image::ImageFormat::Png).map_err(|e| format!("{}: {e}", path.display()))
            },
            move |result| {
                if let Err(why) = &result {
                    log::warn!("g.player still: {why}");
                }
                if let Some(f) = done
                    && let Err(e) = f.call::<()>(result.err())
                {
                    log::error!("g.player still: {e}");
                }
            },
        )
    }

    /// The one heard, opened again at `at`: playbin, once given the next
    /// file, seeks in that one. Silent until it is there.
    fn take_back(self: &Rc<Self>, at: f64) {
        let src = self.src.borrow().clone();
        let (tags, duration, state) = (self.tags.get_untracked(), self.duration.get_untracked().flatten(), self.state.get_untracked());
        self.resume.set(Some(at));
        if let Err(why) = self.open(&src) {
            self.resume.set(None);
            self.state.set(State::Error);
            self.error.set(why);
            return;
        }
        // Nothing changed for who looks on.
        self.tags.set(tags.unwrap_or_default());
        self.duration.set(duration);
        self.position.set(at);
        self.state.set(state.unwrap_or(State::Loading));
    }

    fn seek(self: &Rc<Self>, at: f64, exact: bool) {
        let at = at.max(0.0);
        let at = self.duration.get_untracked().flatten().map_or(at, |d| at.min(d));
        if self.resume.get().is_some() {
            self.resume.set(Some(at));
            self.position.set(at);
            return;
        }
        let coming = self.shared.line.lock().ok().and_then(|mut l| l.coming.take());
        if let Some(src) = coming {
            // It is still what comes after, once this one is back: before,
            // a short file would ask for it again at once.
            *self.after.borrow_mut() = Some(src);
            self.take_back(at);
            return;
        }
        let Some(p) = self.pipeline.borrow().clone() else { return };
        let flags = gst::SeekFlags::FLUSH | if exact { gst::SeekFlags::ACCURATE } else { gst::SeekFlags::KEY_UNIT };
        let rate = self.rate.get_untracked().unwrap_or(1.0);
        let to = gst::ClockTime::from_nseconds((at * 1e9) as u64);
        if p.seek(rate, flags, gst::SeekType::Set, to, gst::SeekType::None, gst::ClockTime::NONE).is_ok() {
            self.clear_subtitle();
            if self.state.get_untracked() == Some(State::Ended) {
                self.state.set(if self.wanted.get() { State::Playing } else { State::Paused });
            }
            self.position.set(at);
        }
    }
}

impl Player {
    /// playbin's flags: subtitles (`text`) or none; on the GPU's way no
    /// converter of playbin's own before the sink (it works in memory, and
    /// frames would leave the GPU to come back).
    fn flags(&self, text: bool) -> String {
        let mut f = String::from("video+audio+soft-volume");
        if text {
            f.push_str("+text");
        }
        f.push_str(if self.gpu.get() { "+native-video" } else { "+deinterlace" });
        f
    }

    fn set_rate(self: &Rc<Self>, rate: f64) {
        let rate = if rate.is_finite() { rate.clamp(0.25, 4.0) } else { 1.0 };
        if self.rate.get_untracked() == Some(rate) {
            return;
        }
        self.rate.set(rate);
        let at = self.position.get_untracked().unwrap_or(0.0);
        if self.pipeline.borrow().is_some() {
            // Read again from where it is, at the new rate.
            if let Some(p) = self.pipeline.borrow().as_ref()
                && let Some(t) = p.query_position::<gst::ClockTime>()
            {
                self.seek(seconds(t), true);
                return;
            }
            self.seek(at, true);
        }
    }

    fn set_audio_track(&self, index: i32) {
        let Some(p) = self.pipeline.borrow().clone() else { return };
        let n: i32 = p.property("n-audio");
        if (0..n).contains(&index) {
            p.set_property("current-audio", index);
            self.audio_track.set(index);
        }
    }

    /// Subtitles off (-1) or the track of that index.
    fn set_text_track(&self, index: i32) {
        let Some(p) = self.pipeline.borrow().clone() else { return };
        let n: i32 = p.property("n-text");
        if index < 0 {
            self.text_on.set(false);
            p.set_property_from_str("flags", &self.flags(false));
            self.text_track.set(-1);
            self.clear_subtitle();
        } else if index < n {
            self.text_on.set(true);
            p.set_property_from_str("flags", &self.flags(true));
            p.set_property("current-text", index);
            self.text_track.set(index);
            self.clear_subtitle();
        }
    }

    /// A line shown until the next, or for as long as it lasts.
    fn show_subtitle(self: &Rc<Self>, line: String, lasts: Option<f64>) {
        if let Some(t) = self.subtitle_clear.borrow_mut().take() {
            self.host.remove(t);
        }
        if !self.text_on.get() {
            return;
        }
        self.subtitle.set(line);
        let rate = self.rate.get_untracked().unwrap_or(1.0).max(0.25);
        if let Some(lasts) = lasts.filter(|l| *l > 0.0) {
            let me = Rc::downgrade(self);
            let token = self.host.timer(
                Duration::from_secs_f64(lasts / rate),
                Box::new(move || {
                    if let Some(me) = me.upgrade() {
                        me.subtitle_clear.borrow_mut().take();
                        me.subtitle.set(String::new());
                    }
                    None
                }),
            );
            *self.subtitle_clear.borrow_mut() = token;
        }
    }

    fn clear_subtitle(&self) {
        if let Some(t) = self.subtitle_clear.borrow_mut().take() {
            self.host.remove(t);
        }
        if self.subtitle.get_untracked().is_some_and(|s| !s.is_empty()) {
            self.subtitle.set(String::new());
        }
    }
}

fn tracks_table(lua: &Lua, tracks: &[Track]) -> mlua::Result<Table> {
    let list = lua.create_table()?;
    for (i, t) in tracks.iter().enumerate() {
        let e = lua.create_table()?;
        e.set("index", i + 1)?;
        e.set("language", t.language.as_str())?;
        e.set("title", t.title.as_str())?;
        e.set("codec", t.codec.as_str())?;
        list.set(i + 1, e)?;
    }
    Ok(list)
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
        fields.add_field_function_set("muted", |_, ud: mlua::AnyUserData, on: bool| {
            let this = PlayerRef(ud.borrow::<PlayerRef>()?.0.clone());
            this.0.muted.set(on);
            if let Some(p) = this.0.pipeline.borrow().as_ref() {
                p.set_property("mute", on);
            }
            Ok(())
        });
        fields.add_field_method_get("volume", |_, this| Ok(this.0.volume.get()));
        fields.add_field_function_set("volume", |_, ud: mlua::AnyUserData, v: f64| {
            let this = PlayerRef(ud.borrow::<PlayerRef>()?.0.clone());
            let v = if v.is_finite() { v.clamp(0.0, 10.0) } else { 1.0 };
            this.0.volume.set(v);
            if let Some(p) = this.0.pipeline.borrow().as_ref() {
                p.set_property("volume", v);
            }
            Ok(())
        });
        fields.add_field_method_get("rate", |_, this| Ok(this.0.rate.get()));
        fields.add_field_function_set("rate", |_, ud: mlua::AnyUserData, r: f64| {
            let this = PlayerRef(ud.borrow::<PlayerRef>()?.0.clone());
            this.0.set_rate(r);
            Ok(())
        });
        // What the file says of itself.
        fields.add_field_method_get("tags", |lua, this| {
            let tags = this.0.tags.get();
            let t = lua.create_table()?;
            t.set("title", tags.title)?;
            t.set("artist", tags.artist)?;
            t.set("album", tags.album)?;
            t.set("album_artist", tags.album_artist)?;
            t.set("genre", tags.genre)?;
            t.set("track", tags.track)?;
            t.set("disc", tags.disc)?;
            t.set("year", tags.year)?;
            t.set("cover", tags.cover)?;
            Ok(t)
        });
        // Tracks as their tags name them, { index, language, title, codec },
        // from 1; the one heard (0 before any is known).
        fields.add_field_method_get("audio_tracks", |lua, this| tracks_table(lua, &this.0.audio_tracks.get()));
        fields.add_field_method_get("audio_track", |_, this| Ok(this.0.audio_track.get() + 1));
        fields.add_field_function_set("audio_track", |_, ud: mlua::AnyUserData, i: i32| {
            let this = PlayerRef(ud.borrow::<PlayerRef>()?.0.clone());
            this.0.set_audio_track(i - 1);
            Ok(())
        });
        // Subtitles: embedded, or a file beside the video named as it is;
        // subtitle_track 0 is off.
        fields.add_field_method_get("subtitle_tracks", |lua, this| tracks_table(lua, &this.0.text_tracks.get()));
        fields.add_field_method_get("subtitle_track", |_, this| Ok(this.0.text_track.get() + 1));
        fields.add_field_function_set("subtitle_track", |_, ud: mlua::AnyUserData, i: i32| {
            let this = PlayerRef(ud.borrow::<PlayerRef>()?.0.clone());
            this.0.set_text_track(i - 1);
            Ok(())
        });
        // The subtitle line due now, as text ("" between lines).
        fields.add_field_method_get("subtitle", |_, this| Ok(this.0.subtitle.get()));
        fields.add_field_method_get("loop", |_, this| Ok(this.0.looping.get()));
        fields.add_field_function_set("loop", |_, ud: mlua::AnyUserData, on: bool| {
            let this = PlayerRef(ud.borrow::<PlayerRef>()?.0.clone());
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
        // player:step(n): n frames on, or back, paused there.
        methods.add_function("step", |_, (ud, n): (mlua::AnyUserData, Option<i64>)| {
            let this = PlayerRef(ud.borrow::<PlayerRef>()?.0.clone());
            this.0.step(n.unwrap_or(1));
            Ok(())
        });
        // player:still(path, done): the frame shown, as a PNG; done(why?).
        methods.add_method("still", |_, this, (path, done): (String, Option<mlua::Function>)| this.0.still(crate::io::expand(&path), done));
        // player:open(src, { subtitles = path }): another video in the same
        // player.
        methods.add_method("open", |_, this, (src, with): (String, Option<Table>)| {
            let subtitles = with.map(|t| t.get::<Option<String>>("subtitles")).transpose()?.flatten().filter(|s| !s.is_empty());
            *this.0.subtitles.borrow_mut() = subtitles;
            this.0.resume.set(None);
            this.0.after.take();
            this.0.open(&src).map_err(err)
        });
        // player:queue(src): what plays after this one, nil for nothing.
        methods.add_method("queue", |_, this, src: Option<String>| {
            let next = src.map(|s| uri_of(&s).map(|uri| (s, uri))).transpose().map_err(err)?;
            if this.0.resume.get().is_some() {
                *this.0.after.borrow_mut() = next.map(|(src, _)| src);
                return Ok(());
            }
            if let Ok(mut line) = this.0.shared.line.lock() {
                line.next = next;
            }
            Ok(())
        });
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
        shared: Arc::new(Shared { inbox: Mutex::default(), line: Mutex::default(), wake }),
        stop: stop.clone(),
        buffer: next_id(),
        resume: Cell::new(None),
        after: RefCell::new(None),
        key: Cell::new(None),
        wanted: Cell::new(t.get::<Option<bool>>("playing")?.unwrap_or(true)),
        looping: Cell::new(t.get::<Option<bool>>("loop")?.unwrap_or(false)),
        failed: Cell::new(false),
        src: RefCell::default(),
        copying: Cell::new(false),
        imports: RefCell::default(),
        shape: Cell::new(None),
        held: RefCell::default(),
        background: t.get::<Option<bool>>("background")?.unwrap_or(false),
        idle: Cell::new(false),
        idle_check: RefCell::new(None),
        gpu: Cell::new(false),
        text_on: Cell::new(true),
        subtitles: RefCell::new(t.get::<Option<String>>("subtitles")?.filter(|s| !s.is_empty())),
        rate: Signal::new(t.get::<Option<f64>>("rate")?.filter(|r| r.is_finite()).unwrap_or(1.0).clamp(0.25, 4.0)),
        audio_tracks: Signal::new(Vec::new()),
        audio_track: Signal::new(-1),
        text_tracks: Signal::new(Vec::new()),
        tags: Signal::new(Tags::default()),
        text_track: Signal::new(-1),
        subtitle: Signal::new(String::new()),
        subtitle_clear: RefCell::new(None),
        ticking: RefCell::new(None),
        on_ended: t.get("on_ended")?,
        on_next: t.get("on_next")?,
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

/// `g.video { player = p, fit = "contain", view = { x, y, w, h, scale }, … }`:
/// an image node showing a player's frames or a g.picture. `fit` is contain
/// unless said. `view` (a table, or a function giving one) is the part
/// seen, fractions of the picture, and `scale` how many of the screen's
/// pixels one of the picture's takes there, which picks a g.picture's copy;
/// without it a box of numbers says it.
pub fn video(lua: &Lua, t: Table) -> mlua::Result<Table> {
    let p: mlua::AnyUserData = t.get("player").map_err(|_| err("g.video: player = g.player { … } or g.picture { … } is needed"))?;
    let still = p.is::<crate::picture::PictureRef>();
    if !still && !p.is::<PlayerRef>() {
        return Err(err("g.video: player is neither a g.player nor a g.picture"));
    }
    t.set("player", mlua::Value::Nil)?;
    let view: mlua::Value = t.get("view")?;
    t.set("view", mlua::Value::Nil)?;
    // A box of numbers: the scale it shows the whole picture at.
    let boxed = match (t.get::<mlua::Value>("width")?, t.get::<mlua::Value>("height")?) {
        (mlua::Value::Number(w), mlua::Value::Number(h)) => Some((w, h)),
        (mlua::Value::Integer(w), mlua::Value::Integer(h)) => Some((w as f64, h as f64)),
        _ => None,
    };
    let frame = lua.create_function(move |_, ()| {
        let (part, scale) = match &view {
            mlua::Value::Table(v) => seen(v)?,
            mlua::Value::Function(f) => match f.call::<mlua::Value>(())? {
                mlua::Value::Table(v) => seen(&v)?,
                _ => ([0.0, 0.0, 1.0, 1.0], None),
            },
            _ => ([0.0, 0.0, 1.0, 1.0], None),
        };
        if still {
            let picture = p.borrow::<crate::picture::PictureRef>()?.0.clone();
            let scale = scale.or_else(|| {
                let (w, h) = boxed?;
                let (pw, ph) = (picture.size_untracked().0 as f64 * part[2], picture.size_untracked().1 as f64 * part[3]);
                (pw > 0.0 && ph > 0.0).then(|| (w / pw).min(h / ph))
            });
            return Ok(picture.source(part, scale));
        }
        let frame = p.borrow::<PlayerRef>()?.0.frame.get();
        Ok(frame.map(|f| if part == [0.0, 0.0, 1.0, 1.0] { f } else { cropped(&f, part) }))
    })?;
    t.set("src", frame)?;
    if t.get::<mlua::Value>("fit")?.is_nil() {
        t.set("fit", "contain")?;
    }
    t.set("__kind", "image")?;
    Ok(t)
}

/// A view's part (x, y, w, h, kept inside the picture) and its scale.
fn seen(v: &Table) -> mlua::Result<([f64; 4], Option<f64>)> {
    let n = |k: &str, d: f64| -> mlua::Result<f64> { Ok(v.get::<Option<f64>>(k)?.filter(|x| x.is_finite()).unwrap_or(d)) };
    let w = n("w", 1.0)?.clamp(1e-6, 1.0);
    let h = n("h", 1.0)?.clamp(1e-6, 1.0);
    let x = n("x", 0.0)?.clamp(0.0, 1.0 - w);
    let y = n("y", 0.0)?.clamp(0.0, 1.0 - h);
    Ok(([x, y, w, h], v.get::<Option<f64>>("scale")?.filter(|s| s.is_finite() && *s > 0.0)))
}

/// A frame's source string cut to `part`: its corners and its size.
fn cropped(frame: &str, part: [f64; 4]) -> String {
    let mut pieces: Vec<&str> = frame.split('/').collect();
    let n = pieces.len();
    let Some((w, h)) = pieces.last().and_then(|s| s.split_once('x')).and_then(|(w, h)| Some((w.parse::<f64>().ok()?, h.parse::<f64>().ok()?))) else {
        return frame.to_owned();
    };
    let [x, y, pw, ph] = part;
    let corners = format!("{x},{y},{},{}", x + pw, y + ph);
    let size = format!("{}x{}", (w * pw).round().max(1.0), (h * ph).round().max(1.0));
    if n >= 2 {
        pieces[n - 2] = &corners;
        pieces[n - 1] = &size;
    }
    pieces.join("/")
}

/// A frame of a video file a tenth of the way in (the keyframe there),
/// upright, as tight RGBA rows: what its thumbnail shows
/// (`genoma thumbnail`). Decoded in memory: a thumbnailer runs in a
/// sandbox with no GPU, so VA's decoders are left aside.
pub fn still(path: &std::path::Path) -> Result<(u32, u32, Vec<u8>), String> {
    gst::init().map_err(|e| format!("GStreamer: {e}"))?;
    for feature in gst::Registry::get().features_by_plugin("va") {
        feature.set_rank(gst::Rank::NONE);
    }
    let path = path.canonicalize().map_err(|e| format!("{}: {e}", path.display()))?;
    let uri = gst::glib::filename_to_uri(&path, None).map_err(|e| e.to_string())?;
    frame_at(uri.as_str(), None)
}

/// The frame of the video at `uri` shown at `at` seconds (exactly), or a
/// tenth of the way in (the keyframe there), decoded in memory, upright.
fn frame_at(uri: &str, at: Option<f64>) -> Result<(u32, u32, Vec<u8>), String> {
    let caps = gst::Caps::builder("video/x-raw").field("format", "RGBA").field("pixel-aspect-ratio", gst::Fraction::new(1, 1)).build();
    let sink = gst_app::AppSink::builder().caps(&caps).sync(false).build();
    let playbin = gst::ElementFactory::make("playbin").property("uri", uri).build().map_err(|e| format!("no playbin: {e}"))?;
    playbin.set_property("video-sink", &sink);
    playbin.set_property_from_str("flags", "video");
    if let Ok(flip) = gst::ElementFactory::make("videoflip").property_from_str("video-direction", "auto").build() {
        playbin.set_property("video-filter", &flip);
    }
    let bus = playbin.bus().ok_or("no bus")?;
    let settle = || -> Result<(), String> {
        match bus.timed_pop_filtered(gst::ClockTime::from_seconds(8), &[gst::MessageType::AsyncDone, gst::MessageType::Error]) {
            Some(m) => match m.view() {
                gst::MessageView::Error(e) => Err(e.error().to_string()),
                _ => Ok(()),
            },
            None => Err("no frame in 8 s".into()),
        }
    };
    let result = (|| {
        playbin.set_state(gst::State::Paused).map_err(|_| "it could not be opened".to_string())?;
        settle()?;
        let length = playbin.query_duration::<gst::ClockTime>().filter(|d| d.nseconds() > 0);
        let (to, flags) = match (at, length) {
            (Some(at), _) => (Some(gst::ClockTime::from_nseconds((at.max(0.0) * 1e9) as u64)), gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE),
            (None, Some(length)) => (Some(gst::ClockTime::from_nseconds(length.nseconds() / 10)), gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT),
            (None, None) => (None, gst::SeekFlags::empty()),
        };
        if let Some(to) = to
            && playbin.seek_simple(flags, to).is_ok()
        {
            settle()?;
        }
        let sample = sink.try_pull_preroll(gst::ClockTime::from_seconds(8)).ok_or("no frame")?;
        let caps = sample.caps().ok_or("no caps")?;
        let info = gst_video::VideoInfo::from_caps(caps).map_err(|e| e.to_string())?;
        let buffer = sample.buffer().ok_or("no buffer")?;
        let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info).map_err(|e| e.to_string())?;
        let (width, height) = (frame.width(), frame.height());
        let stride = frame.plane_stride()[0] as usize;
        let plane = frame.plane_data(0).map_err(|e| e.to_string())?;
        let row = width as usize * 4;
        let mut data = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            data.extend_from_slice(plane.get(y * stride..y * stride + row).ok_or("short frame")?);
        }
        Ok((width, height, data))
    })();
    let _ = playbin.set_state(gst::State::Null);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subtitle_line_loses_its_markup() {
        assert_eq!(plain("First <i>line</i>"), "First line");
        assert_eq!(plain("<b>Tom &amp; Jerry</b> &lt;3\n"), "Tom & Jerry <3");
        assert_eq!(plain("  plain  "), "plain");
    }

    #[test]
    fn subtitles_are_found_beside_their_video() {
        let dir = std::env::temp_dir().join(format!("genoma-subs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("film.mkv");
        std::fs::write(&video, b"").unwrap();
        assert_eq!(subtitles_beside(video.to_str().unwrap()), None);
        std::fs::write(dir.join("film.srt"), b"").unwrap();
        let found = subtitles_beside(video.to_str().unwrap()).expect("film.srt");
        assert!(found.starts_with("file://") && found.ends_with("film.srt"), "{found}");
        assert_eq!(subtitles_beside("https://example.org/film.mkv"), None, "not looked for beside a URI");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_song_says_what_it_is_in_parts() {
        gst::init().unwrap();
        let mut first = gst::TagList::new();
        {
            let t = first.get_mut().unwrap();
            t.add::<gst::tags::Title>(&" Spores ", gst::TagMergeMode::Append);
            t.add::<gst::tags::Artist>(&"", gst::TagMergeMode::Append);
            t.add::<gst::tags::TrackNumber>(&3, gst::TagMergeMode::Append);
        }
        let mut second = gst::TagList::new();
        second.get_mut().unwrap().add::<gst::tags::Artist>(&"Mycelia", gst::TagMergeMode::Append);
        let all = Tags::of(&first, false).with(Tags::of(&second, false));
        assert_eq!(all, Tags { title: Some("Spores".into()), artist: Some("Mycelia".into()), track: Some(3), ..Tags::default() });
    }

    #[test]
    fn a_cover_is_kept_only_when_it_is_a_picture() {
        assert!(cover_file("text/uri-list", b"https://example.org/a.jpg").is_err());
    }

    #[test]
    fn an_orientation_tag_is_undone() {
        assert_eq!(direction_of("rotate-90"), "90r");
        assert_eq!(direction_of("rotate-270"), "90l");
        assert_eq!(direction_of("flip-rotate-0"), "horiz");
        assert_eq!(direction_of("rotate-0"), "identity");
    }
}
