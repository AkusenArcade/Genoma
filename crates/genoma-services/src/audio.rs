//! Audio (PRD §9.1): PipeWire's nodes, the default sink and source, and the
//! links between nodes, as Bioma's `services/Audio.qml` and
//! `services/Privacy.qml` read them from `Quickshell.Services.Pipewire`;
//! volume, mute and the default set back.
//!
//! PipeWire brings its own loop, so this service has its own thread (PRD §4):
//! it binds every node, link and the "default" metadata the registry
//! announces, and posts each change into the main loop. Commands go the
//! other way on PipeWire's channel. Volumes are on `wpctl`'s scale, the cube
//! root of what PipeWire stores per channel, which is what a person sees.
//!
//! A sound card's own sink or source keeps its volume on the card, not on
//! the node: in the route the card is playing through (the speakers, the
//! headphones), where the hardware mixer is. Its node's `Props` say
//! nothing a person set (zero, on the laptop's Ryzen card), and writing
//! them changes nothing heard. So the cards are bound too, and such a node
//! reads and sets its route, as WirePlumber and `wpctl` do.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use calloop::channel::Sender;
use genoma_core::reactive::{Signal, batch};
use pipewire as pw;
use pw::{
    spa::{
        self,
        param::ParamType,
        pod::{Object, Pod, Property, PropertyFlags, Value, ValueArray, deserialize::PodDeserializer, serialize::PodSerializer},
    },
    types::ObjectType,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub id: u32,
    /// `node.name`: what the default is set by.
    pub name: String,
    pub description: String,
    pub nickname: String,
    pub media_class: String,
    /// "sink", "source", "output-stream", "input-stream", "video-source",
    /// "video-stream" or "other".
    pub kind: &'static str,
    /// Every property PipeWire gives the node (`application.name`,
    /// `device.form-factor`, `media.name`…).
    pub properties: Vec<(String, String)>,
    pub has_volume: bool,
    /// 0 to 1 and above, on `wpctl`'s scale: the channels' average.
    pub volume: f64,
    pub channels: usize,
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub id: u32,
    /// From the output node to the input node.
    pub output: u32,
    pub input: u32,
    pub active: bool,
}

pub enum Update {
    Node(Box<Node>),
    NodeGone(u32),
    Link(Link),
    LinkGone(u32),
    /// The default sink's and source's `node.name`.
    Defaults { sink: Option<String>, source: Option<String> },
}

pub enum Command {
    Volume(u32, f64),
    Mute(u32, bool),
    /// Sets the default sink (`true`) or source by `node.name`.
    Default(bool, String),
}

pub struct Audio {
    /// By id.
    pub nodes: Signal<Vec<Node>>,
    pub links: Signal<Vec<Link>>,
    pub default_sink: Signal<String>,
    pub default_source: Signal<String>,
    commands: RefCell<Option<pw::channel::Sender<Command>>>,
}

impl Default for Audio {
    fn default() -> Self {
        Audio {
            nodes: Signal::new(Vec::new()),
            links: Signal::new(Vec::new()),
            default_sink: Signal::new(String::new()),
            default_source: Signal::new(String::new()),
            commands: RefCell::new(None),
        }
    }
}

fn kind_of(class: &str) -> &'static str {
    match class {
        c if c.starts_with("Audio/Sink") => "sink",
        c if c.starts_with("Audio/Source") => "source",
        c if c.starts_with("Stream/Output/Audio") => "output-stream",
        c if c.starts_with("Stream/Input/Audio") => "input-stream",
        c if c.starts_with("Video/Source") => "video-source",
        c if c.starts_with("Stream/Input/Video") => "video-stream",
        _ => "other",
    }
}

/// `{"name":"alsa_output…"}`, the form the default metadata keeps.
fn default_name(value: Option<&str>) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(value?).ok()?;
    v.get("name")?.as_str().map(str::to_owned)
}

/// Volume and mute from a `Props` parameter.
fn read_props(pod: &Pod, node: &mut Node) {
    let Ok((_, Value::Object(object))) = PodDeserializer::deserialize_any_from(pod.as_bytes()) else { return };
    for p in object.properties {
        match (p.key, p.value) {
            (spa::sys::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(v))) if !v.is_empty() => {
                node.has_volume = true;
                node.channels = v.len();
                node.volume = v.iter().map(|c| (c.max(0.0) as f64).cbrt()).sum::<f64>() / v.len() as f64;
            }
            (spa::sys::SPA_PROP_mute, Value::Bool(m)) => node.muted = m,
            _ => {}
        }
    }
}

fn props_pod(properties: Vec<Property>) -> Option<Vec<u8>> {
    PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Props,
            id: spa::sys::SPA_PARAM_Props,
            properties,
        }),
    )
    .ok()
    .map(|(cursor, _)| cursor.into_inner())
}

/// A card's route in use for one of its profile's devices: the speakers, the
/// headphones, the internal microphone.
#[derive(Clone, Debug, Default)]
struct Route {
    index: i32,
    /// The card profile's device it is the route of (`card.profile.device`).
    device: i32,
    /// Linear, per channel, as PipeWire keeps them.
    volumes: Vec<f32>,
    muted: bool,
}

/// The route a node's volume lives in: its card and the card profile's
/// device, when it is a card's own sink or source.
fn route_key(node: &Node) -> Option<(u32, i32)> {
    let get = |k: &str| node.properties.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    Some((get("device.id")?.parse().ok()?, get("card.profile.device")?.parse().ok()?))
}

/// A route from a `Route` parameter, when it carries its index and device.
fn read_route(pod: &Pod) -> Option<Route> {
    let Ok((_, Value::Object(object))) = PodDeserializer::deserialize_any_from(pod.as_bytes()) else { return None };
    let mut route = Route { index: -1, device: -1, ..Route::default() };
    for p in object.properties {
        match (p.key, p.value) {
            (spa::sys::SPA_PARAM_ROUTE_index, Value::Int(i)) => route.index = i,
            (spa::sys::SPA_PARAM_ROUTE_device, Value::Int(d)) => route.device = d,
            (spa::sys::SPA_PARAM_ROUTE_props, Value::Object(props)) => {
                for q in props.properties {
                    match (q.key, q.value) {
                        (spa::sys::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(v))) => route.volumes = v,
                        (spa::sys::SPA_PROP_mute, Value::Bool(m)) => route.muted = m,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    (route.index >= 0 && route.device >= 0).then_some(route)
}

/// A `Route` parameter setting `props` on `route`, kept by WirePlumber as a
/// person's choice (`save`).
fn route_pod(route: &Route, props: Vec<Property>) -> Option<Vec<u8>> {
    let property = |key, value| Property { key, flags: PropertyFlags::empty(), value };
    PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(Object {
            type_: spa::sys::SPA_TYPE_OBJECT_ParamRoute,
            id: spa::sys::SPA_PARAM_Route,
            properties: vec![
                property(spa::sys::SPA_PARAM_ROUTE_index, Value::Int(route.index)),
                property(spa::sys::SPA_PARAM_ROUTE_device, Value::Int(route.device)),
                property(
                    spa::sys::SPA_PARAM_ROUTE_props,
                    Value::Object(Object { type_: spa::sys::SPA_TYPE_OBJECT_Props, id: spa::sys::SPA_PARAM_Route, properties: props }),
                ),
                property(spa::sys::SPA_PARAM_ROUTE_save, Value::Bool(true)),
            ],
        }),
    )
    .ok()
    .map(|(cursor, _)| cursor.into_inner())
}

/// What the PipeWire thread keeps of each object: its listener, the proxy,
/// and for a node what it last posted. The listener comes first because
/// they are dropped in this order: it unhooks itself from the proxy, and
/// after it that was a write into freed memory, at every stream that ended.
struct Bound {
    nodes: HashMap<u32, (pw::node::NodeListener, pw::node::Node, Node)>,
    /// Cards, with their routes in use by the profile's device.
    devices: HashMap<u32, (pw::device::DeviceListener, pw::device::Device, HashMap<i32, Route>)>,
    links: HashMap<u32, (pw::link::LinkListener, pw::link::Link)>,
    metadata: Option<(pw::metadata::MetadataListener, pw::metadata::Metadata)>,
    defaults: (Option<String>, Option<String>),
}

impl Bound {
    /// The route `node` keeps its volume in, if it is a card's and the card
    /// has said which.
    fn route_of(&self, node: &Node) -> Option<(&pw::device::Device, &Route)> {
        let (card, device) = route_key(node)?;
        let (_, proxy, routes) = self.devices.get(&card)?;
        Some((proxy, routes.get(&device)?))
    }

    /// `node`'s volume and mute from its route, over what its `Props` said.
    fn heard_through_route(&self, node: &mut Node) {
        let Some((_, route)) = self.route_of(node) else { return };
        if route.volumes.is_empty() {
            return;
        }
        node.has_volume = true;
        node.channels = route.volumes.len();
        node.volume = route.volumes.iter().map(|c| (c.max(0.0) as f64).cbrt()).sum::<f64>() / route.volumes.len() as f64;
        node.muted = route.muted;
    }
}

fn run(post: Sender<Update>, commands: pw::channel::Receiver<Command>) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;
    let bound = Rc::new(RefCell::new(Bound {
        nodes: HashMap::new(),
        devices: HashMap::new(),
        links: HashMap::new(),
        metadata: None,
        defaults: (None, None),
    }));

    // Props on a card's node go to its route; any other node takes them.
    fn set(b: &Bound, proxy: &pw::node::Node, node: &Node, props: Vec<Property>) {
        if let Some((device, route)) = b.route_of(node) {
            if let Some(pod) = route_pod(route, props).as_deref().and_then(Pod::from_bytes) {
                device.set_param(ParamType::Route, 0, pod);
            }
            return;
        }
        if let Some(pod) = props_pod(props).as_deref().and_then(Pod::from_bytes) {
            proxy.set_param(ParamType::Props, 0, pod);
        }
    }

    // Commands from the main thread.
    let b = bound.clone();
    let _commands = commands.attach(mainloop.loop_(), move |command| {
        let b = b.borrow();
        match command {
            Command::Volume(id, volume) => {
                let Some((_, proxy, node)) = b.nodes.get(&id) else { return };
                let linear = volume.max(0.0).powi(3) as f32;
                let channels = node.channels.max(1);
                let props = vec![Property {
                    key: spa::sys::SPA_PROP_channelVolumes,
                    flags: PropertyFlags::empty(),
                    value: Value::ValueArray(ValueArray::Float(vec![linear; channels])),
                }];
                set(&b, proxy, node, props);
            }
            Command::Mute(id, muted) => {
                let Some((_, proxy, node)) = b.nodes.get(&id) else { return };
                let props = vec![Property {
                    key: spa::sys::SPA_PROP_mute,
                    flags: PropertyFlags::empty(),
                    value: Value::Bool(muted),
                }];
                set(&b, proxy, node, props);
            }
            Command::Default(sink, name) => {
                let Some((_, metadata)) = &b.metadata else { return };
                // What a person chose, which WirePlumber keeps and follows:
                // the `configured` key, not the one it derives.
                let key = if sink { "default.configured.audio.sink" } else { "default.configured.audio.source" };
                let value = serde_json::json!({ "name": name }).to_string();
                metadata.set_property(0, key, Some("Spa:String:JSON"), Some(&value));
            }
        }
    });

    let b = bound.clone();
    let p = post.clone();
    let r = registry.clone();
    let _registry = registry
        .add_listener_local()
        .global(move |global| match &global.type_ {
            ObjectType::Node => {
                let Ok(proxy) = r.bind::<pw::node::Node, _>(global) else { return };
                let id = global.id;
                let (b1, p1, b2, p2) = (b.clone(), p.clone(), b.clone(), p.clone());
                let listener = proxy
                    .add_listener_local()
                    .info(move |info| {
                        let mut b = b1.borrow_mut();
                        let Some((_, _, node)) = b.nodes.get_mut(&id) else { return };
                        // Only when they changed: an event for the parameters
                        // alone carries an empty dictionary.
                        let props = info.props().filter(|_| info.change_mask().contains(pw::node::NodeChangeMask::PROPS));
                        if let Some(props) = props {
                            node.properties = props.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
                            let get = |k: &str| props.get(k).unwrap_or_default().to_owned();
                            node.name = get("node.name");
                            node.description = get("node.description");
                            node.nickname = get("node.nick");
                            node.media_class = get("media.class");
                            node.kind = kind_of(&node.media_class);
                        }
                        let mut node = node.clone();
                        b.heard_through_route(&mut node);
                        let _ = p1.send(Update::Node(Box::new(node)));
                    })
                    .param(move |_, kind, _, _, pod| {
                        if kind != ParamType::Props {
                            return;
                        }
                        let Some(pod) = pod else { return };
                        let mut b = b2.borrow_mut();
                        let Some((_, _, node)) = b.nodes.get_mut(&id) else { return };
                        read_props(pod, node);
                        let mut node = node.clone();
                        b.heard_through_route(&mut node);
                        let _ = p2.send(Update::Node(Box::new(node)));
                    })
                    .register();
                proxy.subscribe_params(&[ParamType::Props]);
                let node = Node { id, kind: "other", ..Node::default() };
                b.borrow_mut().nodes.insert(id, (listener, proxy, node));
            }
            ObjectType::Device => {
                let is_audio = global.props.as_ref().and_then(|p| p.get("media.class")) == Some("Audio/Device");
                if !is_audio {
                    return;
                }
                let Ok(proxy) = r.bind::<pw::device::Device, _>(global) else { return };
                let id = global.id;
                let (b0, b1, p1) = (b.clone(), b.clone(), p.clone());
                let listener = proxy
                    .add_listener_local()
                    // A card says its routes changed without saying them:
                    // they are asked for again, as WirePlumber does.
                    .info(move |info| {
                        if !info.change_mask().contains(pw::device::DeviceChangeMask::PARAMS) {
                            return;
                        }
                        let b = b0.borrow();
                        if let Some((_, proxy, _)) = b.devices.get(&id) {
                            proxy.enum_params(0, Some(ParamType::Route), 0, u32::MAX);
                        }
                    })
                    .param(move |_, kind, _, _, pod| {
                        if kind != ParamType::Route {
                            return;
                        }
                        let Some(route) = pod.and_then(read_route) else { return };
                        let mut b = b1.borrow_mut();
                        let Some((_, _, routes)) = b.devices.get_mut(&id) else { return };
                        routes.insert(route.device, route);
                        // The card's nodes read again through it.
                        let mut changed = Vec::new();
                        for (_, _, node) in b.nodes.values() {
                            if route_key(node).is_some_and(|(card, _)| card == id) {
                                let mut node = node.clone();
                                b.heard_through_route(&mut node);
                                changed.push(node);
                            }
                        }
                        for node in changed {
                            let _ = p1.send(Update::Node(Box::new(node)));
                        }
                    })
                    .register();
                proxy.subscribe_params(&[ParamType::Route]);
                b.borrow_mut().devices.insert(id, (listener, proxy, HashMap::new()));
            }
            ObjectType::Link => {
                let Ok(proxy) = r.bind::<pw::link::Link, _>(global) else { return };
                let id = global.id;
                let p1 = p.clone();
                let listener = proxy
                    .add_listener_local()
                    .info(move |info| {
                        let active = matches!(info.state(), pw::link::LinkState::Active);
                        let _ = p1.send(Update::Link(Link {
                            id,
                            output: info.output_node_id(),
                            input: info.input_node_id(),
                            active,
                        }));
                    })
                    .register();
                b.borrow_mut().links.insert(id, (listener, proxy));
            }
            ObjectType::Metadata => {
                let named_default = global.props.as_ref().and_then(|p| p.get("metadata.name")) == Some("default");
                if !named_default {
                    return;
                }
                let Ok(proxy) = r.bind::<pw::metadata::Metadata, _>(global) else { return };
                let (b1, p1) = (b.clone(), p.clone());
                let listener = proxy
                    .add_listener_local()
                    .property(move |_, key, _, value| {
                        let mut b = b1.borrow_mut();
                        match key {
                            Some("default.audio.sink") => b.defaults.0 = default_name(value),
                            Some("default.audio.source") => b.defaults.1 = default_name(value),
                            _ => return 0,
                        }
                        let (sink, source) = b.defaults.clone();
                        let _ = p1.send(Update::Defaults { sink, source });
                        0
                    })
                    .register();
                b.borrow_mut().metadata = Some((listener, proxy));
            }
            _ => {}
        })
        .global_remove({
            let (b, p) = (bound.clone(), post.clone());
            move |id| {
                let mut b = b.borrow_mut();
                if b.nodes.remove(&id).is_some() {
                    let _ = p.send(Update::NodeGone(id));
                } else if b.links.remove(&id).is_some() {
                    let _ = p.send(Update::LinkGone(id));
                } else {
                    b.devices.remove(&id);
                }
            }
        })
        .register();

    mainloop.run();
    Ok(())
}

impl Audio {
    pub fn apply(&self, update: Update) {
        batch(|| match update {
            Update::Node(node) => {
                // A node is posted before its properties arrive: listed only
                // once it has a class.
                if node.media_class.is_empty() {
                    return;
                }
                let mut nodes = self.nodes.get_untracked().unwrap_or_default();
                match nodes.binary_search_by_key(&node.id, |n| n.id) {
                    Ok(i) => nodes[i] = *node,
                    Err(i) => nodes.insert(i, *node),
                }
                self.nodes.set(nodes);
            }
            Update::NodeGone(id) => {
                let mut nodes = self.nodes.get_untracked().unwrap_or_default();
                nodes.retain(|n| n.id != id);
                self.nodes.set(nodes);
            }
            Update::Link(link) => {
                let mut links = self.links.get_untracked().unwrap_or_default();
                match links.iter_mut().find(|l| l.id == link.id) {
                    Some(l) => *l = link,
                    None => links.push(link),
                }
                self.links.set(links);
            }
            Update::LinkGone(id) => {
                let mut links = self.links.get_untracked().unwrap_or_default();
                links.retain(|l| l.id != id);
                self.links.set(links);
            }
            Update::Defaults { sink, source } => {
                self.default_sink.set(sink.unwrap_or_default());
                self.default_source.set(source.unwrap_or_default());
            }
        });
    }

    /// Starts the PipeWire thread; its updates arrive through `post`.
    pub fn start(&self, post: Sender<Update>) {
        let (sender, receiver) = pw::channel::channel::<Command>();
        let started = std::thread::Builder::new().name("genoma-pipewire".into()).spawn(move || {
            if let Err(e) = run(post, receiver) {
                log::warn!("audio: {e}");
            }
        });
        match started {
            Ok(_) => *self.commands.borrow_mut() = Some(sender),
            Err(e) => log::warn!("audio: no thread: {e}"),
        }
    }

    fn send(&self, command: Command) {
        match self.commands.borrow().as_ref() {
            Some(s) => {
                let _ = s.send(command);
            }
            None => log::warn!("audio: a command before the service started"),
        }
    }

    pub fn set_volume(&self, id: u32, volume: f64) {
        self.send(Command::Volume(id, volume));
    }

    pub fn set_mute(&self, id: u32, muted: bool) {
        self.send(Command::Mute(id, muted));
    }

    /// Makes node `id` the default sink or source, by its kind.
    pub fn set_default(&self, id: u32) {
        let nodes = self.nodes.get_untracked().unwrap_or_default();
        let Some(node) = nodes.iter().find(|n| n.id == id) else { return };
        match node.kind {
            "sink" => self.send(Command::Default(true, node.name.clone())),
            "source" => self.send(Command::Default(false, node.name.clone())),
            _ => log::warn!("audio: node {id} is neither a sink nor a source"),
        }
    }
}
