//! Bluetooth (PRD §9.1): BlueZ's adapter and devices over D-Bus, as Bioma's
//! `services/Bluetooth.qml` reads them from `Quickshell.Bluetooth`, with the
//! actions its cell takes.
//!
//! Over zbus rather than `bluer`: `bluer` brings a tokio runtime for a handful
//! of D-Bus objects, and the bus thread is already there. One
//! `GetManagedObjects` gives the adapters, the devices and their batteries
//! together; it is called again after any change BlueZ signals, once the
//! burst has settled. BlueZ has no "connecting" state of its own, so a device
//! is busy for as long as a call on it is in flight, as Quickshell does.
//!
//! A shell can also serve BlueZ's pairing agent (`serve_agent`): without one,
//! a device that shows a passkey or asks for a PIN cannot pair. Each question
//! BlueZ asks becomes `prompt` until the interface answers it (`accept`,
//! `reject`) or BlueZ cancels it. Only on request, so that one program on
//! the desktop answers, not every one that reads the devices.

use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use calloop::channel::Sender;
use futures_util::StreamExt;
use genoma_core::reactive::{Signal, batch};
use zbus::{MatchRule, MessageStream, OwnedVariant, message::Type, wire::OwnedObjectPath};

use crate::bus::{self, Bus};

const BLUEZ: &str = "org.bluez";
const SETTLE: Duration = Duration::from_millis(60);
const AGENT_PATH: &str = "/org/genoma/BluetoothAgent";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Adapter {
    pub path: String,
    pub name: String,
    pub address: String,
    pub powered: bool,
    pub discovering: bool,
    pub discoverable: bool,
    pub pairable: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub address: String,
    /// The name a person gave it, or its own (`Alias`).
    pub name: String,
    /// The name it gives itself (`Name`), often empty.
    pub device_name: String,
    /// freedesktop's icon name, `audio-headset`, `input-mouse`…
    pub icon: String,
    pub paired: bool,
    pub trusted: bool,
    pub connected: bool,
    pub blocked: bool,
    /// 0 to 1, when the device reports one.
    pub battery: Option<f64>,
    /// A call on it is in flight: connecting, disconnecting or pairing.
    pub busy: &'static str,
}

/// A question BlueZ's agent was asked while pairing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prompt {
    pub id: u64,
    pub address: String,
    pub name: String,
    /// "confirm": does `code` match what the device shows (yes or no).
    /// "display": type `code` on the device; nothing to answer.
    /// "pin", "passkey": what the device shows or expects, typed here.
    /// "authorize": may it pair, or use a service (`service`), at all.
    pub kind: &'static str,
    /// The passkey (six digits) or PIN, for "confirm" and "display".
    pub code: String,
    /// For "authorize" on a service: its UUID.
    pub service: String,
}

pub enum Update {
    State { adapter: Option<Adapter>, devices: Vec<(String, Device)> },
    /// The agent was registered with BlueZ, or why not.
    Agent(Result<(), String>),
    /// A question is asked (Some) or settled (None, with the id it ends).
    Prompt(Option<Prompt>, u64),
    /// A call on the device at `address` began ("connecting", "pairing"…)
    /// or ended (empty), and how it ended.
    Busy { address: String, busy: &'static str, failure: Option<String> },
}

pub struct Bluetooth {
    pub adapter: Signal<Option<Adapter>>,
    /// By address.
    pub devices: Signal<Vec<Device>>,
    /// The last failed call: the device's address and BlueZ's error.
    pub failure: Signal<Option<(String, String)>>,
    /// Whether the pairing agent is registered.
    pub agent: Signal<bool>,
    /// The question the agent waits on, if any.
    pub prompt: Signal<Option<Prompt>>,
    answers: Answers,
    /// `serve_agent` was asked for: served once the service starts, if it
    /// had not yet (an interface asks while it loads, before).
    agent_wanted: std::cell::Cell<bool>,
    /// The registration has been sent: once is enough.
    agent_sent: std::cell::Cell<bool>,
    paths: RefCell<HashMap<String, String>>,
    busy: RefCell<HashMap<String, &'static str>>,
    bus: RefCell<Option<Bus>>,
    post: RefCell<Option<Sender<Update>>>,
}

impl Default for Bluetooth {
    fn default() -> Self {
        Bluetooth {
            adapter: Signal::new(None),
            devices: Signal::new(Vec::new()),
            failure: Signal::new(None),
            agent: Signal::new(false),
            prompt: Signal::new(None),
            answers: Arc::default(),
            agent_wanted: std::cell::Cell::new(false),
            agent_sent: std::cell::Cell::new(false),
            paths: RefCell::default(),
            busy: RefCell::default(),
            bus: RefCell::new(None),
            post: RefCell::new(None),
        }
    }
}

type Interfaces = HashMap<String, HashMap<String, OwnedVariant>>;

fn text(props: &HashMap<String, OwnedVariant>, key: &str) -> String {
    props.get(key).and_then(|v| String::try_from(v.clone()).ok()).unwrap_or_default()
}

fn flag(props: &HashMap<String, OwnedVariant>, key: &str) -> bool {
    props.get(key).and_then(|v| bool::try_from(v.clone()).ok()).unwrap_or(false)
}

async fn read(conn: &zbus::Connection) -> zbus::Result<Update> {
    let manager = zbus::fdo::ObjectManagerProxy::builder(conn).destination(BLUEZ).path("/").build().await?;
    let objects: HashMap<OwnedObjectPath, Interfaces> = manager
        .get_managed_objects()
        .await?
        .into_iter()
        .map(|(path, ifaces)| {
            let ifaces = ifaces
                .into_iter()
                .map(|(name, props)| (name.to_string(), props.into_iter().map(|(k, v)| (k.to_string(), v)).collect()))
                .collect();
            (path, ifaces)
        })
        .collect();
    let mut adapter = None;
    let mut devices = Vec::new();
    let mut paths: Vec<&OwnedObjectPath> = objects.keys().collect();
    paths.sort_by_key(|p| p.as_str().to_owned());
    for path in paths {
        let ifaces = &objects[path];
        if let Some(a) = ifaces.get("org.bluez.Adapter1") {
            // The first adapter is the default one, as Quickshell's.
            if adapter.is_none() {
                adapter = Some(Adapter {
                    path: path.as_str().to_owned(),
                    name: text(a, "Alias"),
                    address: text(a, "Address"),
                    powered: flag(a, "Powered"),
                    discovering: flag(a, "Discovering"),
                    discoverable: flag(a, "Discoverable"),
                    pairable: flag(a, "Pairable"),
                });
            }
        }
        if let Some(d) = ifaces.get("org.bluez.Device1") {
            let battery = ifaces
                .get("org.bluez.Battery1")
                .and_then(|b| b.get("Percentage"))
                .and_then(|v| u8::try_from(v.clone()).ok())
                .map(|p| p as f64 / 100.0);
            devices.push((
                path.as_str().to_owned(),
                Device {
                    address: text(d, "Address"),
                    name: text(d, "Alias"),
                    device_name: text(d, "Name"),
                    icon: text(d, "Icon"),
                    paired: flag(d, "Paired"),
                    trusted: flag(d, "Trusted"),
                    connected: flag(d, "Connected"),
                    blocked: flag(d, "Blocked"),
                    battery,
                    busy: "",
                },
            ));
        }
    }
    Ok(Update::State { adapter, devices })
}

impl Bluetooth {
    pub fn apply(&self, update: Update) {
        batch(|| match update {
            Update::State { adapter, devices } => {
                let busy = self.busy.borrow();
                let mut paths = self.paths.borrow_mut();
                paths.clear();
                let mut list = Vec::with_capacity(devices.len());
                for (path, mut d) in devices {
                    d.busy = busy.get(&d.address).copied().unwrap_or("");
                    paths.insert(d.address.clone(), path);
                    list.push(d);
                }
                self.adapter.set(adapter);
                self.devices.set(list);
            }
            Update::Agent(Ok(())) => self.agent.set(true),
            Update::Agent(Err(e)) => {
                log::warn!("bluetooth agent: {e}");
                self.agent.set(false);
            }
            Update::Prompt(Some(p), _) => self.prompt.set(Some(p)),
            // u64::MAX: whatever is shown.
            Update::Prompt(None, id) => {
                if self.prompt.get_untracked().flatten().is_some_and(|p| p.id == id || id == u64::MAX) {
                    self.prompt.set(None);
                }
            }
            Update::Busy { address, busy, failure } => {
                if busy.is_empty() {
                    self.busy.borrow_mut().remove(&address);
                } else {
                    self.busy.borrow_mut().insert(address.clone(), busy);
                }
                // A code shown for a pairing goes with the pairing.
                if busy.is_empty()
                    && self.prompt.get_untracked().flatten().is_some_and(|p| p.kind == "display" && p.address == address)
                {
                    self.prompt.set(None);
                }
                let mut list = self.devices.get_untracked().unwrap_or_default();
                if let Some(d) = list.iter_mut().find(|d| d.address == address) {
                    d.busy = busy;
                }
                self.devices.set(list);
                if let Some(e) = failure {
                    self.failure.set(Some((address, e)));
                }
            }
        });
    }

    pub fn start(&self, bus: &Bus, post: Sender<Update>) {
        *self.bus.borrow_mut() = Some(bus.clone());
        *self.post.borrow_mut() = Some(post.clone());
        if self.agent_wanted.get() {
            self.serve_agent();
        }
        let pause = bus.clone();
        bus.spawn("bluetooth", async move {
            let conn = bus::system().await?;
            let rule = MatchRule::builder().msg_type(Type::Signal).sender(BLUEZ).build()?;
            let mut stream = pause.drained("bluetooth signals", MessageStream::for_match_rule(rule, &conn, None).await?);
            let _ = post.send(read(&conn).await?);
            while stream.next().await.is_some() {
                pause.sleep(SETTLE).await;
                while let Some(Some(_)) = futures_util::FutureExt::now_or_never(stream.next()) {}
                match read(&conn).await {
                    Ok(u) => {
                        let _ = post.send(u);
                    }
                    Err(e) => log::warn!("bluetooth: {e}"),
                }
            }
            Ok(())
        });
    }

    /// Serves BlueZ's pairing agent and makes it the default one, now or
    /// as soon as the service starts. Once: a second call does nothing.
    pub fn serve_agent(&self) {
        self.agent_wanted.set(true);
        let (Some(bus), Some(post)) = (self.bus.borrow().clone(), self.post.borrow().clone()) else { return };
        if self.agent_sent.replace(true) {
            return;
        }
        let answers = self.answers.clone();
        bus.spawn("bluetooth agent", async move {
            let result: zbus::Result<()> = async {
                let conn = bus::system().await?;
                let agent = Agent { post: post.clone(), answers, next: AtomicU64::new(1) };
                // Served once: a second registration finds it there.
                let _ = conn.object_server().at(AGENT_PATH, agent).await?;
                let manager = zbus::Proxy::new(&conn, BLUEZ, "/org/bluez", "org.bluez.AgentManager1").await?;
                let path = zbus::ObjectPath::try_from(AGENT_PATH)?;
                // Shows a code and can take one typed: every pairing method.
                manager.call_method("RegisterAgent", &(&path, "KeyboardDisplay")).await?;
                manager.call_method("RequestDefaultAgent", &(&path,)).await?;
                Ok(())
            }
            .await;
            let _ = post.send(Update::Agent(result.map_err(|e| e.to_string())));
            Ok(())
        });
    }

    /// Answers the question `id`: yes, or with what was typed for "pin"
    /// and "passkey".
    pub fn accept(&self, id: u64, text: Option<String>) {
        if let Some(answer) = self.answers.lock().unwrap().remove(&id) {
            let _ = answer.send(Some(text.unwrap_or_default()));
        }
    }

    pub fn reject(&self, id: u64) {
        if let Some(answer) = self.answers.lock().unwrap().remove(&id) {
            let _ = answer.send(None);
        }
    }

    fn adapter_path(&self) -> Option<String> {
        self.adapter.get_untracked().flatten().map(|a| a.path)
    }

    /// A call on the adapter, its failure logged.
    fn on_adapter(&self, name: &'static str, call: impl FnOnce(String) -> AdapterCall) {
        let (Some(bus), Some(path)) = (self.bus.borrow().clone(), self.adapter_path()) else {
            log::warn!("{name}: no adapter");
            return;
        };
        let call = call(path.clone());
        bus.spawn(name, async move {
            let conn = bus::system().await?;
            let props = zbus::fdo::PropertiesProxy::builder(&conn).destination(BLUEZ).path(path.clone()).build().await?;
            let adapter = zbus::Proxy::new(&conn, BLUEZ, path, "org.bluez.Adapter1").await?;
            match call {
                AdapterCall::Powered(on) => {
                    props.set("org.bluez.Adapter1".try_into()?, "Powered", &zbus::Variant::from(on)).await?
                }
                AdapterCall::Discovery(true) => adapter.call_method("StartDiscovery", &()).await.map(|_| ())?,
                AdapterCall::Discovery(false) => adapter.call_method("StopDiscovery", &()).await.map(|_| ())?,
                AdapterCall::Remove(device) => adapter.call_method("RemoveDevice", &(device,)).await.map(|_| ())?,
            }
            Ok(())
        });
    }

    pub fn set_powered(&self, on: bool) {
        self.on_adapter("bluetooth power", |_| AdapterCall::Powered(on));
    }

    /// Searching for devices: while a list is open, and only then.
    pub fn set_discovering(&self, on: bool) {
        self.on_adapter("bluetooth discovery", |_| AdapterCall::Discovery(on));
    }

    /// Forgets the device: unpaired and removed from the adapter.
    pub fn forget(&self, address: &str) {
        let Some(path) = self.paths.borrow().get(address).cloned() else { return };
        let Ok(path) = OwnedObjectPath::try_from(path) else { return };
        self.on_adapter("bluetooth forget", |_| AdapterCall::Remove(path));
    }

    /// A call on the device at `address`, the device busy with `busy` until
    /// it answers.
    pub fn on_device(&self, address: &str, call: DeviceCall) {
        let (Some(bus), Some(post)) = (self.bus.borrow().clone(), self.post.borrow().clone()) else { return };
        let Some(path) = self.paths.borrow().get(address).cloned() else { return };
        let busy = match call {
            DeviceCall::Connect => "connecting",
            DeviceCall::Disconnect => "disconnecting",
            DeviceCall::Pair => "pairing",
            DeviceCall::CancelPair | DeviceCall::Trusted(_) => "",
        };
        if !busy.is_empty() {
            self.failure.set(None);
            self.apply(Update::Busy { address: address.to_owned(), busy, failure: None });
        }
        let address = address.to_owned();
        bus.spawn("bluetooth device", async move {
            let result: zbus::Result<()> = async {
                let conn = bus::system().await?;
                let device = zbus::Proxy::new(&conn, BLUEZ, path.clone(), "org.bluez.Device1").await?;
                match call {
                    DeviceCall::Connect => device.call_method("Connect", &()).await.map(|_| ()),
                    DeviceCall::Disconnect => device.call_method("Disconnect", &()).await.map(|_| ()),
                    DeviceCall::Pair => device.call_method("Pair", &()).await.map(|_| ()),
                    DeviceCall::CancelPair => device.call_method("CancelPairing", &()).await.map(|_| ()),
                    DeviceCall::Trusted(on) => {
                        let props = zbus::fdo::PropertiesProxy::builder(&conn).destination(BLUEZ).path(path).build().await?;
                        props.set("org.bluez.Device1".try_into()?, "Trusted", &zbus::Variant::from(on)).await.map_err(Into::into)
                    }
                }
            }
            .await;
            if !busy.is_empty() {
                let failure = result.as_ref().err().map(|e| e.to_string());
                let _ = post.send(Update::Busy { address, busy: "", failure });
            } else if let Err(e) = result {
                log::warn!("bluetooth: {e}");
            }
            Ok(())
        });
    }
}

enum AdapterCall {
    Powered(bool),
    Discovery(bool),
    Remove(OwnedObjectPath),
}

pub enum DeviceCall {
    Connect,
    Disconnect,
    Pair,
    CancelPair,
    Trusted(bool),
}

// ---- The pairing agent ------------------------------------------------------------

type Answers = Arc<Mutex<HashMap<u64, futures_channel::oneshot::Sender<Option<String>>>>>;

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

struct Agent {
    post: Sender<Update>,
    answers: Answers,
    next: AtomicU64,
}

impl Agent {
    /// The device's address and the name a person knows it by.
    async fn who(conn: &zbus::Connection, device: &OwnedObjectPath) -> (String, String) {
        let props = zbus::fdo::PropertiesProxy::builder(conn).destination(BLUEZ).path(device.clone());
        let Ok(props) = props.build().await else { return (String::new(), String::new()) };
        let Ok(iface) = zbus::names::InterfaceName::try_from("org.bluez.Device1") else {
            return (String::new(), String::new());
        };
        let get = |v: Result<OwnedVariant, zbus::fdo::Error>| v.ok().and_then(|v| String::try_from(v).ok()).unwrap_or_default();
        let address = get(props.get(iface.clone(), "Address").await);
        let name = get(props.get(iface, "Alias").await);
        (address, name)
    }

    /// Shows the question and waits for its answer: the text given, or
    /// Rejected.
    async fn ask(
        &self,
        conn: &zbus::Connection,
        device: &OwnedObjectPath,
        kind: &'static str,
        code: String,
        service: String,
    ) -> Result<String, AgentError> {
        let (address, name) = Self::who(conn, device).await;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer_in, answer_out) = futures_channel::oneshot::channel();
        self.answers.lock().unwrap().insert(id, answer_in);
        let prompt = Prompt { id, address, name, kind, code, service };
        let _ = self.post.send(Update::Prompt(Some(prompt), id));
        let answer = answer_out.await.ok().flatten();
        self.answers.lock().unwrap().remove(&id);
        let _ = self.post.send(Update::Prompt(None, id));
        answer.ok_or_else(|| AgentError::Rejected("refused".into()))
    }

    /// Shown, not waited on: settled by the next question, a cancel or
    /// the end of the pairing.
    async fn show(&self, conn: &zbus::Connection, device: &OwnedObjectPath, code: String) {
        let (address, name) = Self::who(conn, device).await;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let prompt = Prompt { id, address, name, kind: "display", code, service: String::new() };
        let _ = self.post.send(Update::Prompt(Some(prompt), id));
    }

    /// Every question in flight ends unanswered, and what is shown goes.
    fn settle_all(&self) {
        for (id, answer) in self.answers.lock().unwrap().drain() {
            let _ = answer.send(None);
            let _ = self.post.send(Update::Prompt(None, id));
        }
        let _ = self.post.send(Update::Prompt(None, u64::MAX));
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {
        self.settle_all();
    }

    async fn request_pin_code(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        device: OwnedObjectPath,
    ) -> Result<String, AgentError> {
        let pin = self.ask(conn, &device, "pin", String::new(), String::new()).await?;
        // 1 to 16 characters, as BlueZ takes it.
        if pin.is_empty() || pin.len() > 16 {
            return Err(AgentError::Rejected("a PIN is 1 to 16 characters".into()));
        }
        Ok(pin)
    }

    async fn display_pin_code(&self, #[zbus(connection)] conn: &zbus::Connection, device: OwnedObjectPath, pincode: String) {
        self.show(conn, &device, pincode).await;
    }

    async fn request_passkey(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        device: OwnedObjectPath,
    ) -> Result<u32, AgentError> {
        let typed = self.ask(conn, &device, "passkey", String::new(), String::new()).await?;
        typed
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| *n <= 999_999)
            .ok_or_else(|| AgentError::Rejected("a passkey is six digits".into()))
    }

    async fn display_passkey(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        device: OwnedObjectPath,
        passkey: u32,
        _entered: u16,
    ) {
        self.show(conn, &device, format!("{passkey:06}")).await;
    }

    async fn request_confirmation(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        device: OwnedObjectPath,
        passkey: u32,
    ) -> Result<(), AgentError> {
        self.ask(conn, &device, "confirm", format!("{passkey:06}"), String::new()).await.map(|_| ())
    }

    async fn request_authorization(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        device: OwnedObjectPath,
    ) -> Result<(), AgentError> {
        self.ask(conn, &device, "authorize", String::new(), String::new()).await.map(|_| ())
    }

    async fn authorize_service(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        device: OwnedObjectPath,
        uuid: String,
    ) -> Result<(), AgentError> {
        self.ask(conn, &device, "authorize", String::new(), uuid).await.map(|_| ())
    }

    fn cancel(&self) {
        self.settle_all();
    }
}
