//! The Genoma runtime (PRD §4):
//!
//!     genoma <interface directory> [entry]
//!                                      run the interface, from `shell.luau`
//!                                      or another entry point in it
//!     genoma probe                     print every service as it changes, no UI
//!     genoma types                     print the Luau definitions of the nodes
//!     genoma ipc <target> <function> …  call into the running interface
//!     genoma crash [list]              the last crash report, or all of them
//!
//! `run` loads `shell.luau` from the directory, opens its surface on the
//! compositor, and keeps it true: a signal that changes re-runs the bindings
//! that read it, a binding that changes a property damages the surface, and a
//! damaged surface asks the compositor for one frame. Saving a file in the
//! directory reloads the interface in place.

mod access;
mod check;
mod new;
mod snapshot;
mod docs;
mod ipc;
mod modules;
mod wayland;

use std::{
    cell::{Cell, RefCell},
    io::Read,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use genoma_core::reactive::Effect;
use genoma_render::{Renderer, cosmic_text::FontSystem};
use genoma_script::{Script, Services};
use genoma_services::{bus::Bus, clock::Clock, compositor::Compositor, niri::Niri, vitals::{self, Vitals}};
use notify::Watcher;
use smithay_client_toolkit::reexports::{
    calloop::{
        EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken,
        channel::{Event as ChannelEvent, channel},
        generic::Generic,
        timer::{TimeoutAction, Timer},
    },
    calloop_wayland_source::WaylandSource,
};

/// glibc gives each thread that allocates an arena of its own, up to eight
/// a core, and keeps what each freed: Bioma ran with sixteen, and grew from
/// about 230 MB at start to 380 over a day (the image decoders, a wallpaper
/// of tens of megabytes each). With two, measured over runs: about 190 MB
/// at start and 210 after its theme cell, against 230 and 290. Set before
/// any thread starts, unless MALLOC_ARENA_MAX already says.
///
/// And a large block goes back to the system when it is freed. Left alone,
/// glibc takes the first one freed as a sign of more to come, and makes the
/// next, up to 32 MB, in the heap, which keeps them: on Stroma, where the
/// pictures are written out to be sent, Bioma held 89 MB of heap, most of it
/// free. Only the trim, higher than glibc's own, spares a call a frame.
fn bound_malloc() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if std::env::var_os("MALLOC_MMAP_THRESHOLD_").is_none() {
        // SAFETY: as below.
        unsafe {
            libc::mallopt(libc::M_MMAP_THRESHOLD, 1 << 20);
            libc::mallopt(libc::M_TRIM_THRESHOLD, 4 << 20);
        }
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
        // SAFETY: mallopt changes the allocator's settings; nothing else runs
        // yet, so no allocation is under way in another thread.
        unsafe {
            libc::mallopt(libc::M_ARENA_MAX, 2);
        }
    }
}

/// `genoma thumbnail IN OUT SIZE`: the thumbnail of a video (a frame a
/// tenth of the way in) or of a picture Genoma reads (HEIC, AVIF, JPEG XL,
/// TIFF…), upright, fitted into SIZE pixels and written to OUT as a PNG.
/// What `@genoma/thumbnails` runs, sandboxed, for those types.
fn thumbnail(args: Vec<String>) {
    let [input, output, size] = args.as_slice() else { fail("genoma thumbnail <file> <out.png> <size>") };
    let side: u32 = size.parse().unwrap_or(256).clamp(16, 2048);
    let path = std::path::Path::new(input);
    let image = if genoma_picture::kind(path).is_some_and(|k| !matches!(k, genoma_picture::Kind::Svg)) {
        genoma_picture::read(path, Some(side)).unwrap_or_else(|e| fail(&format!("genoma thumbnail {input}: {e}")))
    } else {
        let (w, h, data) = genoma_script::video::still(path).unwrap_or_else(|e| fail(&format!("genoma thumbnail {input}: {e}")));
        let frame = image::RgbaImage::from_raw(w, h, data).unwrap_or_else(|| fail("genoma thumbnail: a frame of the wrong size"));
        let k = (side as f32 / w.max(h) as f32).min(1.0);
        let (tw, th) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
        image::imageops::thumbnail(&frame, tw, th)
    };
    if let Err(e) = image.save_with_format(output, image::ImageFormat::Png) {
        fail(&format!("genoma thumbnail {output}: {e}"));
    }
}

fn main() {
    bound_malloc();
    let logger = env_logger::Builder::from_env(env_logger::Env::new().filter_or("GENOMA_LOG", "info,zbus=warn,tracing=warn,rawler=error")).build();
    log::set_max_level(logger.filter());
    // The last lines are kept for a crash report. For as long as the program.
    let _ = log::set_logger(Box::leak(Box::new(genoma_crash::Tee(logger))));
    let name = take_name();
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        Some("types") => {
            if let Err(e) = docs::types(std::env::args().nth(2).map(PathBuf::from).as_deref()) {
                fail(&format!("genoma types: {e}"));
            }
        }
        Some("reference") => print!("{}", docs::reference()),
        Some("new") => match std::env::args().nth(2) {
            Some(dir) => {
                if let Err(e) = new::make(std::path::Path::new(&dir)) {
                    fail(&format!("genoma new: {e}"));
                }
            }
            None => fail("genoma new <directory>: where the new shell goes"),
        },
        Some("snapshot") => std::process::exit(snapshot::run(std::env::args().skip(2).collect())),
        Some("check") => std::process::exit(check::run(std::env::args().nth(2).map(PathBuf::from).as_deref())),
        Some("spectrum") => spectrum_command(std::env::args().skip(2).collect()),
        Some("probe") => probe(),
        Some("thumbnail") => thumbnail(std::env::args().skip(2).collect()),
        Some("pam") => pam_check(std::env::args().nth(2), std::env::args().nth(3)),
        Some("polkit-test") => polkit_test(),
        Some("ipc") => ipc::call(std::env::args().skip(2).collect()),
        Some("crash") => crash_command(std::env::args().skip(2).collect()),
        Some("module") => std::process::exit(modules::run(std::env::args().skip(2).collect())),
        other => run(PathBuf::from(other.unwrap_or("examples/clock")), std::env::args().nth(2), &name),
    }
}

/// `genoma crash [list]` (genoma_crash::command).
fn crash_command(args: Vec<String>) {
    if let Err(e) = genoma_crash::command(&args, None) {
        fail(&format!("genoma crash: {e}"));
    }
}

/// The process goes by what it was started as: a shell started with
/// `exec -a bioma genoma …` is `bioma` to ps, top and pgrep, not the
/// toolkit it runs on. Genoma is the toolkit; what it runs is the program.
/// The threads Genoma makes keep their own names (genoma-render, …).
/// Returns it.
fn take_name() -> String {
    let ours = || "genoma".to_owned();
    let Some(first) = std::env::args_os().next() else { return ours() };
    let path = PathBuf::from(first);
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return ours() };
    if name.is_empty() || name == "genoma" {
        return ours();
    }
    // The kernel keeps fifteen bytes of it.
    let short: String = name.chars().take(15).collect();
    if let Ok(name) = std::ffi::CString::new(short) {
        let _ = rustix::thread::set_name(&name);
    }
    name.to_owned()
}

fn fail(message: &str) -> ! {
    log::error!("{message}");
    std::process::exit(1);
}

/// The services, before anything depends on them.
pub(crate) fn services() -> (Services, Streams) {
    // niri's own service only under niri; the compositor's under any.
    let (niri, stream) = match std::env::var_os("NIRI_SOCKET").map(|_| Niri::connect()) {
        Some(Ok((niri, stream))) => (Some(Rc::new(niri)), Some(stream)),
        Some(Err(e)) => {
            log::warn!("niri: {e}");
            (None, None)
        }
        None => (None, None),
    };
    // The standard protocols where no IPC is known, or when asked for.
    let wanted = std::env::var("GENOMA_COMPOSITOR").ok();
    let (compositor, compositor_stream) = match wanted.as_deref().map_or_else(Compositor::connect, |w| match w {
        "wayland" => Err(std::io::Error::other("the protocols asked for")),
        _ => Compositor::connect(),
    }) {
        Ok((c, stream)) => {
            log::info!("compositor: {}", c.name());
            (Some(Rc::new(c)), Some(stream))
        }
        Err(e) => {
            log::info!("compositor: {e}; the standard protocols instead");
            (Some(Rc::new(Compositor::wayland())), None)
        }
    };
    let streams = Streams { niri: stream, compositor: compositor_stream };
    (Services { clock: Rc::new(Clock::new()), niri, compositor, vitals: Rc::new(Vitals::new()), power: Rc::default(), network: Rc::default(), media: Rc::default(), audio: Rc::default(), bluetooth: Rc::default(), toplevels: Rc::default(), displays: Rc::default(), gamma: Rc::default(), capture: Rc::default(), idle: Rc::default(), lock: Rc::default(), tray: Rc::default(), polkit: Rc::default(), notifications: Rc::default(), clipboard: Rc::default(), apps: Rc::default(), session: Rc::default(), spectrum: Rc::default(), brightness: Rc::default(), drives: Rc::default(), processes: Rc::default(), shares: Rc::default(), accounts: Rc::default(), portal: Rc::default(), localsend: Rc::default(), gamepad: Rc::default(), typing: Rc::default() }, streams)
}

/// The event streams opened with the services, read once required.
struct Streams {
    niri: Option<UnixStream>,
    compositor: Option<UnixStream>,
}

/// Reads a newline-delimited event stream on the loop, handing each line on.
fn read_lines<D: 'static>(handle: &LoopHandle<'static, D>, name: &'static str, stream: UnixStream, mut each: impl FnMut(&str) + 'static) {
    stream.set_nonblocking(true).expect("nonblocking");
    let mut pending = Vec::new();
    handle
        .insert_source(Generic::new(stream, Interest::READ, Mode::Level), move |_, stream, _| {
            let mut chunk = [0u8; 16384];
            loop {
                // Safety: only reading from the stream calloop holds.
                match unsafe { stream.get_mut() }.read(&mut chunk) {
                    Ok(0) => {
                        log::warn!("{name} closed the event stream");
                        return Ok(PostAction::Remove);
                    }
                    Ok(n) => pending.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e),
                }
            }
            while let Some(end) = pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                each(&String::from_utf8_lossy(&line));
            }
            Ok(PostAction::Continue)
        })
        .expect("event stream source");
}

/// `genoma spectrum` as a child, its lines read into the service; the
/// child and the source, to stop them.
fn start_spectrum<D: 'static>(
    handle: &LoopHandle<'static, D>,
    spectrum: Rc<genoma_services::spectrum::Spectrum>,
) -> Option<(std::process::Child, RegistrationToken)> {
    let exe = std::env::current_exe().ok()?;
    let mut command = std::process::Command::new(exe);
    command.arg("spectrum").stdout(std::process::Stdio::piped()).stdin(std::process::Stdio::null());
    if spectrum.input.get() {
        command.args(["--source", "input"]);
    }
    let imaging = spectrum.imaging.get_untracked() == Some(true);
    if imaging {
        command.arg("--imaging");
    }
    spectrum.imaging_running.set(imaging);
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("spectrum: {e}");
            return None;
        }
    };
    let stdout = child.stdout.take()?;
    let _ = rustix::fs::fcntl_setfl(&stdout, rustix::fs::OFlags::NONBLOCK);
    let mut pending = Vec::new();
    let token = handle
        .insert_source(Generic::new(stdout, Interest::READ, Mode::Level), move |_, out, _| {
            let mut chunk = [0u8; 16384];
            loop {
                // Safety: only reading from the pipe calloop holds.
                match unsafe { out.get_mut() }.read(&mut chunk) {
                    Ok(0) => return Ok(PostAction::Remove),
                    Ok(n) => pending.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e),
                }
            }
            // Only the newest frame matters: older ones are already late.
            let mut last = None;
            while let Some(end) = pending.iter().position(|&b| b == b'\n') {
                last = Some(pending.drain(..=end).collect::<Vec<u8>>());
            }
            if let Some(line) = last {
                spectrum.line(&String::from_utf8_lossy(&line));
            }
            Ok(PostAction::Continue)
        })
        .ok()?;
    Some((child, token))
}

/// `genoma spectrum [--bands N] [--fps N] [--gain F] [--source output|input]`.
fn spectrum_command(args: Vec<String>) {
    let mut options = genoma_services::spectrum::Options::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().unwrap_or_else(|| fail(&format!("genoma spectrum: {arg} wants a value")));
        match arg.as_str() {
            "--bands" => options.bands = value().parse::<usize>().unwrap_or(64).clamp(1, 256),
            "--fps" => options.fps = value().parse::<u32>().unwrap_or(60).clamp(1, 240),
            "--gain" => options.gain = value().parse::<f32>().unwrap_or(1.0).clamp(0.1, 10.0),
            "--source" => options.input = value() == "input",
            "--imaging" => options.imaging = true,
            other => fail(&format!("genoma spectrum: unknown option {other}")),
        }
    }
    genoma_services::spectrum::run(options);
}

/// Starts the source of each service an interface asked for and that is not
/// running yet: a reload that requires a new service gets it.
pub(crate) struct Sources {
    services: Services,
    streams: Streams,
    /// The D-Bus thread, started with the first service that needs it.
    bus: Option<Bus>,
    started: Vec<&'static str>,
}

impl Sources {
    pub(crate) fn start<D: 'static>(&mut self, wants: impl Fn(&str) -> bool, handle: &LoopHandle<'static, D>) {
        for service in
            ["clock", "vitals", "processes", "niri", "compositor", "power", "network", "media", "audio", "bluetooth", "tray", "polkit", "notifications", "session", "spectrum", "brightness", "drives", "shares", "accounts", "portal", "localsend"]
        {
            if !wants(service) || self.started.contains(&service) {
                continue;
            }
            self.started.push(service);
            match service {
                "clock" => {
                    let clock = self.services.clock.clone();
                    handle
                        .insert_source(Timer::from_duration(Clock::until_next_second()), move |_, _, _| {
                            clock.tick();
                            TimeoutAction::ToDuration(Clock::until_next_second())
                        })
                        .expect("clock timer");
                }
                "vitals" => {
                    // Read on a thread of its own: a drive's sensor can take
                    // tens of milliseconds, and on the loop it stalled every
                    // animation every two seconds. The loop only applies it.
                    let vitals = self.services.vitals.clone();
                    let Some(mut sampler) = vitals.take_sampler() else { continue };
                    let (post, readings) = channel();
                    handle
                        .insert_source(readings, move |event, _, _| {
                            if let ChannelEvent::Msg(reading) = event {
                                vitals.apply(reading);
                            }
                        })
                        .expect("vitals channel");
                    std::thread::Builder::new()
                        .name("vitals".into())
                        .spawn(move || {
                            loop {
                                std::thread::sleep(vitals::INTERVAL);
                                if post.send(sampler.read()).is_err() {
                                    break;
                                }
                            }
                        })
                        .expect("vitals thread");
                }
                "processes" => {
                    let processes = self.services.processes.clone();
                    let (post, lists) = channel();
                    handle
                        .insert_source(lists, move |event, _, _| {
                            if let ChannelEvent::Msg(list) = event {
                                processes.apply(list);
                            }
                        })
                        .expect("processes channel");
                    // Parked until the interface watches.
                    self.services.processes.start(post);
                }
                "power" => {
                    let Some(bus) = self.bus() else { continue };
                    let power = self.services.power.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                power.apply(update);
                            }
                        })
                        .expect("power channel");
                    self.services.power.start(&bus, post);
                }
                "network" => {
                    let Some(bus) = self.bus() else { continue };
                    let network = self.services.network.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                network.apply(update);
                            }
                        })
                        .expect("network channel");
                    self.services.network.start(&bus, post);
                }
                "media" => {
                    let Some(bus) = self.bus() else { continue };
                    let media = self.services.media.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                media.apply(update);
                            }
                        })
                        .expect("media channel");
                    self.services.media.start(&bus, post);
                }
                "audio" => {
                    // Its own thread, PipeWire's loop: no bus needed.
                    let audio = self.services.audio.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                audio.apply(update);
                            }
                        })
                        .expect("audio channel");
                    self.services.audio.start(post);
                }
                "bluetooth" => {
                    let Some(bus) = self.bus() else { continue };
                    let bluetooth = self.services.bluetooth.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                bluetooth.apply(update);
                            }
                        })
                        .expect("bluetooth channel");
                    self.services.bluetooth.start(&bus, post);
                }
                "tray" => {
                    let Some(bus) = self.bus() else { continue };
                    let tray = self.services.tray.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                tray.apply(update);
                            }
                        })
                        .expect("tray channel");
                    self.services.tray.start(&bus, post);
                }
                "polkit" => {
                    let Some(bus) = self.bus() else { continue };
                    let polkit = self.services.polkit.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                polkit.apply(update);
                            }
                        })
                        .expect("polkit channel");
                    // The session's agent: one per session, so it fails
                    // while another (Bioma's) holds it, and says so.
                    // GENOMA_POLKIT_PROCESS=<pid> registers it for that one
                    // process instead, as `pkttyagent --process` does: a
                    // test of the interface beside the session's agent.
                    let subject = std::env::var("GENOMA_POLKIT_PROCESS")
                        .ok()
                        .and_then(|pid| pid.parse().ok())
                        .map_or(genoma_services::polkit::Subject::Session, genoma_services::polkit::Subject::Process);
                    self.services.polkit.start(&bus, post, subject);
                }
                "notifications" => {
                    let Some(bus) = self.bus() else { continue };
                    let notifications = self.services.notifications.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                notifications.apply(update);
                            }
                        })
                        .expect("notifications channel");
                    self.services.notifications.start(&bus, post);
                }
                "compositor" => {
                    let (Some(c), Some(stream)) = (self.services.compositor.clone(), self.streams.compositor.take()) else {
                        continue;
                    };
                    read_lines(handle, "the compositor", stream, move |line| c.line(line));
                }
                // Read when asked, nothing to drive.
                "apps" => {}
                // `genoma spectrum` run while somebody holds it.
                "spectrum" => {
                    let spectrum = self.services.spectrum.clone();
                    let handle = handle.clone();
                    let running: Rc<RefCell<Option<(std::process::Child, RegistrationToken)>>> = Rc::default();
                    genoma_core::reactive::detached(|| {
                        Effect::new(move || {
                            let wanted = spectrum.wanted.get();
                            // The image asked for or let go: the capture
                            // starts again with or without it.
                            let imaging = spectrum.imaging.get();
                            let mut now = running.borrow_mut();
                            let stale = now.is_some() && spectrum.imaging_running.get() != imaging;
                            if (!wanted || stale) && let Some((mut child, token)) = now.take() {
                                handle.remove(token);
                                let _ = child.kill();
                                let _ = child.wait();
                            }
                            if wanted && now.is_none() {
                                *now = start_spectrum(&handle, spectrum.clone());
                            }
                        });
                    });
                }
                "brightness" => {
                    let brightness = self.services.brightness.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                brightness.apply(update);
                            }
                        })
                        .expect("brightness channel");
                    let bus = self.bus();
                    self.services.brightness.start(bus, post);
                }
                "drives" => {
                    let Some(bus) = self.bus() else { continue };
                    let drives = self.services.drives.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                drives.apply(update);
                            }
                        })
                        .expect("drives channel");
                    self.services.drives.start(&bus, post);
                }
                "localsend" => {
                    // Its threads post here; the network is touched only
                    // once the interface starts it.
                    let localsend = self.services.localsend.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                localsend.apply(update);
                            }
                        })
                        .expect("localsend channel");
                    self.services.localsend.connect(post);
                }
                "shares" => {
                    let Some(bus) = self.bus() else { continue };
                    let shares = self.services.shares.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                shares.apply(update);
                            }
                        })
                        .expect("shares channel");
                    self.services.shares.start(&bus, post);
                }
                "portal" => {
                    let Some(bus) = self.bus() else { continue };
                    let portal = self.services.portal.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                portal.apply(update);
                            }
                        })
                        .expect("portal channel");
                    self.services.portal.start(&bus, post);
                }
                "accounts" => {
                    let Some(bus) = self.bus() else { continue };
                    let accounts = self.services.accounts.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                accounts.apply(update);
                            }
                        })
                        .expect("accounts channel");
                    self.services.accounts.start(&bus, post);
                }
                "session" => {
                    let Some(bus) = self.bus() else { continue };
                    let session = self.services.session.clone();
                    let (post, updates) = channel();
                    handle
                        .insert_source(updates, move |event, _, _| {
                            if let ChannelEvent::Msg(update) = event {
                                session.apply(update);
                            }
                        })
                        .expect("session channel");
                    self.services.session.start(&bus, post);
                }
                _ => {
                    let (Some(niri), Some(stream)) = (self.services.niri.clone(), self.streams.niri.take()) else {
                        continue;
                    };
                    read_lines(handle, "niri", stream, move |line| niri.line(line));
                }
            }
        }
    }
}

impl Sources {
    fn bus(&mut self) -> Option<Bus> {
        if self.bus.is_none() {
            match Bus::shared() {
                Ok(bus) => self.bus = Some(bus),
                Err(e) => log::warn!("no bus thread: {e}"),
            }
        }
        self.bus.clone()
    }
}

/// The loop, as the script's building blocks see it (PRD §9.2).
pub(crate) struct LoopHost<D: 'static>(LoopHandle<'static, D>, Arc<Mutex<FontSystem>>, Option<genoma_render::Pictures>);

impl<D: 'static> genoma_script::io::Host for LoopHost<D> {
    fn pictures(&self) -> Option<genoma_render::Pictures> {
        self.2.clone()
    }

    fn fonts(&self) -> Option<genoma_render::Fonts> {
        Some(self.1.clone())
    }

    fn timer(&self, after: Duration, mut tick: Box<dyn FnMut() -> Option<Duration>>) -> Option<RegistrationToken> {
        self.0
            .insert_source(Timer::from_duration(after), move |_, _, _| match tick() {
                Some(next) => TimeoutAction::ToDuration(next),
                None => TimeoutAction::Drop,
            })
            .map_err(|e| log::error!("timer: {e}"))
            .ok()
    }

    fn readable(&self, fd: OwnedFd, mut ready: Box<dyn FnMut(BorrowedFd<'_>) -> bool>) -> Option<RegistrationToken> {
        self.0
            .insert_source(Generic::new(fd, Interest::READ, Mode::Level), move |_, fd, _| {
                Ok(if ready(fd.as_fd()) { PostAction::Continue } else { PostAction::Remove })
            })
            .map_err(|e| log::error!("readable: {e}"))
            .ok()
    }

    fn remove(&self, token: RegistrationToken) {
        self.0.remove(token);
    }

    fn channel(
        &self,
        mut deliver: Box<dyn FnMut(genoma_script::dbus::Delivery)>,
    ) -> Option<smithay_client_toolkit::reexports::calloop::channel::Sender<genoma_script::dbus::Delivery>> {
        let (sender, receiver) = channel();
        self.0
            .insert_source(receiver, move |event, _, _| {
                if let ChannelEvent::Msg(delivery) = event {
                    deliver(delivery);
                }
            })
            .map_err(|e| log::error!("channel: {e}"))
            .ok()?;
        Some(sender)
    }

    fn measure(&self, text: &str, size: f32, style: &genoma_scene::TextStyle<'_>) -> f32 {
        let mut fonts = self.1.lock().unwrap();
        genoma_scene::measure_text(&mut fonts, text, size, style)
    }

    fn measure_wrapped(
        &self,
        text: &str,
        size: f32,
        style: &genoma_scene::TextStyle<'_>,
        width: f32,
        runs: &[genoma_scene::TextRun],
    ) -> f32 {
        let mut fonts = self.1.lock().unwrap();
        genoma_scene::measure_wrapped(&mut fonts, text, size, style, width, runs)
    }
}

/// `genoma pam <service> [directory]`: one authentication of the current
/// user against a PAM service (a shell's lock screen ships its own, as
/// Bioma's `bioma-lock` in `assets/pam`), the answers read from the terminal
/// without echo, and only the outcome printed.
fn pam_check(service: Option<String>, directory: Option<String>) {
    use genoma_services::pam::{Event, authenticate};
    let Some(service) = service else {
        eprintln!("usage: genoma pam <service> [directory]");
        std::process::exit(2);
    };
    let user = std::env::var("USER").unwrap_or_default();
    let (answers, receiver) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    let mut events = |event: Event| match event {
        Event::Prompt { message, echo } => {
            eprint!("{message}");
            let stdin = rustix::stdio::stdin();
            // Without echo for a secret, when there is a terminal to ask.
            let saved = rustix::termios::tcgetattr(stdin).ok();
            if let (Some(t), false) = (&saved, echo) {
                let mut quiet = t.clone();
                quiet.local_modes.remove(rustix::termios::LocalModes::ECHO);
                let _ = rustix::termios::tcsetattr(stdin, rustix::termios::OptionalActions::Now, &quiet);
            }
            let mut line = String::new();
            let read = std::io::stdin().read_line(&mut line);
            if let (Some(t), false) = (&saved, echo) {
                let _ = rustix::termios::tcsetattr(stdin, rustix::termios::OptionalActions::Now, t);
                eprintln!();
            }
            let _ = answers.send(read.ok().map(|_| line.trim_end_matches(['\n', '\r']).to_owned()));
        }
        Event::Message { message, error } => eprintln!("{}{message}", if error { "error: " } else { "" }),
        Event::Done(outcome) => println!("pam {service} for {user}: {} in {:.1} s", outcome.name(), started.elapsed().as_secs_f64()),
    };
    authenticate(&service, directory.as_deref(), &user, &mut events, &receiver);
}

/// A line from the terminal, without echo unless `echo`.
fn ask(prompt: &str, echo: bool) -> Option<String> {
    eprint!("{prompt}");
    let stdin = rustix::stdio::stdin();
    let saved = rustix::termios::tcgetattr(stdin).ok();
    if let (Some(t), false) = (&saved, echo) {
        let mut quiet = t.clone();
        quiet.local_modes.remove(rustix::termios::LocalModes::ECHO);
        let _ = rustix::termios::tcsetattr(stdin, rustix::termios::OptionalActions::Now, &quiet);
    }
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    if let (Some(t), false) = (&saved, echo) {
        let _ = rustix::termios::tcsetattr(stdin, rustix::termios::OptionalActions::Now, t);
        eprintln!();
    }
    // At the end of the input, nothing: an empty answer would count as a
    // wrong one.
    match read {
        Ok(n) if n > 0 => Some(line.trim_end_matches(['\n', '\r']).to_owned()),
        _ => None,
    }
}

/// `genoma polkit-test`: the agent, registered for one process of its own
/// (a `sleep`), answers polkit's request for that process, the password read
/// from the terminal. The session's agent (Bioma's) is not touched.
fn polkit_test() {
    use genoma_services::polkit::{Polkit, Subject, Update};
    let mut subject = std::process::Command::new("sleep").arg("120").spawn().expect("sleep");
    let pid = subject.id();
    let bus = Bus::shared().expect("bus thread");
    let polkit = Rc::new(Polkit::default());
    let mut event_loop: EventLoop<()> = EventLoop::try_new().expect("event loop");
    let handle = event_loop.handle();
    let signal = event_loop.get_signal();
    let (post, updates) = channel();
    let (checked, check_results) = channel::<Option<i32>>();
    let p = polkit.clone();
    let stop_now = signal.clone();
    handle
        .insert_source(updates, move |event, _, _| {
            let ChannelEvent::Msg(update) = event else { return };
            match &update {
                Update::Registered(Ok(())) if std::env::var_os("GENOMA_POLKIT_REGISTER_ONLY").is_some() => {
                    println!("agent registered for process {pid}");
                    stop_now.stop();
                }
                Update::Registered(Ok(())) => {
                    eprintln!("agent registered for process {pid}; asking polkit for org.freedesktop.policykit.exec");
                    let checked = checked.clone();
                    std::thread::spawn(move || {
                        let status = std::process::Command::new("pkcheck")
                            .args(["--action-id", "org.freedesktop.policykit.exec", "--process", &pid.to_string(), "--allow-user-interaction"])
                            .status();
                        let _ = checked.send(status.ok().and_then(|s| s.code()));
                    });
                }
                Update::Registered(Err(e)) => eprintln!("could not register: {e}"),
                Update::Request(r) => {
                    eprintln!("{}{}", r.message, if r.failed { "\n(wrong, again)" } else { "" });
                    if !r.info.is_empty() {
                        eprintln!("{}", r.info);
                    }
                    match ask(&format!("{} for {}: ", r.prompt.trim_end_matches([' ', ':']), r.user), r.echo) {
                        Some(answer) => p.respond(&r.cookie, answer),
                        None => p.cancel(&r.cookie),
                    }
                }
                Update::Done { success, .. } => eprintln!("agent: {}", if *success { "authenticated" } else { "cancelled" }),
            }
            p.apply(update);
        })
        .expect("polkit channel");
    let stop = signal.clone();
    handle
        .insert_source(check_results, move |event, _, _| {
            if let ChannelEvent::Msg(code) = event {
                println!(
                    "pkcheck: {}",
                    match code {
                        Some(0) => "authorized".to_string(),
                        Some(c) => format!("not authorized (exit {c})"),
                        None => "did not run".to_string(),
                    }
                );
                stop.stop();
            }
        })
        .expect("check channel");
    polkit.start(&bus, post, Subject::Process(pid));
    event_loop.run(None, &mut (), |_| {}).expect("event loop");
    let _ = subject.kill();
    let _ = subject.wait();
}

/// Every service, without a surface: what each says, as it changes.
fn probe() {
    let (services, stream) = services();
    let mut event_loop: EventLoop<()> = EventLoop::try_new().expect("event loop");
    let handle = event_loop.handle();
    let s = services.clone();
    Effect::new(move || println!("clock   {:02}:{:02}:{:02}", s.clock.hour.get(), s.clock.minute.get(), s.clock.second.get()));
    let s = services.clone();
    Effect::new(move || {
        println!("vitals  cpu {:.2}  ram {:.2}  gpu {:?}", s.vitals.cpu.get(), s.vitals.ram.get(), s.vitals.gpu.get())
    });
    let s = services.clone();
    Effect::new(move || {
        let can = s.session.can.get();
        println!(
            "session available {}  can suspend {} hibernate {} reboot {} power_off {}  sleeping {}  {} inhibitors",
            s.session.available.get(),
            can.suspend,
            can.hibernate,
            can.reboot,
            can.power_off,
            s.session.preparing_for_sleep.get(),
            s.session.inhibitors.get().len()
        )
    });
    {
        let apps = services.apps.clone();
        let found = apps.search("", 3);
        println!("apps    {} applications; most used: {:?}", apps.all().len(), found.iter().map(|a| a.name.as_str()).collect::<Vec<_>>());
    }
    if let Some(c) = services.compositor.clone() {
        let k = c.clone();
        Effect::new(move || println!("{:<8}title {:?}", k.name(), k.title.get()));
        Effect::new(move || {
            for w in c.workspaces.get().iter().filter(|w| w.active) {
                println!("{:<8}{:?} shows workspace {} {:?}{}", c.name(), w.output, w.idx, w.name, if w.focused { " (focused)" } else { "" });
            }
        });
    }
    if let Some(niri) = services.niri.clone() {
        let n = niri.clone();
        Effect::new(move || println!("niri    title {:?}", n.title.get()));
        Effect::new(move || {
            for w in niri.workspaces.get().iter().filter(|w| w.is_active) {
                println!("niri    {:?} shows workspace {} {:?}", w.output, w.idx, w.name);
            }
        });
    }
    let p = services.power.clone();
    Effect::new(move || {
        let b = p.battery.get();
        println!(
            "power   battery present {} laptop {} level {:.2} {} empty {} s full {} s, on battery {}",
            b.present, b.laptop, b.level, b.state, b.time_to_empty, b.time_to_full, p.on_battery.get()
        )
    });
    let p = services.power.clone();
    Effect::new(move || println!("power   profile {:?} of {:?}", p.profile.get(), p.profiles.get()));
    let n = services.network.clone();
    Effect::new(move || {
        println!(
            "network connectivity {} (check {}), wifi {} (hardware {}){}",
            n.connectivity.get(),
            n.can_check.get(),
            n.wifi_enabled.get(),
            n.wifi_hardware.get(),
            match n.failure.get() {
                f if f.is_empty() => String::new(),
                f => format!(", failed: {f}"),
            }
        )
    });
    let n = services.network.clone();
    Effect::new(move || {
        for d in n.devices.get() {
            println!(
                "network device {} {} {} connected {} carrier {} {} Mb/s {:?}",
                d.interface, d.kind, d.state, d.connected, d.carrier, d.speed, d.connection
            );
        }
    });
    let n = services.network.clone();
    Effect::new(move || {
        let networks = n.networks.get();
        println!("network {} networks seen", networks.len());
        for w in networks.iter().take(5) {
            println!(
                "network   {:?} {:.2} secured {} connected {} {} MHz known {}",
                w.ssid, w.strength, w.secured, w.connected, w.frequency, w.known
            );
        }
    });
    let m = services.media.clone();
    Effect::new(move || {
        let players = m.players.get();
        println!("media   {} players", players.len());
        for p in players {
            println!(
                "media   {} ({}) {} {:?} by {:?} on {:?}, {:.1} of {:.1} s at rate {}, art {}, can play {} pause {} next {} previous {} seek {}",
                p.identity, p.name, p.status, p.title, p.artist, p.album, p.position_now(), p.length, p.rate,
                !p.art_url.is_empty(), p.can_play, p.can_pause, p.can_go_next, p.can_go_previous, p.can_seek
            );
        }
    });
    let a = services.audio.clone();
    Effect::new(move || println!("audio   default sink {:?}, source {:?}", a.default_sink.get(), a.default_source.get()));
    let a = services.audio.clone();
    Effect::new(move || {
        for n in a.nodes.get() {
            if matches!(n.kind, "sink" | "source" | "output-stream" | "input-stream") {
                println!(
                    "audio   {:>4} {:<13} {:<40} vol {:.2}{} {}",
                    n.id,
                    n.kind,
                    if n.description.is_empty() { &n.name } else { &n.description },
                    n.volume,
                    if n.muted { " muted" } else { "" },
                    n.properties.iter().find(|(k, _)| k == "application.name").map(|(_, v)| v.as_str()).unwrap_or("")
                );
            }
        }
    });
    let a = services.audio.clone();
    Effect::new(move || println!("audio   {} links, {} active", a.links.get().len(), a.links.get().iter().filter(|l| l.active).count()));
    let b = services.bluetooth.clone();
    Effect::new(move || match b.adapter.get() {
        Some(a) => println!(
            "bluetooth adapter {} {} powered {} discovering {} discoverable {} pairable {}",
            a.name, a.address, a.powered, a.discovering, a.discoverable, a.pairable
        ),
        None => println!("bluetooth no adapter"),
    });
    let b = services.bluetooth.clone();
    Effect::new(move || {
        let devices = b.devices.get();
        println!("bluetooth {} devices", devices.len());
        for d in devices.iter().take(6) {
            println!(
                "bluetooth   {} {:?} {:?} paired {} connected {} battery {:?} {}",
                d.address, d.name, d.icon, d.paired, d.connected, d.battery, d.busy
            );
        }
    });
    let t = services.tray.clone();
    Effect::new(move || {
        let items = t.items.get();
        println!("tray    {} items, serving the watcher {}", items.len(), t.serving_watcher.get());
        for i in items {
            println!(
                "tray      {} id {:?} title {:?} {} {} icon {:?}{} tooltip {:?} menu {}{}",
                i.key, i.id, i.title, i.status, i.category, i.icon_name,
                if i.has_pixmap { " (pixmap)" } else { "" },
                i.tooltip_title, !i.menu.is_empty(), if i.only_menu { " only" } else { "" }
            );
        }
    });
    let mut sources = Sources { services, streams: stream, bus: None, started: Vec::new() };
    sources.start(|_| true, &handle);
    event_loop.run(None, &mut (), |_| {}).expect("event loop");
}

/// Evaluates the interface, fits the surfaces to what it asks for, and mounts
/// a tree on each. The last trees stay if any step fails.
fn load(script: &RefCell<Script>, app: &mut wayland::App) -> Result<(), String> {
    script.borrow_mut().set_outputs(app.output_list());
    let specs = script.borrow_mut().evaluate()?;
    // A load builds every tree for the area its surface has now.
    let _ = app.take_areas_changed();
    let targets = app.apply(specs);
    script.borrow_mut().mount(&targets)?;
    if let Some(wishes) = script.borrow().take_wishes() {
        app.apply_wishes(&wishes);
    }
    app.refit();
    Ok(())
}

/// The surfaces and their nodes, for a crash report: its section, if the
/// interface can still be read.
fn attach_nodes(app: &wayland::App) {
    // What crashed may have left a surface half changed.
    let nodes = genoma_crash::expecting_panics(|| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| app.outline())));
    genoma_crash::attach("Nodes (texts and names left out)", &nodes.unwrap_or_else(|_| "could not be read".to_owned()));
}

fn run(dir: PathBuf, entry: Option<String>, name: &str) {
    let dir = dir.canonicalize().unwrap_or_else(|e| fail(&format!("{}: {e}", dir.display())));
    // The lock and the greeter are entries of the same directory, some run
    // under a name of their own (`bioma-lock`).
    let program = match &entry {
        Some(e) if !name.ends_with(e.trim_end_matches(".luau")) => format!("{name}-{}", e.trim_end_matches(".luau")),
        _ => name.to_owned(),
    };
    let (panicked, panics) = channel::<String>();
    let panicked = Mutex::new(panicked);
    let untold = genoma_crash::install(&program, concat!("on Genoma ", env!("CARGO_PKG_VERSION")), &["crash", "--finish"], move |thread| {
        if let Ok(tx) = panicked.lock() {
            let _ = tx.send(thread.to_owned());
        }
    });
    if let Some(report) = untold {
        log::warn!("the last run crashed: {}", report.display());
    }
    genoma_crash::fact("interface", &dir.join(entry.as_deref().unwrap_or("shell.luau")).display().to_string());
    let (mut app, queue) = wayland::App::connect();
    let pci = app.main_device_pci();
    log::info!("compositor's main device: {}", pci.as_deref().unwrap_or("unknown"));

    let fonts = Arc::new(Mutex::new(FontSystem::new()));
    let renderer = Renderer::spawn(pci.clone(), fonts.clone()).unwrap_or_else(|e| fail(&e.to_string()));
    if pci.is_some_and(|id| !renderer.adapter_info().device_pci_bus_id.eq_ignore_ascii_case(&id)) {
        log::warn!("drawing on a different GPU from the compositor's");
    }

    let gpu = renderer.adapter_info();
    genoma_crash::fact("gpu", &format!("{}, {} {}", gpu.name, gpu.driver, gpu.driver_info));

    let mut event_loop: EventLoop<'static, wayland::App> = EventLoop::try_new().expect("event loop");
    let handle = event_loop.handle();
    let pictures = renderer.pictures();
    app.start(renderer, fonts.clone(), handle.clone());

    // A thread that panics alone is written down and the rest goes on, but
    // for the one that draws: without it nothing would ever change on the
    // screen again.
    handle
        .insert_source(panics, |event, _, app| {
            if matches!(event, ChannelEvent::Msg(thread) if thread == "genoma-render") {
                attach_nodes(app);
                fail("the drawing thread is gone: ending");
            }
        })
        .expect("panic channel");

    let (services, streams) = services();
    if let Some(c) = &services.compositor {
        genoma_crash::fact("compositor", c.name());
    }
    let host: genoma_script::io::HostRef = Rc::new(LoopHost(handle.clone(), fonts.clone(), Some(pictures)));
    let script = Rc::new(RefCell::new(Script::new(&dir, services.clone(), host)));
    if let Some(entry) = &entry {
        script.borrow_mut().set_entry(entry);
    }
    load(&script, &mut app).unwrap_or_else(|e| fail(&e));
    log::info!("loaded {}", dir.join(entry.as_deref().unwrap_or("shell.luau")).display());
    WaylandSource::new(app.connection(), queue).insert(handle.clone()).expect("wayland source");

    let services_toplevels = services.toplevels.clone();
    let services_compositor = services.compositor.clone();
    let services_displays = services.displays.clone();
    let services_gamma = services.gamma.clone();
    let services_capture = services.capture.clone();
    let services_idle = services.idle.clone();
    let services_lock = services.lock.clone();
    let services_gamepad = services.gamepad.clone();
    let services_typing = services.typing.clone();
    let services_clipboard = services.clipboard.clone();
    let sources = Rc::new(RefCell::new(Sources { services, streams, bus: None, started: Vec::new() }));
    sources.borrow_mut().start(|s| script.borrow().wants(s), &handle);
    // On the Wayland connection, so started here rather than among the
    // sources.
    if script.borrow().wants("toplevels") {
        app.start_toplevels(services_toplevels.clone());
    }
    if let Some(c) = services_compositor.filter(|c| c.name() == "wayland" && script.borrow().wants("compositor")) {
        app.start_wm(c);
    }
    if script.borrow().wants("displays") {
        app.start_displays(services_displays.clone());
    }
    if script.borrow().wants("gamma") {
        app.start_gamma(services_gamma.clone());
    }
    if script.borrow().wants("capture") {
        app.start_capture(services_capture.clone());
    }
    if script.borrow().wants("idle") {
        app.start_idle(services_idle.clone());
    }
    if script.borrow().wants("lock") {
        app.start_lock(services_lock.clone());
    }
    if script.borrow().wants("gamepad") {
        app.start_gamepad(services_gamepad.clone());
    }
    if script.borrow().wants("typing") {
        app.start_typing(services_typing.clone());
    }
    app.set_clipboard_service(services_clipboard.clone());
    if script.borrow().wants("clipboard") {
        app.start_clipboard(services_clipboard.clone());
    }

    // Hot reload: a save in the directory, settled for a moment because an
    // editor's save is often several events. GENOMA_NO_RELOAD=1 keeps the
    // load it started with: a reload starts every module again, so what an
    // interface holds (a terminal's programs) would end with it, at an
    // editor's save or a package upgrade.
    let (tx, rx) = channel::<()>();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_ok_and(|e| e.kind.is_modify() || e.kind.is_create()) {
            let _ = tx.send(());
        }
    })
    .expect("watcher");
    // Recursive: a module the interface requires from a folder of its own
    // (Bioma's structure/, cells/) is as much the interface as shell.luau.
    if std::env::var_os("GENOMA_NO_RELOAD").is_none() {
        watcher.watch(&dir, notify::RecursiveMode::Recursive).expect("watch");
    }
    ipc::serve(&handle, script.clone(), |app: &mut wayland::App, words: &[String]| app.inspect(words));
    let dispatcher = script.clone();
    app.on_input(move |target, node, input| dispatcher.borrow().dispatch(target, node, input));
    let panner = script.clone();
    app.on_pan(move |target, node| panner.borrow().pans(target, node));
    app.on_focus(script.borrow().focus_queue());
    app.on_modifiers(script.borrow().modifiers());
    app.on_glass(script.borrow().glass());
    app.on_pressed(script.borrow().pressed_at());
    app.on_activation(script.borrow().activation_queue());
    app.on_activate(script.borrow().activate_queue());
    let pending = Rc::new(Cell::new(false));
    let timers = handle.clone();
    let reloader = script.clone();
    let reload_sources = sources.clone();
    handle
        .insert_source(rx, move |event, _, _| {
            if !matches!(event, ChannelEvent::Msg(())) || pending.replace(true) {
                return;
            }
            let (script, pending, sources, handle) =
                (reloader.clone(), pending.clone(), reload_sources.clone(), timers.clone());
            timers
                .insert_source(Timer::from_duration(Duration::from_millis(40)), move |_, _, app| {
                    pending.set(false);
                    match load(&script, app) {
                        Ok(()) => {
                            log::info!("reloaded");
                            sources.borrow_mut().start(|s| script.borrow().wants(s), &handle);
                            if script.borrow().wants("toplevels") {
                                app.start_toplevels(sources.borrow().services.toplevels.clone());
                            }
                            let compositor = sources.borrow().services.compositor.clone();
                            if let Some(c) = compositor.filter(|c| c.name() == "wayland" && script.borrow().wants("compositor")) {
                                app.start_wm(c);
                            }
                            if script.borrow().wants("displays") {
                                app.start_displays(sources.borrow().services.displays.clone());
                            }
                            if script.borrow().wants("gamma") {
                                app.start_gamma(sources.borrow().services.gamma.clone());
                            }
                            if script.borrow().wants("capture") {
                                app.start_capture(sources.borrow().services.capture.clone());
                            }
                            if script.borrow().wants("idle") {
                                app.start_idle(sources.borrow().services.idle.clone());
                            }
                            if script.borrow().wants("lock") {
                                app.start_lock(sources.borrow().services.lock.clone());
                            }
                            if script.borrow().wants("gamepad") {
                                app.start_gamepad(sources.borrow().services.gamepad.clone());
                            }
                            if script.borrow().wants("typing") {
                                app.start_typing(sources.borrow().services.typing.clone());
                            }
                            if script.borrow().wants("clipboard") {
                                app.start_clipboard(sources.borrow().services.clipboard.clone());
                            }
                        }
                        Err(e) => log::error!("reload failed, the last interface stays: {e}"),
                    }
                    TimeoutAction::Drop
                })
                .expect("reload timer");
        })
        .expect("reload channel");

    // No timeout: the loop sleeps until the compositor, a service's source,
    // a scheduled beat or a saved file says something. An output that comes
    // or goes under an interface spanning them all mounts its trees again.
    let conn = app.connection();
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        event_loop.run(None, &mut app, |app| {
            // Before the outputs are looked at: a lock asked for or let go
            // makes or takes down the lock surfaces.
            app.sync_lock();
            app.sync_clipboard();
            app.sync_wm();
            app.sync_displays();
            app.sync_gamma();
            app.sync_typing();
            app.sync_capture();
            if app.take_outputs_changed() {
                match load(&script, app) {
                    Ok(()) => log::info!("outputs or areas changed: surfaces fitted"),
                    Err(e) => log::error!("outputs changed, reload failed: {e}"),
                }
            }
            // A surface given another area is built again alone.
            for (i, target) in app.take_areas_changed() {
                match script.borrow_mut().remount(i, &target) {
                    Ok(()) => log::info!("surface {i}: fitted to its area {:?}", target.3),
                    Err(e) => log::error!("surface {i}: building again failed, its last tree stays: {e}"),
                }
            }
            // Popups the compositor closed: the interface hears it before its
            // wishes are read, so a popup it lets go stays closed.
            for (spec, output) in app.take_dismissed() {
                script.borrow().dismissed(spec, output);
            }
            for (spec, whole) in app.take_fullscreened() {
                script.borrow().fullscreened(spec, whole);
            }
            for (spec, scale) in app.take_scaled() {
                script.borrow().scaled(spec, scale);
            }
            for (id, token) in app.take_tokens() {
                script.borrow().activation_done(id, token);
            }
            if let Some(wishes) = script.borrow().take_wishes() {
                app.apply_wishes(&wishes);
            }
            app.after_events();
        })
    }));
    match ended {
        Ok(Ok(())) => {}
        // The compositor went: a session that ends, or Genoma turned out
        // for something it did wrong, which the compositor says.
        Ok(Err(e)) => match conn.protocol_error() {
            Some(p) => {
                genoma_crash::failed(&format!("the compositor ended the connection: {} on {}@{}: {}", p.code, p.object_interface, p.object_id, p.message));
                attach_nodes(&app);
                fail(&format!("the compositor ended the connection: {p}"));
            }
            None => fail(&format!("the compositor is gone: {e}")),
        },
        Err(panic) => {
            attach_nodes(&app);
            genoma_crash::close();
            std::panic::resume_unwind(panic);
        }
    }
    drop(watcher);
}
