//! Folders on other machines, as gvfs mounts them for the user: Windows
//! shares (SMB) and SFTP. No root and no fstab: gvfs runs in the session,
//! keeps the passwords in the keyring, and shows each mount to every
//! program as a folder of `$XDG_RUNTIME_DIR/gvfs`.
//!
//! gvfs is spoken to over the session bus, as GLib does
//! (`org.gtk.vfs.MountTracker`): a mount is asked for with the path of a
//! `MountOperation` object of ours, which gvfs calls when it needs the
//! password or has a question (an SSH host not seen before). What the
//! caller gave is answered once; asked again, it was wrong, and the attempt
//! ends saying so rather than holding a dialog of its own.
//!
//! Nothing here touches a mounted folder on the bus thread or the main one:
//! a server that is gone holds whoever asks for as long as it likes. Its
//! free space is read on a thread of its own, when it is mounted and when
//! asked (`measure`).

use std::{
    cell::RefCell,
    collections::HashMap,
    net::{TcpStream, ToSocketAddrs},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use calloop::channel::Sender;
use futures_channel::oneshot;
use futures_util::{StreamExt, future::Either};
use genoma_core::reactive::{Signal, batch};
use zbus::{MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Variant, message::Type};

use crate::bus::{self, Bus};

const DAEMON: &str = "org.gtk.vfs.Daemon";
const TRACKER_PATH: &str = "/org/gtk/vfs/mounttracker";
const TRACKER: &str = "org.gtk.vfs.MountTracker";
const SETTLE: Duration = Duration::from_millis(100);
/// A server that does not take the connection in this long is not there.
const REACH: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Smb,
    Sftp,
}

impl Kind {
    pub fn scheme(self) -> &'static str {
        match self {
            Kind::Smb => "smb",
            Kind::Sftp => "sftp",
        }
    }
    /// gvfs's name for a mount of it.
    fn spec(self) -> &'static str {
        match self {
            Kind::Smb => "smb-share",
            Kind::Sftp => "sftp",
        }
    }
    fn port(self) -> u16 {
        match self {
            Kind::Smb => 445,
            Kind::Sftp => 22,
        }
    }
}

/// Where a share is: what a person types, understood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub kind: Kind,
    pub host: String,
    /// Only when it is not the usual one.
    pub port: Option<u16>,
    /// SMB's first folder; empty for SFTP.
    pub share: String,
    /// Below the share, with no slash at either end; for SFTP from the
    /// root, empty the user's own folder.
    pub path: String,
    pub user: Option<String>,
    pub domain: Option<String>,
}

fn decoded(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex))
        {
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn encoded(text: &str, keep: &[u8]) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) || keep.contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl Address {
    /// `\\nas\films`, `//nas/films`, `smb://me@nas/films/old`,
    /// `sftp://me@host:2222/srv`. A password in it is dropped, never kept.
    /// Else why not, in words.
    pub fn parse(text: &str) -> Result<Address, String> {
        let text = text.trim();
        let (kind, rest, uri) = if let Some(rest) = text.strip_prefix(r"\\") {
            (Kind::Smb, rest.replace('\\', "/"), false)
        } else if let Some(rest) = text.strip_prefix("//") {
            (Kind::Smb, rest.to_owned(), false)
        } else if let Some((scheme, rest)) = text.split_once("://") {
            let kind = match scheme.to_ascii_lowercase().as_str() {
                "smb" | "cifs" => Kind::Smb,
                "sftp" | "ssh" => Kind::Sftp,
                other => return Err(format!("{other}:// is not supported, only smb:// and sftp://")),
            };
            (kind, rest.to_owned(), true)
        } else {
            return Err(r"Write it as \\server\folder or sftp://server".into());
        };
        let plain = |s: &str| if uri { decoded(s) } else { s.to_owned() };
        let (place, path) = rest.split_once('/').unwrap_or((&rest, ""));
        let (who, host) = match place.rsplit_once('@') {
            Some((who, host)) if uri => (Some(who), host),
            _ => (None, place),
        };
        let (mut user, mut domain) = (None, None);
        if let Some(who) = who {
            let who = who.split(':').next().unwrap_or_default();
            let (d, u) = who.split_once(';').map_or((None, who), |(d, u)| (Some(d), u));
            user = Some(plain(u)).filter(|u| !u.is_empty());
            domain = d.map(plain).filter(|d| !d.is_empty());
        }
        let (host, port) = if let Some(v6) = host.strip_prefix('[') {
            let (h, after) = v6.split_once(']').ok_or("The address has no closing ]")?;
            (h, after.strip_prefix(':'))
        } else {
            match host.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (host, None),
            }
        };
        let port = match port {
            Some(p) if !p.is_empty() => Some(p.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| format!("{p} is not a port"))?),
            _ => None,
        };
        let host = plain(host).to_ascii_lowercase();
        if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control() || c == '/') || host.starts_with('-') {
            return Err("No server in the address".into());
        }
        let mut parts: Vec<String> = path.split('/').map(plain).filter(|p| !p.is_empty() && p != ".").collect();
        if parts.iter().any(|p| p == ".." || p.contains(['/', '\0'])) {
            return Err("The address goes back up with ..".into());
        }
        let share = if kind == Kind::Smb {
            if parts.is_empty() {
                return Err(format!(r"Which folder of {host}? Write it after the name: \\{host}\folder"));
            }
            parts.remove(0)
        } else {
            String::new()
        };
        Ok(Address { kind, host, port: port.filter(|p| *p != kind.port()), share, path: parts.join("/"), user, domain })
    }

    /// The one way it is written, what it is known by.
    pub fn uri(&self) -> String {
        let mut out = format!("{}://", self.kind.scheme());
        if let Some(user) = &self.user {
            if let Some(domain) = &self.domain {
                out += &format!("{};", encoded(domain, b""));
            }
            out += &format!("{}@", encoded(user, b""));
        }
        out += &if self.host.contains(':') { format!("[{}]", self.host) } else { encoded(&self.host, b"") };
        if let Some(port) = self.port {
            out += &format!(":{port}");
        }
        for part in [&self.share, &self.path] {
            if !part.is_empty() {
                out += &format!("/{}", encoded(part, b"/"));
            }
        }
        out
    }

    /// Said short: the folder, else the server.
    pub fn name(&self) -> String {
        let last = self.path.rsplit('/').next().unwrap_or_default();
        [last, &self.share, &self.host].into_iter().find(|s| !s.is_empty()).unwrap_or_default().to_owned()
    }

    /// As gvfs names the place to mount: bytes, each ending in a zero.
    fn mount_spec(&self) -> Spec<'static> {
        let bytes = |s: &str| Variant::from([s.as_bytes(), &[0]].concat());
        let mut items = HashMap::from([("type".to_owned(), bytes(self.kind.spec()))]);
        match self.kind {
            Kind::Smb => {
                items.insert("server".into(), bytes(&self.host));
                items.insert("share".into(), bytes(&self.share));
                if let Some(domain) = &self.domain {
                    items.insert("domain".into(), bytes(domain));
                }
            }
            Kind::Sftp => {
                // An IPv6 address keeps its brackets there.
                let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
                items.insert("host".into(), bytes(&host));
            }
        }
        if let Some(user) = &self.user {
            items.insert("user".into(), bytes(user));
        }
        if let Some(port) = self.port {
            items.insert("port".into(), bytes(&port.to_string()));
        }
        (b"/\0".to_vec(), items)
    }

    /// Whether a mount is the one this address is in. A user is compared
    /// only where both say one: gvfs leaves it out when none was asked for.
    fn is_in(&self, mount: &Address) -> bool {
        self.kind == mount.kind
            && self.host.eq_ignore_ascii_case(&mount.host)
            && self.port == mount.port
            && self.share.to_lowercase() == mount.share.to_lowercase()
            && match (&self.user, &mount.user) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }
}

type Spec<'a> = (Vec<u8>, HashMap<String, Variant<'a>>);
type Info = (
    String, OwnedObjectPath, String, String, String, String, String, String, bool, Vec<u8>, (Vec<u8>, HashMap<String, OwnedVariant>), Vec<u8>,
);

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.split(|b| *b == 0).next().unwrap_or_default()).into_owned()
}

/// A share gvfs has mounted, this program's doing or another's.
#[derive(Clone, Debug, PartialEq)]
pub struct Mount {
    pub address: Address,
    /// Its folder, where every program reads it.
    pub path: String,
    /// Where it opens: a user's own folder over SFTP.
    start: String,
    owner: String,
    object: String,
}

fn mount(info: Info) -> Option<Mount> {
    let (owner, object, _, _, _, _, _, _, _, fuse, (_, items), start) = info;
    let item = |key: &str| {
        let bytes = Vec::<u8>::try_from(items.get(key)?.clone()).ok()?;
        Some(text(&bytes)).filter(|t| !t.is_empty())
    };
    let kind = match item("type")?.as_str() {
        "smb-share" => Kind::Smb,
        "sftp" => Kind::Sftp,
        _ => return None,
    };
    let host = item(if kind == Kind::Smb { "server" } else { "host" })?;
    let address = Address {
        kind,
        host: host.trim_start_matches('[').trim_end_matches(']').to_owned(),
        port: item("port").and_then(|p| p.parse().ok()).filter(|p| *p != kind.port()),
        share: if kind == Kind::Smb { item("share")? } else { String::new() },
        path: String::new(),
        user: item("user"),
        domain: item("domain"),
    };
    // With no FUSE there is no folder for anyone to read.
    let path = Some(text(&fuse)).filter(|p| !p.is_empty())?;
    Some(Mount { address, path, start: text(&start), owner, object: object.as_str().to_owned() })
}

/// What gvfs asked, to be answered by the person.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub message: String,
    pub choices: Vec<String>,
}

/// How an address stands, when it has been asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// "connecting", "disconnecting" or "".
    pub busy: &'static str,
    /// Why the last attempt failed: "password" (one is needed), "refused"
    /// (the one given is wrong), "unreachable", "missing" (gvfs, or its
    /// part for this kind, is not installed), "busy" (files open on it),
    /// "failed", or "".
    pub error: &'static str,
    /// The same in words.
    pub message: String,
    pub question: Option<Question>,
}

/// What to say when gvfs asks who it is.
#[derive(Clone, Default)]
pub struct Login {
    pub password: Option<String>,
    /// Kept in the keyring, once it has been right.
    pub remember: bool,
}

pub enum Update {
    Mounts(Vec<Mount>),
    State(String, State),
    /// Bytes left and in all, by the mount's path.
    Room(String, u64, u64),
}

type Answers = Arc<Mutex<HashMap<String, oneshot::Sender<Option<u32>>>>>;
type Failure = (&'static str, String);

pub struct Shares {
    mounts: Signal<Vec<Mount>>,
    states: Signal<HashMap<String, State>>,
    room: Signal<HashMap<String, (u64, u64)>>,
    answers: Answers,
    cancels: RefCell<HashMap<String, oneshot::Sender<()>>>,
    bus: RefCell<Option<(Bus, Sender<Update>)>>,
}

impl Default for Shares {
    fn default() -> Self {
        Shares {
            mounts: Signal::new(Vec::new()),
            states: Signal::new(HashMap::new()),
            room: Signal::new(HashMap::new()),
            answers: Answers::default(),
            cancels: RefCell::default(),
            bus: RefCell::new(None),
        }
    }
}

/// The object gvfs talks to while it mounts one share.
struct Operation {
    uri: String,
    user: Option<String>,
    domain: Option<String>,
    login: Login,
    /// Whether what was given has been told, and whether nobody in
    /// particular has been tried (a folder open to all).
    told: bool,
    nobody: bool,
    /// Why it was given up, for the attempt to say.
    gave_up: Arc<Mutex<Option<Failure>>>,
    answers: Answers,
    post: Sender<Update>,
}

const NEED_PASSWORD: u32 = 1;
const NEED_USERNAME: u32 = 2;
const SAVING_SUPPORTED: u32 = 8;
const ANONYMOUS_SUPPORTED: u32 = 16;

#[zbus::interface(name = "org.gtk.vfs.MountOperation")]
impl Operation {
    /// (handled, aborted, password, user, domain, anonymous, save).
    async fn ask_password(&mut self, _message: String, default_user: String, default_domain: String, flags: u32) -> (bool, bool, String, String, String, bool, u32) {
        if flags & ANONYMOUS_SUPPORTED != 0 && self.user.is_none() && self.login.password.is_none() && !self.nobody {
            self.nobody = true;
            return (true, false, String::new(), String::new(), String::new(), true, 0);
        }
        let abort = (true, true, String::new(), String::new(), String::new(), false, 0);
        let mut why = None;
        if self.told {
            why = Some(("refused", "The user or the password is wrong"));
        } else if flags & NEED_PASSWORD != 0 && self.login.password.is_none() {
            why = Some(("password", "It asks for a password"));
        } else if flags & NEED_USERNAME != 0 && self.user.is_none() && default_user.is_empty() {
            why = Some(("password", "It asks for a user"));
        }
        if let Some((error, message)) = why {
            *self.gave_up.lock().unwrap() = Some((error, message.to_owned()));
            return abort;
        }
        self.told = true;
        let save = if self.login.remember && flags & SAVING_SUPPORTED != 0 { 2 } else { 0 };
        let password = self.login.password.clone().unwrap_or_default();
        (true, false, password, self.user.clone().unwrap_or(default_user), self.domain.clone().unwrap_or(default_domain), false, save)
    }

    /// (handled, aborted, choice).
    async fn ask_question(&mut self, message: String, choices: Vec<String>) -> (bool, bool, u32) {
        let (send, receive) = oneshot::channel();
        self.answers.lock().unwrap().insert(self.uri.clone(), send);
        let state = |question| State { busy: "connecting", question, ..State::default() };
        let _ = self.post.send(Update::State(self.uri.clone(), state(Some(Question { message, choices }))));
        let answer = receive.await.ok().flatten();
        let _ = self.post.send(Update::State(self.uri.clone(), state(None)));
        match answer {
            Some(choice) => (true, false, choice),
            None => {
                *self.gave_up.lock().unwrap() = Some(("", String::new()));
                (true, true, 0)
            }
        }
    }

    /// (handled, aborted, choice): nobody is asked which programs to close.
    async fn show_processes(&self, _message: String, _choices: Vec<String>, _processes: Vec<i32>) -> (bool, bool, u32) {
        (false, true, 0)
    }

    async fn show_unmount_progress(&self, _message: String, _time_left: i64, _bytes_left: i64) {}

    async fn aborted(&self) {}
}

/// GIO's error behind a D-Bus one, by its number, and what was said.
fn failure(e: &zbus::Error) -> Failure {
    let zbus::Error::MethodError(name, said, _) = e else { return ("failed", e.to_string()) };
    let name = name.as_str();
    let said = said.clone().unwrap_or_default();
    if name.ends_with("ServiceUnknown") || name.ends_with("NameHasNoOwner") {
        return ("missing", "gvfs is not installed".into());
    }
    let code = name.rsplit_once(".Code").and_then(|(_, n)| n.parse::<u32>().ok());
    let kind = match code {
        Some(14) => "refused",
        Some(15) => "missing",
        Some(24 | 31 | 36 | 38 | 39) => "unreachable",
        Some(26) => "busy",
        _ => "failed",
    };
    (kind, if said.is_empty() { name.rsplit('.').next().unwrap_or(name).to_owned() } else { said })
}

async fn tracker(conn: &zbus::Connection) -> zbus::Result<zbus::Proxy<'static>> {
    zbus::Proxy::new(conn, DAEMON, TRACKER_PATH, TRACKER).await
}

async fn read(conn: &zbus::Connection) -> zbus::Result<Vec<Mount>> {
    let list: Vec<Info> = tracker(conn).await?.call("ListMounts2", &(false,)).await?;
    let mut out: Vec<Mount> = list.into_iter().filter_map(mount).collect();
    out.sort_by_key(|m| m.address.uri());
    Ok(out)
}

/// Whether a server takes a connection: asked first, since gvfs waits for a
/// machine that is off far longer. A name this machine cannot resolve is
/// left to gvfs, which knows Windows' own names too.
async fn reached(host: String, port: u16) -> bool {
    let (send, receive) = oneshot::channel();
    let asked = std::thread::Builder::new().name("genoma-reach".into()).spawn(move || {
        let found: Vec<_> = (host.as_str(), port).to_socket_addrs().map(Iterator::collect).unwrap_or_default();
        let _ = send.send(found.is_empty() || found.iter().take(3).any(|a| TcpStream::connect_timeout(a, REACH).is_ok()));
    });
    asked.is_err() || receive.await.unwrap_or(true)
}

/// An object path nobody else on the bus can guess: who calls it is told
/// the password.
fn operation_path() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let mut secret = [0u8; 16];
    // SAFETY: the kernel fills a buffer of the length given.
    let got = unsafe { libc::getrandom(secret.as_mut_ptr().cast(), secret.len(), 0) };
    assert_eq!(got, secret.len() as isize, "the kernel's random bytes");
    let secret: String = secret.iter().map(|b| format!("{b:02x}")).collect();
    format!("/org/gtk/vfs/mountop/{}_{secret}", COUNT.fetch_add(1, Ordering::Relaxed))
}

async fn attach(conn: &zbus::Connection, address: &Address, login: Login, answers: Answers, post: Sender<Update>) -> Result<(), Failure> {
    let failed = |e: zbus::Error| failure(&e);
    let tracker = tracker(conn).await.map_err(failed)?;
    let kinds: Vec<String> = tracker.call("ListMountTypes", &()).await.map_err(failed)?;
    if !kinds.iter().any(|k| k == address.kind.spec()) {
        let part = if address.kind == Kind::Smb { "gvfs-smb" } else { "gvfs" };
        return Err(("missing", format!("{part} is not installed")));
    }
    // Only SMB: ssh's own configuration may say another host and port.
    if address.kind == Kind::Smb && !reached(address.host.clone(), address.port.unwrap_or(Kind::Smb.port())).await {
        return Err(("unreachable", format!("{} does not answer", address.host)));
    }
    let gave_up = Arc::new(Mutex::new(None));
    let operation = Operation {
        uri: address.uri(),
        user: address.user.clone(),
        domain: address.domain.clone(),
        login,
        told: false,
        nobody: false,
        gave_up: gave_up.clone(),
        answers,
        post,
    };
    let path = operation_path();
    conn.object_server().at(path.as_str(), operation).await.map_err(failed)?;
    let own = conn.unique_name().map(|n| n.to_string()).unwrap_or_default();
    let at = OwnedObjectPath::try_from(path.clone()).map_err(|e| ("failed", e.to_string()))?;
    let result = tracker.call_method("MountLocation", &(address.mount_spec(), (own, at))).await;
    let _ = conn.object_server().remove::<Operation, _>(path.as_str()).await;
    match result {
        Ok(_) => Ok(()),
        // Mounted already, by another program in the meantime.
        Err(zbus::Error::MethodError(name, ..)) if name.as_str().ends_with(".Code17") => Ok(()),
        Err(e) => Err(gave_up.lock().unwrap().take().unwrap_or_else(|| failure(&e))),
    }
}

fn room(path: &str) -> Option<(u64, u64)> {
    let path = std::ffi::CString::new(path).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a valid C string and a zeroed struct for the kernel to fill.
    let ok = unsafe { libc::statvfs(path.as_ptr(), &mut stat) } == 0;
    let unit = stat.f_frsize as u64;
    (ok && stat.f_blocks > 0).then(|| (stat.f_bavail as u64 * unit, stat.f_blocks as u64 * unit))
}

impl Shares {
    pub fn apply(&self, update: Update) {
        batch(|| match update {
            Update::Mounts(list) => {
                let old = self.mounts.get_untracked().unwrap_or_default();
                if old == list {
                    return;
                }
                for m in list.iter().filter(|m| !old.iter().any(|o| o.path == m.path)) {
                    self.measure_at(&m.path);
                }
                // What is connected has nothing left to complain of.
                let mut states = self.states.get_untracked().unwrap_or_default();
                let before = states.len();
                states.retain(|uri, s| !s.busy.is_empty() || !Address::parse(uri).is_ok_and(|a| list.iter().any(|m| a.is_in(&m.address))));
                if states.len() != before {
                    self.states.set(states);
                }
                self.mounts.set(list);
            }
            Update::State(uri, state) => {
                let mut states = self.states.get_untracked().unwrap_or_default();
                if state.busy.is_empty() {
                    self.cancels.borrow_mut().remove(&uri);
                    self.answers.lock().unwrap().remove(&uri);
                }
                let was = if state == State::default() { states.remove(&uri) } else { states.insert(uri, state.clone()) };
                if was.unwrap_or_default() != state {
                    self.states.set(states);
                }
            }
            Update::Room(path, free, size) => {
                let mut all = self.room.get_untracked().unwrap_or_default();
                if all.insert(path, (free, size)) != Some((free, size)) {
                    self.room.set(all);
                }
            }
        });
    }

    pub fn start(&self, bus: &Bus, post: Sender<Update>) {
        *self.bus.borrow_mut() = Some((bus.clone(), post.clone()));
        let pause = bus.clone();
        bus.spawn("shares", async move {
            let conn = bus::session().await?;
            let rule = MatchRule::builder().msg_type(Type::Signal).interface(TRACKER).path(TRACKER_PATH).build()?;
            let mut mounts = pause.drained("shares signals", MessageStream::for_match_rule(rule, &conn, None).await?);
            // gvfs gone takes its mounts with it, and says nothing.
            let rule = MatchRule::builder().msg_type(Type::Signal).sender("org.freedesktop.DBus").member("NameOwnerChanged").add_arg(DAEMON).build()?;
            let mut owner = pause.drained("shares owner", MessageStream::for_match_rule(rule, &conn, None).await?);
            loop {
                let list = match read(&conn).await {
                    Ok(list) => list,
                    Err(e) => {
                        log::debug!("shares: {e}");
                        Vec::new()
                    }
                };
                let _ = post.send(Update::Mounts(list));
                match futures_util::future::select(mounts.next(), owner.next()).await {
                    Either::Left((None, _)) | Either::Right((None, _)) => break,
                    _ => {}
                }
                pause.sleep(SETTLE).await;
                while let Some(Some(_)) = futures_util::FutureExt::now_or_never(mounts.next()) {}
                while let Some(Some(_)) = futures_util::FutureExt::now_or_never(owner.next()) {}
            }
            Ok(())
        });
    }

    /// Those mounted now, by address.
    pub fn list(&self) -> Vec<Mount> {
        self.mounts.get()
    }

    fn mounted(list: &[Mount], address: &Address) -> Option<Mount> {
        list.iter().find(|m| address.is_in(&m.address)).cloned()
    }

    /// The folder an address is at while it is mounted, followed.
    pub fn path(&self, address: &Address) -> Option<String> {
        let m = Self::mounted(&self.mounts.get(), address)?;
        let below = if address.path.is_empty() { m.start.trim_matches('/') } else { &address.path };
        Some(if below.is_empty() { m.path } else { format!("{}/{below}", m.path) })
    }

    pub fn state(&self, address: &Address) -> State {
        self.states.get().get(&address.uri()).cloned().unwrap_or_default()
    }

    /// Bytes left and in all, once read.
    pub fn room(&self, address: &Address) -> Option<(u64, u64)> {
        let m = Self::mounted(&self.mounts.get(), address)?;
        self.room.get().get(&m.path).copied()
    }

    /// Mounts it, unless it is or is being.
    pub fn connect(&self, address: Address, login: Login) -> Result<(), String> {
        let uri = address.uri();
        let mounts = self.mounts.get_untracked().unwrap_or_default();
        if Self::mounted(&mounts, &address).is_some() || self.states.get_untracked().unwrap_or_default().get(&uri).is_some_and(|s| !s.busy.is_empty()) {
            return Ok(());
        }
        let Some((bus, post)) = self.bus.borrow().clone() else { return Err("shares: the service has not started".into()) };
        self.apply(Update::State(uri.clone(), State { busy: "connecting", ..State::default() }));
        let (cancel, cancelled) = oneshot::channel();
        self.cancels.borrow_mut().insert(uri.clone(), cancel);
        let answers = self.answers.clone();
        bus.spawn("shares connect", async move {
            let work = Box::pin(async {
                let conn = bus::session().await.map_err(|e| ("failed", e.to_string()))?;
                attach(&conn, &address, login, answers, post.clone()).await?;
                // Listed before it is said to be done.
                if let Ok(list) = read(&conn).await {
                    let there = Shares::mounted(&list, &address).is_some();
                    let _ = post.send(Update::Mounts(list));
                    if !there {
                        return Err(("failed", "gvfs mounted it with no folder: its FUSE part is not running".to_owned()));
                    }
                }
                Ok(())
            });
            let result: Result<(), Failure> = match futures_util::future::select(work, cancelled).await {
                Either::Left((result, _)) => result,
                Either::Right(_) => Ok(()),
            };
            let (error, message) = result.err().unwrap_or_default();
            let _ = post.send(Update::State(uri, State { error, message, ..State::default() }));
            Ok(())
        });
        Ok(())
    }

    /// Gives up an attempt, or forgets why the last one failed.
    pub fn cancel(&self, address: &Address) {
        let uri = address.uri();
        if let Some(answer) = self.answers.lock().unwrap().remove(&uri) {
            let _ = answer.send(None);
        }
        // Let go of before the state is set, which looks in it too.
        let cancel = self.cancels.borrow_mut().remove(&uri);
        match cancel {
            Some(cancel) => {
                let _ = cancel.send(());
            }
            None => self.apply(Update::State(uri, State::default())),
        }
    }

    /// The choice, from 0, to what gvfs asked.
    pub fn answer(&self, address: &Address, choice: u32) {
        if let Some(answer) = self.answers.lock().unwrap().remove(&address.uri()) {
            let _ = answer.send(Some(choice));
        }
    }

    /// Unmounts it; with `force`, with files open on it too.
    pub fn disconnect(&self, address: &Address, force: bool) -> Result<(), String> {
        let Some(m) = Self::mounted(&self.mounts.get_untracked().unwrap_or_default(), address) else { return Ok(()) };
        let Some((bus, post)) = self.bus.borrow().clone() else { return Err("shares: the service has not started".into()) };
        let uri = address.uri();
        self.apply(Update::State(uri.clone(), State { busy: "disconnecting", ..State::default() }));
        bus.spawn("shares disconnect", async move {
            let result: zbus::Result<()> = async {
                let conn = bus::session().await?;
                let proxy = zbus::Proxy::new(&conn, m.owner.clone(), m.object.clone(), "org.gtk.vfs.Mount").await?;
                let nobody = OwnedObjectPath::try_from("/").expect("a path");
                proxy.call_method("Unmount", &("", nobody, u32::from(force))).await?;
                let _ = post.send(Update::Mounts(read(&conn).await?));
                Ok(())
            }
            .await;
            let (error, message) = result.err().map(|e| failure(&e)).unwrap_or_default();
            let message = if error == "busy" { "In use: close what has a file open on it".into() } else { message };
            let _ = post.send(Update::State(uri, State { error, message, ..State::default() }));
            Ok(())
        });
        Ok(())
    }

    /// Reads how much room is left on it again.
    pub fn measure(&self, address: &Address) {
        if let Some(m) = Self::mounted(&self.mounts.get_untracked().unwrap_or_default(), address) {
            self.measure_at(&m.path);
        }
    }

    fn measure_at(&self, path: &str) {
        let Some((_, post)) = self.bus.borrow().clone() else { return };
        let path = path.to_owned();
        let _ = std::thread::Builder::new().name("genoma-share".into()).spawn(move || {
            if let Some((free, size)) = room(&path) {
                let _ = post.send(Update::Room(path, free, size));
            }
        });
    }

    /// Takes its password out of the keyring, where gvfs put it.
    pub fn forget(&self, address: &Address) {
        let Some((bus, _)) = self.bus.borrow().clone() else { return };
        let address = address.clone();
        bus.spawn("shares forget", async move {
            let conn = bus::session().await?;
            let secrets = zbus::Proxy::new(&conn, "org.freedesktop.secrets", "/org/freedesktop/secrets", "org.freedesktop.Secret.Service").await?;
            let mut wanted = HashMap::from([("protocol", address.kind.scheme().to_owned()), ("server", address.host.clone())]);
            if let Some(user) = &address.user {
                wanted.insert("user", user.clone());
            }
            if let Some(port) = address.port {
                wanted.insert("port", port.to_string());
            }
            let (open, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = secrets.call("SearchItems", &(wanted,)).await?;
            for item in open.into_iter().chain(locked) {
                let item = zbus::Proxy::new(&conn, "org.freedesktop.secrets", item, "org.freedesktop.Secret.Item").await?;
                // Another share of the same server has its own.
                let told: HashMap<String, String> = item.get_property("Attributes").await?;
                if told.get("object").is_some_and(|o| !o.is_empty() && !o.eq_ignore_ascii_case(&address.share)) {
                    continue;
                }
                let prompt: OwnedObjectPath = item.call("Delete", &()).await?;
                if prompt.as_str() != "/" {
                    let prompt = zbus::Proxy::new(&conn, "org.freedesktop.secrets", prompt, "org.freedesktop.Secret.Prompt").await?;
                    prompt.call_method("Prompt", &("",)).await?;
                }
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_as_people_write_them() {
        for (typed, uri, name) in [
            (r"\\NAS\films", "smb://nas/films", "films"),
            (r"\\nas\films\Anni 80\", "smb://nas/films/Anni%2080", "Anni 80"),
            ("//nas/films", "smb://nas/films", "films"),
            ("  smb://me@nas/films/ ", "smb://me@nas/films", "films"),
            ("smb://WORK;me@nas/films", "smb://WORK;me@nas/films", "films"),
            ("smb://nas:445/films", "smb://nas/films", "films"),
            ("smb://nas:4450/a%20b", "smb://nas:4450/a%20b", "a b"),
            ("ssh://me@host", "sftp://me@host", "host"),
            ("sftp://me@host:2222/srv/data", "sftp://me@host:2222/srv/data", "data"),
            ("sftp://[fe80::1]:2222", "sftp://[fe80::1]:2222", "fe80::1"),
            // A share's name with what a URI would read otherwise.
            (r"\\nas\100% mine#1", "smb://nas/100%25%20mine%231", "100% mine#1"),
        ] {
            let a = Address::parse(typed).unwrap_or_else(|e| panic!("{typed}: {e}"));
            assert_eq!((a.uri().as_str(), a.name().as_str()), (uri, name), "{typed}");
            assert_eq!(Address::parse(&a.uri()), Ok(a), "{typed} read back");
        }
    }

    #[test]
    fn a_password_in_an_address_is_not_kept() {
        let a = Address::parse("smb://me:secret@nas/films").unwrap();
        assert!(!format!("{a:?} {}", a.uri()).contains("secret"));
        assert_eq!(a.user.as_deref(), Some("me"));
    }

    #[test]
    fn what_is_no_address_says_why() {
        for typed in ["", "nas", "nas/films", r"\\nas", r"\\nas\", "smb://", "smb:///films", "ftp://nas/x", "smb://nas:x/films", r"\\nas\films\..\other", "sftp://-oProxyCommand=x"] {
            assert!(Address::parse(typed).is_err(), "{typed}");
        }
    }

    #[test]
    fn a_failure_is_put_away() {
        let shares = Shares::default();
        let a = Address::parse("smb://nas/films").unwrap();
        shares.apply(Update::State(a.uri(), State { error: "unreachable", message: "nas does not answer".into(), ..State::default() }));
        assert_eq!(shares.state(&a).error, "unreachable");
        shares.cancel(&a);
        assert_eq!(shares.state(&a), State::default());
        shares.cancel(&a);
    }

    #[test]
    fn a_mount_and_the_addresses_in_it() {
        let at = |s: &str| Address::parse(s).unwrap();
        let m = at("smb://me@nas/Films");
        for (a, is) in [
            ("smb://me@NAS/films/old", true), ("smb://nas/films", true), ("smb://you@nas/films", false), ("smb://nas/music", false),
            ("smb://nas:4450/films", false), ("sftp://nas/films", false),
        ] {
            assert_eq!(at(a).is_in(&m), is, "{a}");
        }
        // Mounted as nobody in particular: anybody's.
        assert!(at("smb://me@nas/films").is_in(&at("smb://nas/films")));
    }
}
