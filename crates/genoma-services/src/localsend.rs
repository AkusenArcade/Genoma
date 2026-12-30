//! Files to and from the devices nearby, in LocalSend's own protocol (v2,
//! github.com/localsend/protocol), with no LocalSend program: a phone with
//! the LocalSend app open sees this machine and this machine sees it.
//!
//! Discovery is a multicast datagram on 224.0.0.167:53317 that says who is
//! here; whoever hears one that asks to be answered (`announce`) answers by
//! registering with its sender over HTTPS, or, failing that, with a
//! datagram of its own. This machine says it when it starts and every half
//! minute, and forgets a device that has said nothing for a minute and a
//! quarter: a phone's app closed is a device gone.
//!
//! A transfer is asked first (`prepare-upload`, the list of files) and the
//! person answers it: here, through `answer`, while the asking connection
//! waits; there, on the phone. Then each file is one request, its bytes the
//! body. What arrives is written beside its final name and renamed into
//! place only whole (and when the sender gave its SHA-256, only matching).
//! One transfer in at a time, as the protocol has it: a second is told 409.
//!
//! A device may want a PIN first (401): the transfer going out waits for the
//! person here to give it (`pin`), and asks again with it. One worth keeping
//! is written beside the certificate, readable by its owner alone, and tried
//! first the next time; refused, it is forgotten and asked for.
//!
//! The server speaks TLS with a self-signed certificate kept in the state
//! folder, so that the fingerprint a device knows this machine by (the
//! SHA-256 of the certificate) stays across restarts. Peers' certificates
//! are not checked, as LocalSend itself does not: they are self-signed too,
//! and nothing vouches for them.
//!
//! Everything that waits on the network runs on threads of its own; the
//! loop only applies what they post (`apply`).

use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};

use calloop::channel::Sender;
use genoma_core::reactive::{Signal, batch};
use rustls::{
    ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// LocalSend's port, for the server and for discovery alike.
pub const PORT: u16 = 53317;
/// LocalSend's multicast group.
pub const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);
const VERSION: &str = "2.1";
const API: &str = "/api/localsend/v2";
/// How often this machine says it is here.
const ANNOUNCE_EVERY: Duration = Duration::from_secs(30);
/// A device not heard from in this long is gone.
const FORGOTTEN_AFTER: Duration = Duration::from_secs(75);
/// How long a transfer asked of the person here waits for an answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(120);
/// How long a transfer asked of the person there may take to be answered.
const ANSWERED_WITHIN: Duration = Duration::from_secs(300);
/// How long a transfer waits for the person here to give a PIN.
const PIN_WITHIN: Duration = Duration::from_secs(300);
/// A transfer under way with nothing moving for this long has failed.
const STILL_FOR: Duration = Duration::from_secs(60);
/// How often a transfer's progress is told to the loop.
const TOLD_EVERY: Duration = Duration::from_millis(100);
const CONNECT_WITHIN: Duration = Duration::from_secs(4);
/// A list of files as long as anyone sends (each may carry a preview).
const MOST_JSON: u64 = 32 << 20;
/// Connections served at once.
const MOST_CONNECTIONS: u64 = 32;

/// Another device with LocalSend.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// Its own name for itself among the others: the key it is known by.
    pub fingerprint: String,
    pub alias: String,
    pub model: String,
    /// "mobile", "desktop", "web", "headless" or "server".
    pub kind: String,
    pub address: IpAddr,
    pub port: u16,
    pub https: bool,
}

/// One file of a transfer.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// As sent: a folder's files carry their path inside it ("Trip/1.jpg").
    pub name: String,
    pub size: u64,
    /// Its MIME type.
    pub kind: String,
    /// Where it is (sent) or where it was written once whole (received).
    pub path: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Coming in, waiting for the person here to answer.
    Asking,
    /// Going out, waiting for the person there to answer.
    Waiting,
    /// Going out, waiting for the person here to give that device's PIN.
    Pin,
    Moving,
    Done,
    /// The other side said no.
    Declined,
    /// The other side is busy with another transfer.
    Busy,
    Cancelled,
    Failed,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::Asking => "asking",
            Stage::Waiting => "waiting",
            Stage::Pin => "pin",
            Stage::Moving => "moving",
            Stage::Done => "done",
            Stage::Declined => "declined",
            Stage::Busy => "busy",
            Stage::Cancelled => "cancelled",
            Stage::Failed => "failed",
        }
    }
    pub fn over(self) -> bool {
        !matches!(self, Stage::Asking | Stage::Waiting | Stage::Pin | Stage::Moving)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transfer {
    pub id: u64,
    pub outgoing: bool,
    /// The other side.
    pub peer: Device,
    pub items: Vec<Item>,
    pub total: u64,
    pub moved: u64,
    /// Bytes a second, smoothed.
    pub rate: f64,
    pub stage: Stage,
    /// Why it failed, in words.
    pub error: String,
    /// Where what comes in is written.
    pub folder: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// The name the others show for this machine.
    pub alias: String,
    /// Where received files go.
    pub folder: PathBuf,
    /// Whether to take transfers at all.
    pub receive: bool,
    /// The server's port (TCP).
    pub port: u16,
    /// Discovery's port (UDP), and whether to use it.
    pub discovery: Option<u16>,
    /// Where the certificate is kept.
    pub state: PathBuf,
}

impl Default for Options {
    fn default() -> Options {
        Options { alias: host_name(), folder: downloads(), receive: true, port: PORT, discovery: Some(PORT), state: state_dir() }
    }
}

pub enum Update {
    /// Started (its fingerprint) or not (why).
    Started(Result<String, String>),
    Devices(Vec<Device>),
    Transfer(Transfer),
    /// The devices whose PIN is kept: fingerprint and name.
    Remembered(Vec<(String, String)>),
}

pub struct LocalSend {
    running: Signal<bool>,
    error: Signal<String>,
    fingerprint: Signal<String>,
    devices: Signal<Vec<Device>>,
    transfers: Signal<Vec<Transfer>>,
    remembered: Signal<Vec<(String, String)>>,
    post: Mutex<Option<Sender<Update>>>,
    shared: Mutex<Option<Arc<Shared>>>,
    /// Started before the loop connected it (an interface starts it as it
    /// loads, and the loop starts a service's source after): started then.
    pending: Mutex<Option<Options>>,
    /// The next transfer's id: one count across restarts, as the list keeps
    /// the transfers that ended before one.
    next: Arc<AtomicU64>,
}

impl Default for LocalSend {
    fn default() -> Self {
        LocalSend {
            running: Signal::new(false),
            error: Signal::new(String::new()),
            fingerprint: Signal::new(String::new()),
            devices: Signal::new(Vec::new()),
            transfers: Signal::new(Vec::new()),
            remembered: Signal::new(Vec::new()),
            post: Mutex::new(None),
            shared: Mutex::new(None),
            pending: Mutex::new(None),
            next: Arc::new(AtomicU64::new(1)),
        }
    }
}

impl LocalSend {
    /// Where the threads post: given by the loop, before anything starts.
    pub fn connect(&self, post: Sender<Update>) {
        *self.post.lock().unwrap() = Some(post);
        let pending = self.pending.lock().unwrap().take();
        if let Some(options) = pending {
            self.start(options);
        }
    }

    pub fn apply(&self, update: Update) {
        batch(|| match update {
            Update::Started(Ok(fingerprint)) => {
                self.fingerprint.set(fingerprint);
                self.error.set(String::new());
                self.running.set(true);
            }
            Update::Started(Err(why)) => {
                self.error.set(why);
                self.running.set(false);
            }
            Update::Devices(list) => {
                if self.devices.get_untracked().unwrap_or_default() != list {
                    self.devices.set(list);
                }
            }
            Update::Transfer(t) => {
                let mut all = self.transfers.get_untracked().unwrap_or_default();
                match all.iter_mut().find(|o| o.id == t.id) {
                    Some(o) if *o == t => return,
                    Some(o) => *o = t,
                    None => all.push(t),
                }
                self.transfers.set(all);
            }
            Update::Remembered(list) => self.remembered.set(list),
        });
    }

    pub fn running(&self) -> bool {
        self.running.get()
    }
    pub fn error(&self) -> String {
        self.error.get()
    }
    pub fn fingerprint(&self) -> String {
        self.fingerprint.get()
    }
    pub fn devices(&self) -> Vec<Device> {
        self.devices.get()
    }
    pub fn transfers(&self) -> Vec<Transfer> {
        self.transfers.get()
    }

    /// The devices whose PIN is kept: fingerprint and name.
    pub fn remembered(&self) -> Vec<(String, String)> {
        self.remembered.get()
    }

    /// Starts serving and saying so; started already, takes the options
    /// that can change while running (name, folder, receiving), and starts
    /// again for the others (the port).
    pub fn start(&self, options: Options) {
        let mut shared = self.shared.lock().unwrap();
        let mut moved = false;
        if let Some(s) = shared.as_ref() {
            let renamed = {
                let mut o = s.options.lock().unwrap();
                moved = o.port != options.port || o.discovery != options.discovery || o.state != options.state;
                let renamed = o.alias != options.alias;
                if !moved {
                    *o = options.clone();
                }
                renamed
            };
            if !moved {
                if renamed {
                    s.announce_soon();
                }
                return;
            }
            s.stop();
            // Those it heard are heard again, or are not there.
            let _ = s.post.send(Update::Devices(Vec::new()));
        }
        if moved {
            *shared = None;
        }
        let Some(post) = self.post.lock().unwrap().clone() else {
            *self.pending.lock().unwrap() = Some(options);
            return;
        };
        match Shared::new(options, post.clone(), self.next.clone()) {
            Ok(s) => {
                let s = Arc::new(s);
                match s.clone().run() {
                    Ok(()) => {
                        s.tell_remembered();
                        let _ = post.send(Update::Started(Ok(s.fingerprint.clone())));
                        *shared = Some(s);
                    }
                    Err(why) => {
                        log::warn!("localsend: {why}");
                        let _ = post.send(Update::Started(Err(why)));
                    }
                }
            }
            Err(why) => {
                log::warn!("localsend: {why}");
                let _ = post.send(Update::Started(Err(why)));
            }
        }
    }

    pub fn stop(&self) {
        self.pending.lock().unwrap().take();
        if let Some(s) = self.shared.lock().unwrap().take() {
            s.stop();
        }
        batch(|| {
            self.running.set(false);
            self.devices.set(Vec::new());
        });
    }

    /// Says this machine is here now, and so asks the others to.
    pub fn scan(&self) {
        if let Some(s) = self.shared.lock().unwrap().as_ref() {
            s.announce_soon();
        }
    }

    /// Sends files and folders to a device, by its fingerprint: the
    /// transfer's id.
    pub fn send(&self, fingerprint: &str, paths: &[PathBuf]) -> Result<u64, String> {
        let shared = self.shared.lock().unwrap().clone().ok_or("not running")?;
        let device = self.devices.get_untracked().unwrap_or_default().into_iter().find(|d| d.fingerprint == fingerprint).ok_or("no such device nearby")?;
        let mut items = Vec::new();
        for path in paths {
            gather(path, None, &mut items).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        if items.is_empty() {
            return Err("nothing to send".into());
        }
        Ok(shared.send(device, items))
    }

    /// The person's answer to a transfer coming in.
    pub fn answer(&self, id: u64, yes: bool) {
        if let Some(s) = self.shared.lock().unwrap().as_ref()
            && let Some(answer) = s.answers.lock().unwrap().remove(&id)
        {
            let _ = answer.send(yes);
        }
    }

    /// The PIN a transfer waits for; kept for the next time when it is right
    /// and `remember` says so.
    pub fn pin(&self, id: u64, pin: &str, remember: bool) {
        if let Some(s) = self.shared.lock().unwrap().as_ref()
            && let Some(given) = s.pins_asked.lock().unwrap().remove(&id)
        {
            let _ = given.send((pin.to_string(), remember));
        }
    }

    /// Forgets the PIN kept for a device.
    pub fn forget_pin(&self, fingerprint: &str) {
        if let Some(s) = self.shared.lock().unwrap().as_ref() {
            s.keep_pin(fingerprint, None);
        }
    }

    pub fn cancel(&self, id: u64) {
        if let Some(s) = self.shared.lock().unwrap().as_ref() {
            s.cancel(id);
        }
    }

    /// Takes an ended transfer off the list.
    pub fn forget(&self, id: u64) {
        let mut all = self.transfers.get_untracked().unwrap_or_default();
        let before = all.len();
        all.retain(|t| t.id != id || !t.stage.over());
        if all.len() != before {
            self.transfers.set(all);
        }
    }
}

// ---- What the threads share ------------------------------------------------

struct Shared {
    options: Mutex<Options>,
    fingerprint: String,
    server: Arc<ServerConfig>,
    client: Arc<ClientConfig>,
    post: Sender<Update>,
    devices: Mutex<HashMap<String, (Device, Instant)>>,
    answers: Mutex<HashMap<u64, mpsc::Sender<bool>>>,
    /// The transfer coming in, if any: one at a time.
    session: Mutex<Option<Session>>,
    /// What stops a transfer going out: its flag and its connection.
    outgoing: Mutex<HashMap<u64, (Arc<AtomicBool>, Option<TcpStream>)>>,
    /// The transfers waiting for a PIN, and where it is given.
    pins_asked: Mutex<HashMap<u64, mpsc::Sender<(String, bool)>>>,
    /// The PINs kept, by fingerprint: the device's name and the PIN.
    pins: Mutex<HashMap<String, (String, String)>>,
    /// The session the other side gave each transfer going out.
    sessions_out: Mutex<HashMap<u64, String>>,
    next: Arc<AtomicU64>,
    connections: AtomicU64,
    stopped: AtomicBool,
    /// Asks the discovery thread to say this machine is here.
    announce: AtomicBool,
    udp: Mutex<Option<UdpSocket>>,
    port: Mutex<u16>,
}

struct Session {
    id: String,
    transfer: Transfer,
    from: IpAddr,
    /// By file id: its token, its item's index, the SHA-256 it should have,
    /// and whether it is whole.
    files: HashMap<String, (String, usize, Option<String>, bool)>,
    cancelled: Arc<AtomicBool>,
    last: Instant,
    told: Instant,
    meter: Meter,
}

impl Shared {
    fn new(options: Options, post: Sender<Update>, next: Arc<AtomicU64>) -> Result<Shared, String> {
        let (cert, key) = identity(&options.state)?;
        let pins = kept_pins(&options.state);
        let fingerprint = fingerprint_of(&cert);
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let server = ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.clone())),
            )
            .map_err(|e| format!("the certificate: {e}"))?;
        // The same identity shown when asking: LocalSend's own server (the
        // phone's) asks the one sending for a certificate and ends the
        // handshake without one ("CertificateRequired").
        let client = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
            .with_client_auth_cert(vec![CertificateDer::from(cert)], PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)))
            .map_err(|e| format!("the certificate: {e}"))?;
        Ok(Shared {
            options: Mutex::new(options),
            fingerprint,
            server: Arc::new(server),
            client: Arc::new(client),
            post,
            devices: Mutex::default(),
            answers: Mutex::default(),
            session: Mutex::new(None),
            outgoing: Mutex::default(),
            pins_asked: Mutex::default(),
            pins: Mutex::new(pins),
            sessions_out: Mutex::default(),
            next,
            connections: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            announce: AtomicBool::new(true),
            udp: Mutex::new(None),
            port: Mutex::new(0),
        })
    }

    /// Binds the server and discovery and starts their threads.
    fn run(self: Arc<Self>) -> Result<(), String> {
        let (port, discovery) = {
            let o = self.options.lock().unwrap();
            (o.port, o.discovery)
        };
        // A server just stopped lets the port go a moment later.
        let mut tries = 0;
        let listener = loop {
            match listening(port) {
                Ok(l) => break l,
                Err(e) if e.kind() == io::ErrorKind::AddrInUse && tries < 10 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(format!("port {port} is taken (is the LocalSend app open?)")),
                Err(e) => return Err(format!("port {port}: {e}")),
            }
        };
        *self.port.lock().unwrap() = listener.local_addr().map(|a| a.port()).unwrap_or(port);
        if let Some(udp_port) = discovery {
            let udp = discovery_socket(udp_port).map_err(|e| format!("discovery on {udp_port}: {e}"))?;
            *self.udp.lock().unwrap() = Some(udp.try_clone().map_err(|e| e.to_string())?);
            let me = self.clone();
            std::thread::Builder::new().name("genoma-localsend-find".into()).spawn(move || me.discover(udp, udp_port)).map_err(|e| e.to_string())?;
        }
        let me = self.clone();
        std::thread::Builder::new().name("genoma-localsend".into()).spawn(move || me.serve(listener)).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        // Wakes the threads that wait: the server's accept and discovery.
        let port = *self.port.lock().unwrap();
        let _ = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_millis(200));
        self.wake();
        for (_, answer) in self.answers.lock().unwrap().drain() {
            let _ = answer.send(false);
        }
        let ids: Vec<u64> = self.outgoing.lock().unwrap().keys().copied().collect();
        for id in ids {
            self.cancel(id);
        }
        if let Some(s) = self.session.lock().unwrap().as_ref() {
            s.cancelled.store(true, Ordering::SeqCst);
        }
    }

    fn announce_soon(&self) {
        self.announce.store(true, Ordering::SeqCst);
        self.wake();
    }

    /// Wakes the discovery thread, waiting for a datagram: one to itself.
    fn wake(&self) {
        let port = self.options.lock().unwrap().discovery;
        if let (Some(udp), Some(port)) = (self.udp.lock().unwrap().as_ref(), port) {
            let _ = udp.send_to(b"{}", SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        }
    }

    fn id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::SeqCst)
    }

    /// What this machine says of itself.
    fn info(&self, announce: Option<bool>) -> Value {
        let alias = self.options.lock().unwrap().alias.clone();
        let mut info = json!({
            "alias": alias,
            "version": VERSION,
            "deviceModel": "Linux",
            "deviceType": "desktop",
            "fingerprint": self.fingerprint,
            "port": *self.port.lock().unwrap(),
            "protocol": "https",
            "download": false,
        });
        if let Some(a) = announce {
            info["announce"] = json!(a);
            // LocalSend 1's name for it.
            info["announcement"] = json!(a);
        }
        info
    }

    // ---- Devices ----------------------------------------------------------

    /// A device heard from: kept, and the list told when it changed.
    fn seen(&self, info: &Value, address: IpAddr) -> Option<Device> {
        let fingerprint = info["fingerprint"].as_str().filter(|f| !f.is_empty())?.to_string();
        if fingerprint == self.fingerprint {
            return None;
        }
        let device = Device {
            fingerprint: fingerprint.clone(),
            alias: info["alias"].as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(64).collect(),
            model: info["deviceModel"].as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(64).collect(),
            kind: match info["deviceType"].as_str() {
                Some(k @ ("mobile" | "desktop" | "web" | "headless" | "server")) => k.to_string(),
                _ => "desktop".to_string(),
            },
            address,
            port: info["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0).unwrap_or(PORT),
            https: info["protocol"].as_str() != Some("http"),
        };
        let changed = {
            let mut devices = self.devices.lock().unwrap();
            let changed = devices.get(&fingerprint).is_none_or(|(d, _)| *d != device);
            devices.insert(fingerprint, (device.clone(), Instant::now()));
            changed
        };
        if changed {
            self.tell_devices();
        }
        Some(device)
    }

    fn tell_devices(&self) {
        let mut list: Vec<Device> = self.devices.lock().unwrap().values().map(|(d, _)| d.clone()).collect();
        list.sort_by(|a, b| a.alias.to_lowercase().cmp(&b.alias.to_lowercase()).then(a.fingerprint.cmp(&b.fingerprint)));
        let _ = self.post.send(Update::Devices(list));
    }

    fn expire(&self) {
        let gone = {
            let mut devices = self.devices.lock().unwrap();
            let before = devices.len();
            devices.retain(|_, (_, at)| at.elapsed() < FORGOTTEN_AFTER);
            devices.len() != before
        };
        if gone {
            self.tell_devices();
        }
    }

    /// The discovery thread: hears the others, answers them, says this
    /// machine is here every half minute, forgets the silent.
    fn discover(self: Arc<Self>, udp: UdpSocket, udp_port: u16) {
        let mut buf = vec![0u8; 64 * 1024];
        let mut said = Instant::now() - ANNOUNCE_EVERY;
        while !self.stopped.load(Ordering::SeqCst) {
            if self.announce.swap(false, Ordering::SeqCst) || said.elapsed() >= ANNOUNCE_EVERY {
                said = Instant::now();
                self.say(&udp, udp_port, true);
            }
            self.expire();
            self.expire_session();
            let wait = ANNOUNCE_EVERY.saturating_sub(said.elapsed()).clamp(Duration::from_millis(50), Duration::from_secs(5));
            let _ = udp.set_read_timeout(Some(wait));
            match udp.recv_from(&mut buf) {
                Ok((n, from)) => {
                    let Ok(info) = serde_json::from_slice::<Value>(&buf[..n]) else { continue };
                    let Some(device) = self.seen(&info, from.ip()) else { continue };
                    if info["announce"].as_bool().or(info["announcement"].as_bool()) == Some(true) {
                        // Answered over HTTP as LocalSend does, by datagram
                        // when that fails.
                        let me = self.clone();
                        let _ = std::thread::Builder::new().name("genoma-localsend-answer".into()).spawn(move || {
                            if me.register(&device).is_err()
                                && let Some(udp) = me.udp.lock().unwrap().as_ref()
                            {
                                me.say(udp, udp_port, false);
                            }
                        });
                    }
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                Err(e) => {
                    log::debug!("localsend: discovery: {e}");
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        }
    }

    /// One datagram to the group, out of every interface that can carry it.
    fn say(&self, udp: &UdpSocket, udp_port: u16, announce: bool) {
        let text = self.info(Some(announce)).to_string();
        let to = SocketAddr::from((GROUP, udp_port));
        let sock = socket2::SockRef::from(udp);
        let interfaces = interfaces();
        if interfaces.is_empty() {
            let _ = udp.send_to(text.as_bytes(), to);
        }
        for interface in interfaces {
            if sock.set_multicast_if_v4(&interface).is_ok()
                && let Err(e) = udp.send_to(text.as_bytes(), to)
            {
                log::debug!("localsend: saying it on {interface}: {e}");
            }
        }
    }

    /// Registers with a device, which answers with what it is.
    fn register(&self, device: &Device) -> io::Result<()> {
        let body = self.info(None).to_string();
        let (status, answer) = self.call(device, "POST", &format!("{API}/register"), Body::Json(&body), None, CONNECT_WITHIN)?;
        if status != 200 {
            return Err(io::Error::other(format!("register: {status}")));
        }
        if let Ok(info) = serde_json::from_slice::<Value>(&answer) {
            // The answer carries no port or protocol: the device's own stand.
            let mut info = info;
            info["port"] = json!(device.port);
            info["protocol"] = json!(if device.https { "https" } else { "http" });
            self.seen(&info, device.address);
        }
        Ok(())
    }

    // ---- The server -------------------------------------------------------

    fn serve(self: Arc<Self>, listener: TcpListener) {
        for conn in listener.incoming() {
            if self.stopped.load(Ordering::SeqCst) {
                break;
            }
            let Ok(conn) = conn else { continue };
            if self.connections.load(Ordering::SeqCst) >= MOST_CONNECTIONS {
                continue;
            }
            self.connections.fetch_add(1, Ordering::SeqCst);
            let me = self.clone();
            let spawned = std::thread::Builder::new().name("genoma-localsend-in".into()).spawn(move || {
                if let Err(e) = me.connection(conn) {
                    log::debug!("localsend: {e}");
                }
                me.connections.fetch_sub(1, Ordering::SeqCst);
            });
            if spawned.is_err() {
                self.connections.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    fn connection(&self, tcp: TcpStream) -> io::Result<()> {
        let peer = tcp.peer_addr()?.ip();
        let peer = match peer {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(peer, IpAddr::V4),
            v4 => v4,
        };
        tcp.set_read_timeout(Some(STILL_FOR))?;
        tcp.set_write_timeout(Some(STILL_FOR))?;
        tcp.set_nodelay(true)?;
        let watch = tcp.try_clone()?;
        let tls = rustls::ServerConnection::new(self.server.clone()).map_err(io::Error::other)?;
        let mut stream = BufReader::with_capacity(64 * 1024, rustls::StreamOwned::new(tls, tcp));
        loop {
            let Some(head) = Head::read(&mut stream)? else { return Ok(()) };
            let mut body = BodyReader::new(&mut stream, &head)?;
            let keep = self.handle(&head, &mut body, peer, &watch);
            let (status, answer) = match keep {
                Ok(r) => r,
                Err(e) => (500, json!({ "message": e.to_string() }).to_string()),
            };
            // Whatever the handler left of the body is read away, or the
            // connection ends here.
            let drained = body.drain_quickly();
            let close = !drained || head.close;
            respond(stream.get_mut(), status, &answer, close)?;
            if close {
                let _ = stream.get_mut().conn.send_close_notify();
                let _ = stream.get_mut().flush();
                return Ok(());
            }
        }
    }

    fn handle(&self, head: &Head, body: &mut BodyReader, peer: IpAddr, watch: &TcpStream) -> io::Result<(u16, String)> {
        let path = head.path.strip_prefix("/api/localsend/v1").map(|p| format!("{API}{p}")).unwrap_or_else(|| head.path.clone());
        match (head.method.as_str(), path.strip_prefix(API).unwrap_or("")) {
            ("GET", "/info") => Ok((200, self.info(None).to_string())),
            ("POST", "/register") => {
                if let Ok(info) = serde_json::from_slice::<Value>(&body.json()?) {
                    self.seen(&info, peer);
                }
                Ok((200, self.info(None).to_string()))
            }
            ("POST", "/prepare-upload") => {
                let Ok(asked) = serde_json::from_slice::<Value>(&body.json()?) else { return Ok((400, String::new())) };
                self.prepare(asked, peer, watch)
            }
            ("POST", "/upload") => self.upload(head, body, peer),
            ("POST", "/cancel") => {
                let mut session = self.session.lock().unwrap();
                if let Some(s) = session.as_mut()
                    && s.from == peer
                    && head.query.get("sessionId").is_none_or(|id| *id == s.id)
                {
                    s.cancelled.store(true, Ordering::SeqCst);
                    s.transfer.stage = Stage::Cancelled;
                    s.transfer.error = format!("{} cancelled it", s.transfer.peer.alias);
                    let _ = self.post.send(Update::Transfer(s.transfer.clone()));
                    *session = None;
                }
                Ok((200, String::new()))
            }
            _ => Ok((404, String::new())),
        }
    }

    /// A transfer asked: the person here answers while the connection waits.
    fn prepare(&self, asked: Value, peer: IpAddr, watch: &TcpStream) -> io::Result<(u16, String)> {
        let (receive, folder) = {
            let o = self.options.lock().unwrap();
            (o.receive, o.folder.clone())
        };
        if !receive {
            return Ok((403, String::new()));
        }
        let mut info = asked["info"].clone();
        if info["fingerprint"].as_str().is_none_or(str::is_empty) {
            info["fingerprint"] = json!(format!("{peer}"));
        }
        let Some(device) = self.seen(&info, peer).or_else(|| {
            // Seen for the first time by what it sends: no discovery.
            self.devices.lock().unwrap().get(info["fingerprint"].as_str().unwrap_or("")).map(|(d, _)| d.clone())
        }) else {
            return Ok((400, String::new()));
        };
        let Some(files) = asked["files"].as_object() else { return Ok((400, String::new())) };
        let mut items = Vec::new();
        let mut ids = Vec::new();
        for (key, f) in files {
            let id = f["id"].as_str().unwrap_or(key).to_string();
            let Some(name) = f["fileName"].as_str().and_then(clean_name) else { return Ok((400, String::new())) };
            items.push(Item {
                name,
                size: f["size"].as_u64().unwrap_or(0),
                kind: f["fileType"].as_str().unwrap_or("application/octet-stream").to_string(),
                path: None,
            });
            ids.push((id, f["sha256"].as_str().map(str::to_lowercase)));
        }
        if items.is_empty() {
            return Ok((204, String::new()));
        }
        let id = self.id();
        let total = items.iter().map(|i| i.size).sum();
        let mut transfer = Transfer {
            id,
            outgoing: false,
            peer: device,
            items,
            total,
            moved: 0,
            rate: 0.0,
            stage: Stage::Asking,
            error: String::new(),
            folder: Some(folder.clone()),
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        {
            let mut session = self.session.lock().unwrap();
            if session.is_some() {
                return Ok((409, String::new()));
            }
            *session = Some(Session {
                id: String::new(),
                transfer: transfer.clone(),
                from: peer,
                files: HashMap::new(),
                cancelled: cancelled.clone(),
                last: Instant::now(),
                told: Instant::now(),
                meter: Meter::default(),
            });
        }
        let (answer, answered) = mpsc::channel();
        self.answers.lock().unwrap().insert(id, answer);
        let _ = self.post.send(Update::Transfer(transfer.clone()));

        // Waits for the person, a second at a time, watching whether the
        // sender gave up meanwhile (its connection closed).
        let asked_at = Instant::now();
        let yes = loop {
            match answered.recv_timeout(Duration::from_secs(1)) {
                Ok(yes) => break Some(yes),
                Err(mpsc::RecvTimeoutError::Disconnected) => break Some(false),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if asked_at.elapsed() >= ANSWER_WITHIN || cancelled.load(Ordering::SeqCst) || self.stopped.load(Ordering::SeqCst) || closed(watch) {
                break None;
            }
        };
        self.answers.lock().unwrap().remove(&id);
        let mut session = self.session.lock().unwrap();
        match yes {
            Some(true) => {
                let session_id = random_id();
                let mut files = HashMap::new();
                let mut tokens = serde_json::Map::new();
                for (i, (file_id, sha)) in ids.into_iter().enumerate() {
                    let token = random_id();
                    tokens.insert(file_id.clone(), json!(token));
                    files.insert(file_id, (token, i, sha, false));
                }
                transfer.stage = Stage::Moving;
                if let Some(s) = session.as_mut() {
                    s.id = session_id.clone();
                    s.files = files;
                    s.transfer = transfer.clone();
                    s.last = Instant::now();
                }
                let _ = self.post.send(Update::Transfer(transfer));
                Ok((200, json!({ "sessionId": session_id, "files": tokens }).to_string()))
            }
            answer => {
                transfer.stage = if answer == Some(false) { Stage::Declined } else { Stage::Cancelled };
                if answer.is_none() {
                    transfer.error = if asked_at.elapsed() >= ANSWER_WITHIN { "not answered in time".into() } else { format!("{} gave up", transfer.peer.alias) };
                }
                *session = None;
                let _ = self.post.send(Update::Transfer(transfer));
                Ok((403, String::new()))
            }
        }
    }

    fn upload(&self, head: &Head, body: &mut BodyReader, peer: IpAddr) -> io::Result<(u16, String)> {
        let q = |k: &str| head.query.get(k).cloned().unwrap_or_default();
        let (session_id, file_id, token) = (q("sessionId"), q("fileId"), q("token"));
        if session_id.is_empty() || file_id.is_empty() || token.is_empty() {
            return Ok((400, String::new()));
        }
        // What to write, and where.
        let (index, sha, target, cancelled) = {
            let mut session = self.session.lock().unwrap();
            let Some(s) = session.as_mut() else { return Ok((409, String::new())) };
            if s.id != session_id || s.from != peer {
                return Ok((403, String::new()));
            }
            let Some((t, index, sha, whole)) = s.files.get(&file_id).cloned() else { return Ok((403, String::new())) };
            if t != token || whole {
                return Ok((403, String::new()));
            }
            s.last = Instant::now();
            let folder = s.transfer.folder.clone().unwrap_or_else(downloads);
            (index, sha, folder.join(&s.transfer.items[index].name), s.cancelled.clone())
        };
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let part = target.with_file_name(format!(".{}.part", target.file_name().and_then(|n| n.to_str()).unwrap_or("localsend")));
        let mut file = fs::File::create(&part)?;
        let mut hash = sha.as_ref().map(|_| Sha256::new());
        let mut buf = vec![0u8; 256 * 1024];
        let result: io::Result<u64> = (|| {
            let mut written = 0u64;
            loop {
                if cancelled.load(Ordering::SeqCst) {
                    return Err(io::Error::other("cancelled"));
                }
                let n = body.read(&mut buf)?;
                if n == 0 {
                    return Ok(written);
                }
                file.write_all(&buf[..n])?;
                if let Some(h) = hash.as_mut() {
                    h.update(&buf[..n]);
                }
                written += n as u64;
                self.moved_in(n as u64);
            }
        })();
        drop(file);
        let damaged = match (&result, hash, sha.as_ref()) {
            (Ok(_), Some(h), Some(sha)) => hex(&h.finalize()) != *sha,
            _ => false,
        };
        let fail = |why: String, status: u16| -> io::Result<(u16, String)> {
            let _ = fs::remove_file(&part);
            self.end_session(Stage::Failed, why);
            Ok((status, String::new()))
        };
        match result {
            Err(_) if cancelled.load(Ordering::SeqCst) => {
                let _ = fs::remove_file(&part);
                Ok((409, String::new()))
            }
            Err(e) => fail(format!("the connection broke ({e})"), 500),
            Ok(_) if damaged => fail("a file arrived damaged".into(), 422),
            Ok(_) => {
                let target = unique(&target);
                fs::rename(&part, &target)?;
                let mut session = self.session.lock().unwrap();
                if let Some(s) = session.as_mut().filter(|s| s.id == session_id) {
                    if let Some(f) = s.files.get_mut(&file_id) {
                        f.3 = true;
                    }
                    s.transfer.items[index].path = Some(target);
                    if s.files.values().all(|f| f.3) {
                        s.transfer.stage = Stage::Done;
                        s.transfer.moved = s.transfer.total.max(s.transfer.moved);
                        s.transfer.rate = 0.0;
                        let _ = self.post.send(Update::Transfer(s.transfer.clone()));
                        *session = None;
                    }
                }
                Ok((200, String::new()))
            }
        }
    }

    fn moved_in(&self, n: u64) {
        let mut session = self.session.lock().unwrap();
        let Some(s) = session.as_mut() else { return };
        s.transfer.moved += n;
        s.last = Instant::now();
        s.transfer.rate = s.meter.add(n);
        if s.told.elapsed() >= TOLD_EVERY {
            s.told = Instant::now();
            let _ = self.post.send(Update::Transfer(s.transfer.clone()));
        }
    }

    fn end_session(&self, stage: Stage, why: String) {
        let mut session = self.session.lock().unwrap();
        if let Some(mut s) = session.take() {
            s.cancelled.store(true, Ordering::SeqCst);
            s.transfer.stage = stage;
            s.transfer.error = why;
            s.transfer.rate = 0.0;
            let _ = self.post.send(Update::Transfer(s.transfer));
        }
    }

    /// A transfer coming in with nothing moving for a minute has failed.
    fn expire_session(&self) {
        let still = self.session.lock().unwrap().as_ref().is_some_and(|s| s.transfer.stage == Stage::Moving && s.last.elapsed() >= STILL_FOR);
        if still {
            self.end_session(Stage::Failed, "nothing came for a minute".into());
        }
    }

    fn cancel(&self, id: u64) {
        if let Some((flag, conn)) = self.outgoing.lock().unwrap().get(&id) {
            flag.store(true, Ordering::SeqCst);
            self.pins_asked.lock().unwrap().remove(&id);
            if let Some(c) = conn {
                let _ = c.shutdown(Shutdown::Both);
            }
            return;
        }
        if let Some(answer) = self.answers.lock().unwrap().remove(&id) {
            let _ = answer.send(false);
            return;
        }
        let ours = self.session.lock().unwrap().as_ref().is_some_and(|s| s.transfer.id == id);
        if ours {
            self.end_session(Stage::Cancelled, String::new());
        }
    }

    // ---- PINs ---------------------------------------------------------------

    fn tell_remembered(&self) {
        let mut list: Vec<(String, String)> = self.pins.lock().unwrap().iter().map(|(f, (alias, _))| (f.clone(), alias.clone())).collect();
        list.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()).then(a.0.cmp(&b.0)));
        let _ = self.post.send(Update::Remembered(list));
    }

    /// Keeps a device's name and PIN, or (None) forgets them.
    fn keep_pin(&self, fingerprint: &str, kept: Option<(String, String)>) {
        let written = {
            let mut pins = self.pins.lock().unwrap();
            let changed = match kept {
                Some(k) if pins.get(fingerprint) == Some(&k) => false,
                Some(k) => {
                    pins.insert(fingerprint.to_string(), k);
                    true
                }
                None => pins.remove(fingerprint).is_some(),
            };
            if !changed {
                return;
            }
            let all: serde_json::Map<String, Value> = pins.iter().map(|(f, (alias, pin))| (f.clone(), json!({ "alias": alias, "pin": pin }))).collect();
            let state = self.options.lock().unwrap().state.clone();
            write_private(&state.join(PINS), Value::Object(all).to_string().as_bytes())
        };
        if let Err(e) = written {
            log::warn!("localsend: the PINs were not kept: {e}");
        }
        self.tell_remembered();
    }

    /// Asks the person here for the PIN `t` waits for.
    fn ask_pin(&self, t: &mut Transfer, flag: &AtomicBool) -> io::Result<(String, bool)> {
        let (give, given) = mpsc::channel();
        self.pins_asked.lock().unwrap().insert(t.id, give);
        t.stage = Stage::Pin;
        let _ = self.post.send(Update::Transfer(t.clone()));
        let asked_at = Instant::now();
        let answer = loop {
            // Cancelled before the question was there to be taken away.
            if flag.load(Ordering::SeqCst) || self.stopped.load(Ordering::SeqCst) {
                break Err(io::Error::other("cancelled"));
            }
            match given.recv_timeout(Duration::from_millis(250)) {
                Ok(answer) => break Ok(answer),
                Err(mpsc::RecvTimeoutError::Disconnected) => break Err(io::Error::other("cancelled")),
                Err(mpsc::RecvTimeoutError::Timeout) if asked_at.elapsed() >= PIN_WITHIN => break Err(io::Error::other("no PIN was given in time")),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        };
        self.pins_asked.lock().unwrap().remove(&t.id);
        t.error.clear();
        if answer.is_ok() {
            t.stage = Stage::Waiting;
            let _ = self.post.send(Update::Transfer(t.clone()));
        }
        answer
    }

    // ---- Sending ----------------------------------------------------------

    fn send(self: Arc<Self>, device: Device, items: Vec<Item>) -> u64 {
        let id = self.id();
        let flag = Arc::new(AtomicBool::new(false));
        self.outgoing.lock().unwrap().insert(id, (flag.clone(), None));
        let total = items.iter().map(|i| i.size).sum();
        let transfer = Transfer { id, outgoing: true, peer: device, items, total, moved: 0, rate: 0.0, stage: Stage::Waiting, error: String::new(), folder: None };
        let _ = self.post.send(Update::Transfer(transfer.clone()));
        let me = self.clone();
        let _ = std::thread::Builder::new().name("genoma-localsend-out".into()).spawn(move || {
            let mut t = transfer;
            match me.sending(&mut t, &flag) {
                Ok(()) => {}
                Err(_) if flag.load(Ordering::SeqCst) => {
                    t.stage = Stage::Cancelled;
                    // Told, so the other side stops waiting for the rest.
                    if let Some(session) = me.outgoing_session(t.id) {
                        let _ = me.call(&t.peer, "POST", &format!("{API}/cancel?sessionId={}", encode(&session)), Body::None, None, CONNECT_WITHIN);
                    }
                }
                Err(e) => {
                    if !t.stage.over() {
                        t.stage = Stage::Failed;
                    }
                    if t.error.is_empty() {
                        t.error = e.to_string();
                    }
                }
            }
            t.rate = 0.0;
            me.outgoing.lock().unwrap().remove(&t.id);
            me.sessions_out.lock().unwrap().remove(&t.id);
            let _ = me.post.send(Update::Transfer(t));
        });
        id
    }

    fn outgoing_session(&self, id: u64) -> Option<String> {
        self.sessions_out.lock().unwrap().get(&id).cloned()
    }

    fn sending(&self, t: &mut Transfer, flag: &Arc<AtomicBool>) -> io::Result<()> {
        let mut files = serde_json::Map::new();
        let mut ids = Vec::new();
        for item in &t.items {
            let file_id = random_id();
            let mut meta = serde_json::Map::new();
            if let Some(path) = &item.path
                && let Ok(m) = fs::metadata(path)
            {
                for (key, time) in [("modified", m.modified()), ("accessed", m.accessed())] {
                    if let Ok(time) = time
                        && let Ok(ts) = jiff::Timestamp::try_from(time)
                    {
                        meta.insert(key.into(), json!(ts.to_string()));
                    }
                }
            }
            files.insert(
                file_id.clone(),
                json!({ "id": file_id, "fileName": item.name, "size": item.size, "fileType": item.kind, "sha256": null, "preview": null, "metadata": meta }),
            );
            ids.push(file_id);
        }
        let body = json!({ "info": self.info(None), "files": files }).to_string();
        // The PIN kept for this device first, if any; then the one given,
        // as long as the other side wants one.
        let kept = self.pins.lock().unwrap().get(&t.peer.fingerprint).map(|(_, pin)| pin.clone());
        let mut pin = kept.map(|p| (p, true));
        let mut given = false;
        let (status, answer) = loop {
            let query = pin.as_ref().map_or(String::new(), |(p, _)| format!("?pin={}", encode(p)));
            let (status, answer) = self.call(&t.peer, "POST", &format!("{API}/prepare-upload{query}"), Body::Json(&body), Some((t.id, flag)), ANSWERED_WITHIN)?;
            if status != 401 {
                // Past the PIN, whatever the person there answered.
                if status != 429
                    && let Some((p, remember)) = pin
                {
                    self.keep_pin(&t.peer.fingerprint, remember.then(|| (t.peer.alias.clone(), p)));
                }
                break (status, answer);
            }
            if pin.is_some() {
                self.keep_pin(&t.peer.fingerprint, None);
                t.error = if given { "that PIN is not right".into() } else { "the PIN kept is not right any more".into() };
            }
            pin = Some(self.ask_pin(t, flag)?);
            given = true;
        };
        match status {
            200 => {}
            204 => {
                t.stage = Stage::Done;
                return Ok(());
            }
            403 => {
                t.stage = Stage::Declined;
                return Ok(());
            }
            409 => {
                t.stage = Stage::Busy;
                return Ok(());
            }
            429 => {
                t.stage = Stage::Failed;
                t.error = format!("{} takes no more PINs, after too many wrong ones", t.peer.alias);
                return Ok(());
            }
            _ => return Err(io::Error::other(format!("{} answered {status}", t.peer.alias))),
        }
        let answer: Value = serde_json::from_slice(&answer).map_err(io::Error::other)?;
        let session = answer["sessionId"].as_str().ok_or_else(|| io::Error::other("no session"))?.to_string();
        self.sessions_out.lock().unwrap().insert(t.id, session.clone());
        t.stage = Stage::Moving;
        let _ = self.post.send(Update::Transfer(t.clone()));
        let mut meter = Meter::default();
        let mut told = Instant::now();
        for (i, file_id) in ids.iter().enumerate() {
            // A file the other side does not want (already has) has no token.
            let Some(token) = answer["files"][file_id].as_str() else {
                t.moved += t.items[i].size;
                continue;
            };
            let path = t.items[i].path.clone().ok_or_else(|| io::Error::other("no path"))?;
            let peer = t.peer.clone();
            let tid = t.id;
            let mut file = fs::File::open(&path)?;
            let size = file.metadata()?.len();
            let query = format!("{API}/upload?sessionId={}&fileId={}&token={}", encode(&session), encode(file_id), encode(token));
            let mut progress = |n: u64| {
                t.moved += n;
                t.rate = meter.add(n);
                if told.elapsed() >= TOLD_EVERY {
                    told = Instant::now();
                    let _ = self.post.send(Update::Transfer(t.clone()));
                }
            };
            let (status, _) = self.call(&peer, "POST", &query, Body::File(&mut file, size, &mut progress), Some((tid, flag)), STILL_FOR)?;
            if flag.load(Ordering::SeqCst) {
                return Err(io::Error::other("cancelled"));
            }
            if status != 200 {
                t.stage = if status == 409 || status == 403 { Stage::Cancelled } else { Stage::Failed };
                t.error = match status {
                    409 | 403 => format!("{} stopped it", t.peer.alias),
                    422 => "a file arrived damaged".into(),
                    _ => format!("{} answered {status}", t.peer.alias),
                };
                return Ok(());
            }
        }
        t.stage = Stage::Done;
        Ok(())
    }

    /// One request to a device, and its answer: the status and the body.
    /// With a transfer's id, its connection is kept where cancel finds it.
    fn call(&self, device: &Device, method: &str, path: &str, body: Body, owner: Option<(u64, &Arc<AtomicBool>)>, wait: Duration) -> io::Result<(u16, Vec<u8>)> {
        let tcp = TcpStream::connect_timeout(&SocketAddr::new(device.address, device.port), CONNECT_WITHIN)?;
        tcp.set_nodelay(true)?;
        tcp.set_write_timeout(Some(STILL_FOR))?;
        tcp.set_read_timeout(Some(wait))?;
        if let Some((id, flag)) = owner {
            if flag.load(Ordering::SeqCst) {
                return Err(io::Error::other("cancelled"));
            }
            if let Some(slot) = self.outgoing.lock().unwrap().get_mut(&id) {
                slot.1 = tcp.try_clone().ok();
            }
        }
        let mut stream: Box<dyn ReadWrite> = if device.https {
            let name = ServerName::IpAddress(device.address.into());
            let tls = rustls::ClientConnection::new(self.client.clone(), name).map_err(io::Error::other)?;
            Box::new(rustls::StreamOwned::new(tls, tcp))
        } else {
            Box::new(tcp)
        };
        let host = SocketAddr::new(device.address, device.port);
        let (length, kind) = match &body {
            Body::None => (0, None),
            Body::Json(text) => (text.len() as u64, Some("application/json")),
            Body::File(_, size, _) => (*size, Some("application/octet-stream")),
        };
        let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Genoma\r\nContent-Length: {length}\r\nConnection: close\r\n");
        if let Some(kind) = kind {
            head.push_str(&format!("Content-Type: {kind}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes())?;
        match body {
            Body::None => {}
            Body::Json(text) => stream.write_all(text.as_bytes())?,
            Body::File(file, size, progress) => {
                let mut buf = vec![0u8; 256 * 1024];
                let mut left = size;
                while left > 0 {
                    if owner.is_some_and(|(_, f)| f.load(Ordering::SeqCst)) {
                        return Err(io::Error::other("cancelled"));
                    }
                    let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
                    let n = file.read(&mut buf[..want])?;
                    if n == 0 {
                        return Err(io::Error::other("the file got shorter"));
                    }
                    stream.write_all(&buf[..n])?;
                    left -= n as u64;
                    progress(n as u64);
                }
            }
        }
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        let answer = Head::read_answer(&mut reader)?;
        let mut body = BodyReader::new(&mut reader, &answer)?;
        let mut out = Vec::new();
        (&mut body).take(MOST_JSON).read_to_end(&mut out)?;
        Ok((answer.status, out))
    }
}

trait ReadWrite: Read + Write + Send {}
impl<T: Read + Write + Send> ReadWrite for T {}

enum Body<'a> {
    None,
    Json(&'a str),
    File(&'a mut fs::File, u64, &'a mut dyn FnMut(u64)),
}

/// Whether the other end of a waiting connection has gone.
fn closed(tcp: &TcpStream) -> bool {
    if tcp.set_nonblocking(true).is_err() {
        return false;
    }
    let mut b = [0u8; 1];
    let gone = match tcp.peek(&mut b) {
        Ok(n) => n == 0,
        Err(e) => e.kind() != io::ErrorKind::WouldBlock,
    };
    let _ = tcp.set_nonblocking(false);
    gone
}

/// Bytes a second over the last moments.
#[derive(Default)]
struct Meter {
    since: Option<Instant>,
    bytes: u64,
    rate: f64,
}

impl Meter {
    fn add(&mut self, n: u64) -> f64 {
        let now = Instant::now();
        let since = *self.since.get_or_insert(now);
        self.bytes += n;
        let span = now.duration_since(since).as_secs_f64();
        if span >= 0.5 {
            let fresh = self.bytes as f64 / span;
            self.rate = if self.rate == 0.0 { fresh } else { self.rate * 0.5 + fresh * 0.5 };
            self.since = Some(now);
            self.bytes = 0;
        }
        self.rate
    }
}

// ---- HTTP, as little of it as LocalSend needs ------------------------------

struct Head {
    method: String,
    path: String,
    query: HashMap<String, String>,
    status: u16,
    length: Option<u64>,
    chunked: bool,
    close: bool,
}

impl Head {
    /// A request's head; None when the connection ended between requests.
    fn read<R: BufRead>(r: &mut R) -> io::Result<Option<Head>> {
        let mut first = String::new();
        loop {
            first.clear();
            if r.read_line(&mut first)? == 0 {
                return Ok(None);
            }
            if !first.trim().is_empty() {
                break;
            }
        }
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let target = parts.next().unwrap_or("/");
        let version = parts.next().unwrap_or("HTTP/1.1");
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let query = query
            .split('&')
            .filter_map(|pair| pair.split_once('=').or(Some((pair, ""))))
            .filter(|(k, _)| !k.is_empty())
            .map(|(k, v)| (decode(k), decode(v)))
            .collect();
        let mut head = Head { method, path: decode(path), query, status: 0, length: None, chunked: false, close: version == "HTTP/1.0" };
        head.fields(r)?;
        Ok(Some(head))
    }

    fn read_answer<R: BufRead>(r: &mut R) -> io::Result<Head> {
        let mut first = String::new();
        if r.read_line(&mut first)? == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "no answer"));
        }
        let status = first.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| io::Error::other("not HTTP"))?;
        let mut head = Head { method: String::new(), path: String::new(), query: HashMap::new(), status, length: None, chunked: false, close: true };
        head.fields(r)?;
        // An answer with neither length nor chunks runs to the end.
        if head.length.is_none() && !head.chunked && (status == 204 || status == 304) {
            head.length = Some(0);
        }
        Ok(head)
    }

    fn fields<R: BufRead>(&mut self, r: &mut R) -> io::Result<()> {
        let mut line = String::new();
        let mut size = 0;
        loop {
            line.clear();
            if r.read_line(&mut line)? == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "head cut short"));
            }
            size += line.len();
            if size > 64 * 1024 {
                return Err(io::Error::other("head too long"));
            }
            let l = line.trim_end();
            if l.is_empty() {
                return Ok(());
            }
            let Some((name, value)) = l.split_once(':') else { continue };
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => self.length = value.parse().ok(),
                "transfer-encoding" => self.chunked = value.to_ascii_lowercase().contains("chunked"),
                "connection" => self.close = value.eq_ignore_ascii_case("close"),
                _ => {}
            }
        }
    }
}

/// A body, by its length, its chunks, or (an answer) to the end.
struct BodyReader<'a> {
    inner: &'a mut dyn BufRead,
    left: u64,
    chunked: bool,
    done: bool,
}

impl<'a> BodyReader<'a> {
    fn new<R: BufRead>(inner: &'a mut R, head: &Head) -> io::Result<BodyReader<'a>> {
        let (left, done) = match (head.chunked, head.length) {
            (true, _) => (0, false),
            (false, Some(n)) => (n, n == 0),
            // A request without either has no body; an answer runs to the end.
            (false, None) if head.status == 0 => (0, true),
            (false, None) => (u64::MAX, false),
        };
        Ok(BodyReader { inner, left, chunked: head.chunked, done })
    }

    fn json(&mut self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.take(MOST_JSON).read_to_end(&mut out)?;
        Ok(out)
    }

    /// Reads away what is left when it is little; false when the connection
    /// must close instead.
    fn drain_quickly(&mut self) -> bool {
        if self.done {
            return true;
        }
        if !self.chunked && self.left > 1 << 20 {
            return false;
        }
        io::copy(&mut self.take(1 << 20), &mut io::sink()).is_ok() && self.done
    }
}

impl Read for BodyReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.chunked && self.left == 0 {
            let mut line = String::new();
            self.inner.read_line(&mut line)?;
            if line.trim().is_empty() {
                // The CRLF after the previous chunk.
                line.clear();
                self.inner.read_line(&mut line)?;
            }
            let size = u64::from_str_radix(line.trim().split(';').next().unwrap_or("").trim(), 16).map_err(|_| io::Error::other("bad chunk"))?;
            if size == 0 {
                // Trailers, to the empty line.
                loop {
                    line.clear();
                    if self.inner.read_line(&mut line)? == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                self.done = true;
                return Ok(0);
            }
            self.left = size;
        }
        let want = buf.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            if self.left == u64::MAX {
                self.done = true;
                return Ok(0);
            }
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "body cut short"));
        }
        if self.left != u64::MAX {
            self.left -= n as u64;
            if !self.chunked && self.left == 0 {
                self.done = true;
            }
        }
        Ok(n)
    }
}

fn respond<W: Write>(w: &mut W, status: u16, body: &str, close: bool) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        _ => "Internal Server Error",
    };
    let kind = if body.is_empty() { "" } else { "Content-Type: application/json\r\n" };
    let connection = if close { "close" } else { "keep-alive" };
    write!(w, "HTTP/1.1 {status} {reason}\r\n{kind}Content-Length: {}\r\nConnection: {connection}\r\n\r\n{body}", body.len())?;
    w.flush()
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() && bytes[i + 1].is_ascii_hexdigit() && bytes[i + 2].is_ascii_hexdigit() => {
                let digit = |b: u8| (b as char).to_digit(16).unwrap_or(0) as u8;
                out.push(digit(bytes[i + 1]) * 16 + digit(bytes[i + 2]));
                i += 3;
                continue;
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ---- Certificates ----------------------------------------------------------

/// The certificate and its key, made once and kept.
fn identity(state: &Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let (cert_path, key_path) = (state.join("certificate.der"), state.join("key.der"));
    if let (Ok(cert), Ok(key)) = (fs::read(&cert_path), fs::read(&key_path))
        && !cert.is_empty()
        && !key.is_empty()
    {
        return Ok((cert, key));
    }
    let made = rcgen::generate_simple_self_signed(vec!["localsend".to_string()]).map_err(|e| format!("a certificate: {e}"))?;
    let cert = made.cert.der().to_vec();
    let key = made.signing_key.serialize_der();
    fs::create_dir_all(state).map_err(|e| format!("{}: {e}", state.display()))?;
    write_private(&key_path, &key).and_then(|()| write_private(&cert_path, &cert)).map_err(|e| format!("{}: {e}", state.display()))?;
    Ok((cert, key))
}

/// A file its owner alone can read.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(bytes)
}

/// The PINs kept, in the state folder.
const PINS: &str = "pins.json";

fn kept_pins(state: &Path) -> HashMap<String, (String, String)> {
    let Ok(text) = fs::read(state.join(PINS)) else { return HashMap::new() };
    let all = serde_json::from_slice::<Value>(&text).unwrap_or_default();
    all.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(f, k)| Some((f.clone(), (k["alias"].as_str().unwrap_or("").to_string(), k["pin"].as_str()?.to_string()))))
        .collect()
}

#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

// ---- The machine -----------------------------------------------------------

fn listening(port: u16) -> io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    s.set_reuse_address(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
    s.listen(64)?;
    Ok(s.into())
}

fn discovery_socket(port: u16) -> io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    s.set_reuse_port(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
    s.set_multicast_loop_v4(true)?;
    let mut joined = false;
    for interface in interfaces() {
        joined |= s.join_multicast_v4(&GROUP, &interface).is_ok();
    }
    if !joined {
        s.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED)?;
    }
    Ok(s.into())
}

/// The IPv4 addresses of the interfaces that are up and carry multicast.
fn interfaces() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills the list, freed below; each entry is read
    // only while the list lives.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut at = list;
        while !at.is_null() {
            let i = &*at;
            let flags = i.ifa_flags;
            if !i.ifa_addr.is_null()
                && i32::from((*i.ifa_addr).sa_family) == libc::AF_INET
                && flags & libc::IFF_UP as u32 != 0
                && flags & libc::IFF_MULTICAST as u32 != 0
            {
                let a = &*(i.ifa_addr as *const libc::sockaddr_in);
                let ip = Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr));
                if !out.contains(&ip) {
                    out.push(ip);
                }
            }
            at = i.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    out
}

fn host_name() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "Linux".into())
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// The XDG downloads folder (`user-dirs.dirs`), else ~/Downloads.
pub fn downloads() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config"));
    fs::read_to_string(config.join("user-dirs.dirs"))
        .ok()
        .and_then(|text| {
            text.lines().find_map(|l| {
                let v = l.trim().strip_prefix("XDG_DOWNLOAD_DIR=")?.trim().trim_matches('"');
                Some(PathBuf::from(v.replace("$HOME", &home().to_string_lossy())))
            })
        })
        .unwrap_or_else(|| home().join("Downloads"))
}

fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/state")).join("genoma/localsend")
}

fn random_id() -> String {
    let mut b = [0u8; 16];
    if fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).is_err() {
        let t = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        b = t.to_le_bytes();
    }
    hex(&b)
}

/// The name a certificate goes by, in upper case as LocalSend writes it: from
/// 1.19 on it compares letter by letter, and one in lower case was not "the
/// selected device" (a favourite could not be added).
fn fingerprint_of(cert: &[u8]) -> String {
    hex(&Sha256::digest(cert)).to_uppercase()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A name sent from elsewhere, made safe to write under the folder: its
/// folders kept, nothing that climbs out or hides.
fn clean_name(name: &str) -> Option<String> {
    let parts: Vec<String> = name
        .split(['/', '\\'])
        .map(|p| p.chars().filter(|c| !c.is_control()).collect::<String>())
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty() && p != ".")
        .collect();
    if parts.is_empty() || parts.iter().any(|p| p == "..") {
        return None;
    }
    let parts: Vec<String> = parts.into_iter().map(|p| if p.starts_with('.') { format!("_{p}") } else { p }).collect();
    Some(parts.join("/"))
}

/// The path itself if free, else "name (2).ext", "name (3).ext", …
fn unique(path: &Path) -> PathBuf {
    if fs::symlink_metadata(path).is_err() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..).map(|n| path.with_file_name(format!("{stem} ({n}){ext}"))).find(|p| fs::symlink_metadata(p).is_err()).unwrap_or_else(|| path.to_path_buf())
}

/// A file as one item, a folder as its files under its name.
fn gather(path: &Path, inside: Option<&str>, items: &mut Vec<Item>) -> io::Result<()> {
    let meta = fs::metadata(path)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let name = match inside {
        Some(dir) => format!("{dir}/{name}"),
        None => name,
    };
    if meta.is_dir() {
        let mut entries: Vec<PathBuf> = fs::read_dir(path)?.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort();
        for entry in entries {
            // A link to a folder is not followed: it can loop.
            if fs::symlink_metadata(&entry).is_ok_and(|m| m.file_type().is_symlink()) && entry.is_dir() {
                continue;
            }
            gather(&entry, Some(&name), items)?;
        }
    } else if meta.is_file() {
        let kind = crate::mime::database().of(path).to_string();
        items.push(Item { name, size: meta.len(), kind, path: Some(path.to_path_buf()) });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_elsewhere_stay_inside_the_folder() {
        assert_eq!(clean_name("photo.jpg").as_deref(), Some("photo.jpg"));
        assert_eq!(clean_name("Trip/1.jpg").as_deref(), Some("Trip/1.jpg"));
        assert_eq!(clean_name("/etc/passwd").as_deref(), Some("etc/passwd"));
        assert_eq!(clean_name("../../.bashrc"), None);
        assert_eq!(clean_name("a/./b").as_deref(), Some("a/b"));
        assert_eq!(clean_name(".hidden").as_deref(), Some("_.hidden"));
        assert_eq!(clean_name("   "), None);
        assert_eq!(clean_name("a\\..\\b"), None);
    }

    #[test]
    fn query_text_round_trips() {
        assert_eq!(decode(&encode("a b/c?d=é")), "a b/c?d=é");
        assert_eq!(decode("%zz"), "%zz");
        assert_eq!(decode("100%"), "100%");
    }

    use calloop::{
        EventLoop,
        channel::{Event as ChannelEvent, channel},
    };
    use std::rc::Rc;

    struct Side {
        service: Rc<LocalSend>,
        folder: PathBuf,
    }

    fn side(ev: &EventLoop<'static, ()>, root: &Path, name: &str) -> Side {
        let service = Rc::new(LocalSend::default());
        let (post, updates) = channel();
        let s = service.clone();
        ev.handle()
            .insert_source(updates, move |e, _, _| {
                if let ChannelEvent::Msg(u) = e {
                    s.apply(u);
                }
            })
            .unwrap();
        service.connect(post);
        let folder = root.join(name).join("in");
        service.start(Options { alias: name.into(), folder: folder.clone(), receive: true, port: 0, discovery: None, state: root.join(name).join("state") });
        Side { service, folder }
    }

    fn until(ev: &mut EventLoop<'static, ()>, what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(15);
        while !done() {
            assert!(Instant::now() < end, "waited too long for {what}");
            ev.dispatch(Some(Duration::from_millis(20)), &mut ()).unwrap();
        }
    }

    fn shared(s: &Side) -> Arc<Shared> {
        s.service.shared.lock().unwrap().clone().unwrap()
    }

    fn last(s: &Side) -> Transfer {
        s.service.transfers().last().cloned().unwrap()
    }

    #[test]
    fn two_machines_find_each_other_and_move_files() {
        let root = std::env::temp_dir().join(format!("genoma-localsend-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut ev: EventLoop<'static, ()> = EventLoop::try_new().unwrap();
        let a = side(&ev, &root, "Alpha");
        let b = side(&ev, &root, "Beta");
        until(&mut ev, "both running", || a.service.running() && b.service.running());
        assert_ne!(a.service.fingerprint(), b.service.fingerprint());
        // The fingerprint is the kept certificate's: the same after a restart.
        let fingerprint = a.service.fingerprint();
        assert_eq!(identity(&root.join("Alpha/state")).map(|(c, _)| fingerprint_of(&c)), Ok(fingerprint.clone()));
        assert!(fingerprint.len() == 64 && !fingerprint.contains(|c: char| c.is_ascii_lowercase()), "as LocalSend writes it: {fingerprint}");

        // Found: Beta registers with Alpha, as it would answering a datagram.
        let alpha_port = *shared(&a).port.lock().unwrap();
        let alpha = Device { fingerprint: String::new(), alias: String::new(), model: String::new(), kind: "desktop".into(), address: Ipv4Addr::LOCALHOST.into(), port: alpha_port, https: true };
        shared(&b).register(&alpha).unwrap();
        until(&mut ev, "each to know the other", || a.service.devices().len() == 1 && b.service.devices().len() == 1);
        let beta = a.service.devices()[0].clone();
        assert_eq!((beta.alias.as_str(), beta.kind.as_str(), beta.model.as_str()), ("Beta", "desktop", "Linux"));
        assert_eq!(b.service.devices()[0].alias, "Alpha");

        // A file and a folder, asked, accepted, written whole.
        let out = root.join("Alpha/out");
        fs::create_dir_all(out.join("Trip/day 2")).unwrap();
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(out.join("photo.jpg"), &big).unwrap();
        fs::write(out.join("Trip/notes.txt"), "sea").unwrap();
        fs::write(out.join("Trip/day 2/map.txt"), "hill").unwrap();
        let id = a.service.send(&beta.fingerprint, &[out.join("photo.jpg"), out.join("Trip")]).unwrap();
        until(&mut ev, "Beta to be asked", || b.service.transfers().iter().any(|t| t.stage == Stage::Asking));
        assert_eq!(a.service.transfers()[0].stage, Stage::Waiting);
        let asked = last(&b);
        assert_eq!(asked.peer.alias, "Alpha");
        let mut names: Vec<&str> = asked.items.iter().map(|i| i.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["Trip/day 2/map.txt", "Trip/notes.txt", "photo.jpg"]);
        assert_eq!(asked.total, 3_000_007);
        b.service.answer(asked.id, true);
        until(&mut ev, "both done", || a.service.transfers()[0].stage == Stage::Done && last(&b).stage == Stage::Done);
        assert_eq!(a.service.transfers()[0].id, id);
        assert_eq!(fs::read(b.folder.join("photo.jpg")).unwrap(), big);
        assert_eq!(fs::read_to_string(b.folder.join("Trip/day 2/map.txt")).unwrap(), "hill");
        assert!(last(&b).items.iter().all(|i| i.path.as_ref().is_some_and(|p| p.starts_with(&b.folder))));
        assert_eq!(last(&b).moved, 3_000_007);

        // Again: the names taken are numbered, nothing overwritten.
        a.service.send(&beta.fingerprint, &[out.join("photo.jpg")]).unwrap();
        until(&mut ev, "the second ask", || last(&b).stage == Stage::Asking);
        b.service.answer(last(&b).id, true);
        until(&mut ev, "the second done", || last(&b).stage == Stage::Done);
        assert!(b.folder.join("photo (2).jpg").exists());

        // Declined.
        a.service.send(&beta.fingerprint, &[out.join("Trip/notes.txt")]).unwrap();
        until(&mut ev, "the third ask", || last(&b).stage == Stage::Asking);
        b.service.answer(last(&b).id, false);
        until(&mut ev, "Alpha told no", || last(&a).stage == Stage::Declined);
        assert_eq!(last(&b).stage, Stage::Declined);

        // One at a time: a second while the first asks is busy.
        a.service.send(&beta.fingerprint, &[out.join("Trip/notes.txt")]).unwrap();
        until(&mut ev, "the fourth ask", || last(&b).stage == Stage::Asking);
        let first = last(&b).id;
        a.service.send(&beta.fingerprint, &[out.join("Trip/notes.txt")]).unwrap();
        until(&mut ev, "the fifth busy", || last(&a).stage == Stage::Busy);

        // The sender gives up while asked: the question goes.
        let waiting = a.service.transfers().iter().find(|t| t.stage == Stage::Waiting).unwrap().id;
        a.service.cancel(waiting);
        until(&mut ev, "Beta's question gone", || b.service.transfers().iter().find(|t| t.id == first).is_some_and(|t| t.stage == Stage::Cancelled));
        until(&mut ev, "Alpha's cancelled", || a.service.transfers().iter().find(|t| t.id == waiting).is_some_and(|t| t.stage == Stage::Cancelled));

        // Not receiving: told no at once.
        let options = shared(&b).options.lock().unwrap().clone();
        b.service.start(Options { receive: false, ..options });
        a.service.send(&beta.fingerprint, &[out.join("Trip/notes.txt")]).unwrap();
        until(&mut ev, "declined at once", || last(&a).stage == Stage::Declined);

        // Forgotten once over.
        let over = last(&a).id;
        a.service.forget(over);
        assert!(a.service.transfers().iter().all(|t| t.id != over));

        a.service.stop();
        b.service.stop();
        assert!(!a.service.running());
        fs::remove_dir_all(&root).unwrap();
    }

    /// A device that wants a PIN, as LocalSend's server does: 401 without
    /// it or with a wrong one, 429 from the third wrong one on; and says no
    /// to the transfer itself (403). What each request asked goes out.
    fn wants_a_pin(pin: Arc<Mutex<String>>) -> (u16, mpsc::Receiver<String>) {
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        let (told, asked) = mpsc::channel();
        std::thread::spawn(move || {
            let mut wrong = 0;
            for conn in server.incoming() {
                let mut conn = BufReader::new(conn.unwrap());
                let (mut first, mut length) = (String::new(), 0);
                conn.read_line(&mut first).unwrap();
                loop {
                    let mut line = String::new();
                    conn.read_line(&mut line).unwrap();
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    if line.trim().is_empty() {
                        break;
                    }
                }
                conn.read_exact(&mut vec![0; length]).unwrap();
                let path = first.split(' ').nth(1).unwrap().to_string();
                let given = path.split_once("?pin=").map(|(_, p)| decode(p));
                let status = if wrong >= 3 {
                    429
                } else if given.as_ref() == Some(&*pin.lock().unwrap()) {
                    403
                } else {
                    wrong += i32::from(given.is_some());
                    401
                };
                let _ = told.send(path);
                write!(conn.get_mut(), "HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
        });
        (port, asked)
    }

    #[test]
    fn a_pin_is_asked_for_tried_and_kept() {
        let root = std::env::temp_dir().join(format!("genoma-localsend-pin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut ev: EventLoop<'static, ()> = EventLoop::try_new().unwrap();
        let a = side(&ev, &root, "Alpha");
        until(&mut ev, "it to run", || a.service.running());
        let pin = Arc::new(Mutex::new("12 é".to_string()));
        let (port, asked) = wants_a_pin(pin.clone());
        let see = |s: &Side| shared(s).seen(&json!({ "fingerprint": "F", "alias": "Phone", "port": port, "protocol": "http" }), Ipv4Addr::LOCALHOST.into());
        see(&a);
        until(&mut ev, "the phone", || a.service.devices().len() == 1);
        let file = root.join("a.txt");
        fs::write(&file, "x").unwrap();
        let send = |s: &Side| s.service.send("F", std::slice::from_ref(&file)).unwrap();
        let kept = root.join("Alpha/state").join(PINS);

        // Asked, wrong, asked again, right: the answer is the phone's own.
        let id = send(&a);
        until(&mut ev, "the question", || a.service.transfers().last().is_some_and(|t| t.stage == Stage::Pin));
        assert_eq!((last(&a).error.as_str(), asked.recv().unwrap().contains("pin")), ("", false));
        a.service.pin(id, "00", true);
        until(&mut ev, "the wrong one", || last(&a).stage == Stage::Pin && !last(&a).error.is_empty());
        assert_eq!(last(&a).error, "that PIN is not right");
        assert!(!kept.exists() && a.service.remembered().is_empty());
        a.service.pin(id, "12 é", true);
        until(&mut ev, "the phone's no", || last(&a).stage == Stage::Declined);
        assert_eq!(last(&a).error, "");
        until(&mut ev, "it kept", || a.service.remembered() == [("F".to_string(), "Phone".to_string())]);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&kept).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(asked.try_iter().count(), 2);

        // Kept across a restart, on another port; the ids go on.
        let taken = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let options = Options { port: taken.local_addr().unwrap().port(), ..shared(&a).options.lock().unwrap().clone() };
        a.service.start(options.clone());
        until(&mut ev, "a port taken to fail", || !a.service.running() && !a.service.error().is_empty());
        a.service.start(Options { port: 0, ..options });
        until(&mut ev, "it to run again", || a.service.running() && a.service.devices().is_empty());
        see(&a);
        until(&mut ev, "the phone again", || a.service.devices().len() == 1);
        let second = send(&a);
        until(&mut ev, "no question", || last(&a).id == second && last(&a).stage == Stage::Declined);
        assert_eq!(asked.try_iter().count(), 1);

        // Changed there: the one kept goes, and it is asked for.
        *pin.lock().unwrap() = "77".into();
        let third = send(&a);
        until(&mut ev, "the question again", || last(&a).id == third && last(&a).stage == Stage::Pin);
        assert_eq!(last(&a).error, "the PIN kept is not right any more");
        assert!(a.service.remembered().is_empty());
        // Right, not to be kept.
        a.service.pin(third, "77", false);
        until(&mut ev, "the no again", || last(&a).stage == Stage::Declined);
        assert!(a.service.remembered().is_empty() && kept_pins(&root.join("Alpha/state")).is_empty());

        // Cancelled at the question.
        let fourth = send(&a);
        until(&mut ev, "the fourth question", || last(&a).id == fourth && last(&a).stage == Stage::Pin);
        a.service.cancel(fourth);
        until(&mut ev, "it cancelled", || last(&a).stage == Stage::Cancelled);

        // Too many wrong ones.
        let fifth = send(&a);
        until(&mut ev, "the fifth question", || last(&a).id == fifth && last(&a).stage == Stage::Pin);
        a.service.pin(fifth, "0", false);
        until(&mut ev, "no more", || last(&a).stage == Stage::Failed || (last(&a).stage == Stage::Pin && !last(&a).error.is_empty()));
        if last(&a).stage == Stage::Pin {
            a.service.pin(fifth, "0", false);
        }
        until(&mut ev, "no more at all", || last(&a).stage == Stage::Failed);
        assert_eq!(last(&a).error, "Phone takes no more PINs, after too many wrong ones");
        a.service.stop();
        fs::remove_dir_all(&root).unwrap();
    }

    /// Run alone in a network of its own, multicast on its loopback (no
    /// datagram reaches a real network):
    /// `unshare -rn sh -c 'ip link set lo up multicast on && ip route add
    /// 224.0.0.0/4 dev lo && cargo test -p genoma-services --lib -- --ignored
    /// multicast'`.
    #[test]
    #[ignore]
    fn multicast_finds_the_others() {
        let root = std::env::temp_dir().join(format!("genoma-localsend-mc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut ev: EventLoop<'static, ()> = EventLoop::try_new().unwrap();
        let a = side(&ev, &root, "Alpha");
        let b = side(&ev, &root, "Beta");
        let options = |s: &Side| Options { discovery: Some(PORT), ..shared(s).options.lock().unwrap().clone() };
        let (oa, ob) = (options(&a), options(&b));
        // Moved to discovery: started again.
        a.service.start(oa);
        b.service.start(ob);
        until(&mut ev, "each to hear the other", || a.service.devices().len() == 1 && b.service.devices().len() == 1);
        assert_eq!(a.service.devices()[0].alias, "Beta");
        // Renamed: said again at once.
        let renamed = Options { alias: "Gamma".into(), ..shared(&b).options.lock().unwrap().clone() };
        b.service.start(renamed);
        until(&mut ev, "the new name", || a.service.devices().first().is_some_and(|d| d.alias == "Gamma"));
        b.service.stop();
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_taken_name_is_numbered() {
        let dir = std::env::temp_dir().join(format!("genoma-localsend-unique-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.txt"), "x").unwrap();
        fs::write(dir.join("a (2).txt"), "x").unwrap();
        assert_eq!(unique(&dir.join("a.txt")), dir.join("a (3).txt"));
        assert_eq!(unique(&dir.join("b")), dir.join("b"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
