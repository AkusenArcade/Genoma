//! `g.pdf`: a document open (genoma-pdf), its pages drawn on threads of
//! their own at the size a binding asks, and what they say.
//!
//! A page asked for is followed: `pdf:page(n, width)` is a source for a
//! `g.image`, drawn while something looks at it. Asked at another width (a
//! zoom), the page as it was last drawn stands in until the new drawing is
//! there. What nothing looks at any more is kept, up to `keep` megabytes,
//! the longest unseen let go first.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use genoma_core::reactive::{Signal, current_owner, on_cleanup, owned_by};
use genoma_pdf::{Bitmap, Document, Fault, Info, LARGEST, Link, PageText, Target, text::Unit};
use genoma_render::{Pictures, external::External};
use mlua::{Function, Lua, Table, UserData, UserDataFields, UserDataMethods, Value};

use crate::io::{HostRef, Post, Stop, call, expand, mailbox};

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(message.into())
}

/// Threads that draw and read pages.
const WORKERS: usize = 2;
/// A page's program may nest deeply: more room than a thread has by itself.
const STACK: usize = 16 << 20;

/// A page (from 0) as it is wanted: the width the whole of it would have,
/// pixels, and the part of it (x, y, w, h, fractions, as their bits).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Want {
    page: usize,
    width: u32,
    part: Option<[u32; 4]>,
}

enum Job {
    Draw { want: Want, buffer: u64, key: u64 },
    Read(usize),
}

#[derive(Default)]
struct Bench {
    jobs: VecDeque<Job>,
    /// The pictures on the GPU: whoever closes the document lets them go,
    /// one brought too late lets go of itself.
    brought: HashSet<u64>,
    closed: bool,
}

/// What an open document's threads share with it.
struct Shared {
    bench: Mutex<Bench>,
    bell: Condvar,
    pictures: Pictures,
    /// The file, once read: each thread opens it for itself.
    data: OnceLock<Arc<Vec<u8>>>,
}

impl Shared {
    fn bench(&self) -> MutexGuard<'_, Bench> {
        self.bench.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The next job, waited for; None once the document is closed. Pages
    /// before words, the last asked first: what is on the screen now.
    fn next(&self) -> Option<Job> {
        let mut b = self.bench();
        loop {
            if b.closed {
                return None;
            }
            if let Some(job) = b.jobs.pop_back() {
                return Some(job);
            }
            b = self.bell.wait(b).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn ask(&self, job: Job) {
        let mut b = self.bench();
        match job {
            Job::Read(_) => b.jobs.push_front(job),
            Job::Draw { .. } => b.jobs.push_back(job),
        }
        self.bell.notify_one();
    }

    fn drop_buffer(&self, buffer: u64) {
        if self.bench().brought.remove(&buffer) {
            self.pictures.drop_buffer(buffer);
        }
    }

    fn close(&self) {
        let mut b = self.bench();
        b.closed = true;
        b.jobs.clear();
        for buffer in b.brought.drain() {
            self.pictures.drop_buffer(buffer);
        }
        self.bell.notify_all();
    }
}

enum Said {
    Opened(Result<Info, Fault>),
    Drawn(Want, Result<(u32, u32), String>),
    Words(usize, PageText, Vec<Link>),
    /// A page's places where the words asked for are; None, the last page
    /// has been looked at.
    Found(u64, Option<(usize, Vec<Place>)>),
}

struct Place {
    from: usize,
    to: usize,
    areas: Vec<[f32; 4]>,
}

/// What a page is drawn on: opaque, so its buffer is its pixels.
fn weight((w, h): (u32, u32)) -> u64 {
    u64::from(w) * u64::from(h) * 4
}

/// Opens the document, says so, and works at its pages until it is closed.
fn work(shared: &Shared, data: &Arc<Vec<u8>>, password: &str, first: bool, say: &dyn Fn(Said)) {
    let opened = catch_unwind(AssertUnwindSafe(|| Document::open(data.clone(), password).map(|d| (first.then(|| d.info()), d))));
    let doc = match opened.unwrap_or_else(|_| Err(Fault::Broken("a damaged PDF".into()))) {
        Ok((info, doc)) => {
            if let Some(info) = info {
                say(Said::Opened(Ok(info)));
            }
            doc
        }
        Err(e) => {
            if first {
                say(Said::Opened(Err(e)));
            }
            return;
        }
    };
    let mut pages = doc.pages();
    while let Some(job) = shared.next() {
        match job {
            Job::Draw { want, buffer, key } => {
                let part = want.part.map_or([0.0, 0.0, 1.0, 1.0], |p| p.map(f32::from_bits));
                let drawn = catch_unwind(AssertUnwindSafe(|| pages.draw(want.page, want.width as f32, part))).unwrap_or_else(|_| {
                    // What it left half done is not gone on with.
                    pages = doc.pages();
                    Err("the page is damaged".into())
                });
                let brought = drawn.and_then(|Bitmap { width, height, data }| {
                    shared.pictures.bring(buffer, External::Pixels { width, height, data })?;
                    let mut b = shared.bench();
                    if b.closed {
                        shared.pictures.drop_buffer(buffer);
                        return Err("closed".into());
                    }
                    b.brought.insert(buffer);
                    shared.pictures.name(key, buffer, None);
                    Ok((width, height))
                });
                say(Said::Drawn(want, brought));
            }
            Job::Read(page) => {
                let read = catch_unwind(AssertUnwindSafe(|| (doc.text(page), doc.links(page))));
                let (text, links) = read.unwrap_or_default();
                say(Said::Words(page, text, links));
            }
        }
    }
}

struct Known {
    /// The drawing's source; nil until it is made, or when it cannot be.
    frame: Signal<Option<String>>,
    buffer: u64,
    key: u64,
    size: Option<(u32, u32)>,
    /// How many bindings look at it.
    looking: usize,
    asked: bool,
    failed: bool,
    used: u64,
}

struct Words {
    read: Signal<bool>,
    text: PageText,
    links: Vec<Link>,
}

struct Search {
    id: u64,
    stop: Arc<AtomicBool>,
    on_found: Function,
    on_done: Option<Function>,
    places: usize,
}

/// A document open or opening, and all that was made of it.
struct Open {
    shared: Arc<Shared>,
    password: String,
    info: RefCell<Info>,
    known: RefCell<HashMap<Want, Known>>,
    words: RefCell<HashMap<usize, Words>>,
}

pub struct Pdf {
    host: HostRef,
    stop: Rc<Stop>,
    post: Post<(u64, Said)>,
    open: RefCell<Option<Rc<Open>>>,
    generation: Cell<u64>,
    clock: Cell<u64>,
    searches: Cell<u64>,
    search: RefCell<Option<Search>>,
    keep: u64,
    src: RefCell<String>,
    state: Signal<&'static str>,
    error: Signal<String>,
}

#[derive(Clone)]
pub struct PdfRef(pub Rc<Pdf>);

impl Pdf {
    fn open(self: &Rc<Self>, src: &str, password: String) -> mlua::Result<()> {
        if src.is_empty() {
            self.close();
            return Ok(());
        }
        // From one document to the next without a word of "empty" between.
        self.let_go();
        *self.src.borrow_mut() = src.to_owned();
        let pictures = self.host.pictures().ok_or_else(|| err("g.pdf: no renderer to show pages with"))?;
        let path = expand(src.strip_prefix("file://").unwrap_or(src));
        let shared = Arc::new(Shared { bench: Mutex::default(), bell: Condvar::new(), pictures, data: OnceLock::new() });
        let open = Rc::new(Open {
            shared: shared.clone(),
            password: password.clone(),
            info: RefCell::default(),
            known: RefCell::default(),
            words: RefCell::default(),
        });
        let generation = self.generation.get();
        *self.open.borrow_mut() = Some(open);
        self.error.set(String::new());
        self.state.set("loading");
        let post = self.post.clone();
        let spawned = std::thread::Builder::new().name("genoma-pdf".into()).stack_size(STACK).spawn(move || {
            let data = match std::fs::read(&path) {
                Ok(d) => shared.data.get_or_init(|| Arc::new(d)).clone(),
                Err(e) => return post.send((generation, Said::Opened(Err(Fault::Broken(e.to_string()))))),
            };
            std::thread::scope(|s| {
                let say = |said: Said| {
                    // Open, the others join it.
                    if matches!(said, Said::Opened(Ok(_))) {
                        for _ in 1..WORKERS {
                            let (shared, data, password, post) = (&shared, &data, &password, post.clone());
                            let more = std::thread::Builder::new()
                                .name("genoma-pdf".into())
                                .stack_size(STACK)
                                .spawn_scoped(s, move || work(shared, data, password, false, &|said| post.send((generation, said))));
                            if let Err(e) = more {
                                log::warn!("g.pdf: one thread fewer: {e}");
                            }
                        }
                    }
                    post.send((generation, said));
                };
                work(&shared, &data, &password, true, &say);
            });
        });
        if let Err(e) = spawned {
            self.close();
            return Err(err(format!("g.pdf: no thread: {e}")));
        }
        Ok(())
    }

    fn close(&self) {
        self.let_go();
        self.src.borrow_mut().clear();
        self.state.set("empty");
    }

    /// The document let go of, with all that was made of it.
    fn let_go(&self) {
        self.generation.set(self.generation.get() + 1);
        self.stop_search();
        let open = self.open.borrow_mut().take();
        if let Some(open) = open {
            open.shared.close();
            // What still shows a page of it shows none.
            let frames: Vec<_> = open.known.borrow().values().map(|k| k.frame).collect();
            for f in frames {
                f.set(None);
            }
        }
    }

    fn stop_search(&self) {
        if let Some(s) = self.search.borrow_mut().take() {
            s.stop.store(true, Ordering::Relaxed);
        }
    }

    /// The document, once it is open: a binding that asks follows it.
    fn ready(&self) -> Option<Rc<Open>> {
        (self.state.get() == "ready").then(|| self.open.borrow().clone()).flatten()
    }

    fn hear(self: &Rc<Self>, generation: u64, said: Said) {
        if generation != self.generation.get() {
            return;
        }
        let Some(open) = self.open.borrow().clone() else { return };
        match said {
            Said::Opened(Ok(info)) => {
                *open.info.borrow_mut() = info;
                self.state.set("ready");
            }
            Said::Opened(Err(Fault::Locked)) => {
                self.error.set(if open.password.is_empty() { String::new() } else { "not its password".into() });
                self.state.set("locked");
            }
            Said::Opened(Err(Fault::Broken(why))) => {
                log::warn!("g.pdf {}: {why}", self.src.borrow());
                self.error.set(why);
                self.state.set("error");
            }
            Said::Drawn(want, result) => {
                let made = {
                    let mut known = open.known.borrow_mut();
                    let Some(k) = known.get_mut(&want) else {
                        // Let go of while it was drawn.
                        return;
                    };
                    k.asked = false;
                    match result {
                        Ok(size) => {
                            k.size = Some(size);
                            Some((k.frame, format!("genoma:external/{}/1/0,0,1,1/{}x{}", k.key, size.0, size.1)))
                        }
                        Err(why) => {
                            log::warn!("g.pdf {}, page {}: {why}", self.src.borrow(), want.page + 1);
                            k.failed = true;
                            None
                        }
                    }
                };
                if let Some((frame, source)) = made {
                    frame.set(Some(source));
                }
                self.trim(&open);
            }
            Said::Words(page, text, links) => {
                let read = {
                    let mut words = open.words.borrow_mut();
                    let Some(w) = words.get_mut(&page) else { return };
                    w.text = text;
                    w.links = links;
                    w.read
                };
                read.set(true);
            }
            Said::Found(id, found) => self.found(id, found),
        }
    }

    /// The source of a page drawn as wanted, followed by the binding that
    /// asks; the page as it is already drawn until then.
    fn look(self: &Rc<Self>, want: Want) -> Option<String> {
        let open = self.ready()?;
        self.clock.set(self.clock.get() + 1);
        let (frame, stands_in) = {
            let mut known = open.known.borrow_mut();
            let k = known.entry(want).or_insert_with(|| Known {
                frame: owned_by(self.stop.owner, || Signal::new(None)),
                buffer: crate::video::next_id(),
                key: crate::video::next_id(),
                size: None,
                looking: 0,
                asked: false,
                failed: false,
                used: 0,
            });
            k.used = self.clock.get();
            if current_owner().is_some() {
                k.looking += 1;
            }
            if k.size.is_none() && !k.asked && !k.failed {
                k.asked = true;
                open.shared.ask(Job::Draw { want, buffer: k.buffer, key: k.key });
            }
            let (frame, missing) = (k.frame, k.size.is_none() && want.part.is_none());
            // Nearest in size: the least blurred.
            let near = missing
                .then(|| {
                    known
                        .iter_mut()
                        .filter(|(w, k)| w.page == want.page && w.part.is_none() && k.size.is_some())
                        .min_by_key(|(w, _)| w.width.abs_diff(want.width))
                })
                .flatten()
                .and_then(|(_, k)| {
                    k.used = self.clock.get();
                    k.frame.get_untracked().flatten()
                });
            (frame, near)
        };
        if current_owner().is_some() {
            let (me, open) = (Rc::downgrade(self), Rc::downgrade(&open));
            on_cleanup(move || {
                if let (Some(me), Some(open)) = (me.upgrade(), open.upgrade()) {
                    me.leave(&open, &want);
                }
            });
        }
        frame.try_get().flatten().or(stands_in)
    }

    /// One binding fewer looks: the last takes it out of the queue.
    fn leave(&self, open: &Rc<Open>, want: &Want) {
        {
            let mut known = open.known.borrow_mut();
            let Some(k) = known.get_mut(want) else { return };
            k.looking = k.looking.saturating_sub(1);
            if k.looking == 0 && k.asked {
                let mut b = open.shared.bench();
                let before = b.jobs.len();
                b.jobs.retain(|j| !matches!(j, Job::Draw { want: w, .. } if w == want));
                // One already being drawn will say so.
                if b.jobs.len() < before {
                    k.asked = false;
                }
            }
        }
        self.trim(open);
    }

    /// The drawings longest unseen are let go of, past what is kept. One
    /// that may be standing in for its page's next is not.
    fn trim(&self, open: &Open) {
        let mut known = open.known.borrow_mut();
        let coming: HashSet<usize> = known.iter().filter(|(_, k)| k.looking > 0 && k.size.is_none() && !k.failed).map(|(w, _)| w.page).collect();
        let mut idle: Vec<(u64, u64, Want)> = known
            .iter()
            .filter(|(w, k)| k.looking == 0 && !k.asked && !coming.contains(&w.page))
            .map(|(w, k)| (k.used, k.size.map_or(0, weight), *w))
            .collect();
        idle.sort_unstable_by_key(|i| std::cmp::Reverse(i.0));
        let mut kept = 0;
        for (_, weight, want) in idle {
            kept += weight;
            // Never drawn, there is nothing in it to keep.
            if (weight == 0 || kept > self.keep)
                && let Some(k) = known.remove(&want)
            {
                open.shared.drop_buffer(k.buffer);
            }
        }
    }

    /// A page's words and links, once read; asked for, and followed.
    fn words<R>(&self, page: usize, f: impl FnOnce(&Words) -> R) -> Option<R> {
        let open = self.ready()?;
        if page >= open.info.borrow().pages.len() {
            return None;
        }
        let read = open.words.borrow_mut().entry(page).or_insert_with(|| {
            open.shared.ask(Job::Read(page));
            Words { read: owned_by(self.stop.owner, || Signal::new(false)), text: PageText::default(), links: Vec::new() }
        }).read;
        read.try_get().unwrap_or(false).then(|| open.words.borrow().get(&page).map(f)).flatten()
    }

    fn find(self: &Rc<Self>, asked: String, on_found: Function, on_done: Option<Function>) -> mlua::Result<()> {
        self.stop_search();
        let Some(open) = self.open.borrow().clone() else { return Ok(()) };
        let Some(data) = open.shared.data.get().cloned() else { return Ok(()) };
        self.searches.set(self.searches.get() + 1);
        let (id, stop) = (self.searches.get(), Arc::new(AtomicBool::new(false)));
        *self.search.borrow_mut() = Some(Search { id, stop: stop.clone(), on_found, on_done, places: 0 });
        let (post, generation, password) = (self.post.clone(), self.generation.get(), open.password.clone());
        std::thread::Builder::new()
            .name("genoma-pdf-find".into())
            .stack_size(STACK)
            .spawn(move || {
                let doc = catch_unwind(AssertUnwindSafe(|| Document::open(data, &password).ok())).ok().flatten();
                let count = doc.as_ref().map_or(0, |d| d.info().pages.len());
                for page in 0..count {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let places = catch_unwind(AssertUnwindSafe(|| {
                        let text = doc.as_ref().map(|d| d.text(page)).unwrap_or_default();
                        let found = text.find(&asked);
                        found.into_iter().map(|(from, to)| Place { from, to, areas: text.areas(from, to) }).collect::<Vec<_>>()
                    }));
                    if let Ok(places) = places
                        && !places.is_empty()
                    {
                        post.send((generation, Said::Found(id, Some((page, places)))));
                    }
                }
                post.send((generation, Said::Found(id, None)));
            })
            .map_err(|e| err(format!("g.pdf: no thread: {e}")))?;
        Ok(())
    }

    fn found(&self, id: u64, found: Option<(usize, Vec<Place>)>) {
        let owner = self.stop.owner;
        match found {
            Some((page, places)) => {
                let f = {
                    let mut search = self.search.borrow_mut();
                    let Some(s) = search.as_mut().filter(|s| s.id == id) else { return };
                    s.places += places.len();
                    s.on_found.clone()
                };
                call(&f, "g.pdf find", (page + 1, Places(places)), owner);
            }
            None => {
                let Some(s) = self.search.borrow_mut().take_if(|s| s.id == id) else { return };
                if let Some(f) = s.on_done {
                    call(&f, "g.pdf find", s.places, owner);
                }
            }
        }
    }
}

/// x0, y0, x1, y1 as Luau has them: { x, y, w, h }.
fn areas(lua: &Lua, areas: &[[f32; 4]]) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    for a in areas {
        out.push(area(lua, a)?)?;
    }
    Ok(out)
}

fn area(lua: &Lua, a: &[f32; 4]) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("x", a[0])?;
    t.set("y", a[1])?;
    t.set("w", a[2] - a[0])?;
    t.set("h", a[3] - a[1])?;
    Ok(t)
}

struct Places(Vec<Place>);

impl mlua::IntoLua for Places {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        let out = lua.create_table()?;
        for p in self.0 {
            let t = lua.create_table()?;
            t.set("from", p.from + 1)?;
            t.set("to", p.to + 1)?;
            t.set("areas", areas(lua, &p.areas)?)?;
            out.push(t)?;
        }
        Ok(Value::Table(out))
    }
}

fn lead(t: &Table, target: &Target) -> mlua::Result<()> {
    match target {
        Target::Page { page, y } => {
            t.set("page", page + 1)?;
            t.set("top", *y)
        }
        Target::Address(a) => t.set("address", a.as_str()),
    }
}

/// A page's number, from 1, as an index.
fn index(page: i64) -> Option<usize> {
    usize::try_from(page).ok()?.checked_sub(1)
}

fn this(ud: &mlua::AnyUserData) -> mlua::Result<Rc<Pdf>> {
    Ok(ud.borrow::<PdfRef>()?.0.clone())
}

impl UserData for PdfRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("state", |_, this| Ok(this.0.state.get()));
        fields.add_field_method_get("error", |_, this| Ok(this.0.error.get()));
        fields.add_field_method_get("src", |_, this| Ok(this.0.src.borrow().clone()));
        fields.add_field_method_get("count", |_, this| Ok(this.0.ready().map_or(0, |o| o.info.borrow().pages.len())));
        fields.add_field_method_get("title", |_, this| Ok(this.0.ready().and_then(|o| o.info.borrow().title.clone())));
        fields.add_field_method_get("outline", |lua, this| {
            let out = lua.create_table()?;
            let Some(open) = this.0.ready() else { return Ok(out) };
            for e in &open.info.borrow().outline {
                let t = lua.create_table()?;
                t.set("title", e.title.as_str())?;
                t.set("level", e.level)?;
                if let Some(target) = &e.target {
                    lead(&t, target)?;
                }
                out.push(t)?;
            }
            Ok(out)
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_function("open", |_, (ud, src, password): (mlua::AnyUserData, String, Option<String>)| this(&ud)?.open(&src, password.unwrap_or_default()));
        methods.add_function("close", |_, ud: mlua::AnyUserData| {
            this(&ud)?.close();
            Ok(())
        });
        // pdf:size(n) → width, height, points.
        methods.add_method("size", |_, this, page: i64| {
            let size = this.0.ready().and_then(|o| o.info.borrow().pages.get(index(page)?).copied()).unwrap_or_default();
            Ok((size[0], size[1]))
        });
        // pdf:page(n, width, { x, y, w, h }?) → the source of a g.image.
        methods.add_function("page", |_, (ud, page, width, part): (mlua::AnyUserData, i64, f64, Option<Table>)| {
            let me = this(&ud)?;
            let size = me.ready().and_then(|o| o.info.borrow().pages.get(index(page)?).copied());
            let (Some(page), Some([w, h]), true) = (index(page), size, width.is_finite() && width >= 1.0) else { return Ok(None) };
            let part = match part {
                Some(t) => {
                    let n = |k: &str| -> mlua::Result<f32> { t.get::<f32>(k) };
                    Some([n("x")?, n("y")?, n("w")?, n("h")?].map(f32::to_bits))
                }
                None => None,
            };
            // Whole, it is drawn no larger than a texture may be: closer
            // than that is what parts are for.
            let largest = f64::from(LARGEST.min(me.host.pictures().map_or(LARGEST, |p| p.largest())));
            let width = if part.is_some() { width } else { width.min(largest).min((largest * f64::from(w / h)).floor()) };
            Ok(me.look(Want { page, width: width.round().max(1.0) as u32, part }))
        });
        // pdf:links(n) → { { x, y, w, h, page, top } | { …, address } }, nil
        // until the page is read.
        methods.add_method("links", |lua, this, page: i64| {
            let Some(links) = index(page).and_then(|p| this.0.words(p, |w| w.links.clone())) else { return Ok(None) };
            let out = lua.create_table()?;
            for l in &links {
                let t = area(lua, &l.area)?;
                lead(&t, &l.target)?;
                out.push(t)?;
            }
            Ok(Some(out))
        });
        // pdf:text(n) → the page's text, nil until it is read.
        methods.add_method("text", |_, this, page: i64| Ok(index(page).and_then(|p| this.0.words(p, |w| w.text.all()))));
        // pdf:select(n, { from = { x, y }, to = { x, y }, unit }).
        methods.add_method("select", |lua, this, (page, t): (i64, Option<Table>)| {
            let point = |k: &str| -> mlua::Result<Option<[f32; 2]>> {
                let Some(t) = &t else { return Ok(None) };
                t.get::<Option<Table>>(k)?.map(|p| Ok([p.get::<f32>("x")?, p.get::<f32>("y")?])).transpose()
            };
            let unit = match t.as_ref().map(|t| t.get::<Option<String>>("unit")).transpose()?.flatten().as_deref() {
                None | Some("letter") => Unit::Letter,
                Some("word") => Unit::Word,
                Some("line") => Unit::Line,
                Some(other) => return Err(err(format!("pdf:select: unit is \"letter\", \"word\" or \"line\", not {other:?}"))),
            };
            let (from, to) = (point("from")?, point("to")?);
            let chosen = index(page).and_then(|p| {
                this.0.words(p, |w| w.text.between(from, to, unit).map(|(a, b)| (w.text.read(a, b), w.text.areas(a, b))))
            });
            let Some(Some((text, places))) = chosen else { return Ok(None) };
            let out = lua.create_table()?;
            out.set("text", text)?;
            out.set("areas", areas(lua, &places)?)?;
            Ok(Some(out))
        });
        // pdf:over(n, x, y) → whether text lies there (the pointer's shape).
        methods.add_method("over", |_, this, (page, x, y): (i64, f32, f32)| {
            Ok(index(page).and_then(|p| this.0.words(p, |w| w.text.over(x, y))).unwrap_or(false))
        });
        // pdf:find(text, on_found(page, places), on_done(count)): the search
        // before it ends; "" only ends it.
        methods.add_function("find", |_, (ud, asked, on_found, on_done): (mlua::AnyUserData, String, Option<Function>, Option<Function>)| {
            let me = this(&ud)?;
            match on_found {
                Some(f) if !asked.trim().is_empty() => me.find(asked, f, on_done),
                _ => {
                    me.stop_search();
                    Ok(())
                }
            }
        });
    }
}

/// `g.pdf { src = "~/a.pdf", password, keep = 128 }`.
pub fn pdf(host: &HostRef, t: Table) -> mlua::Result<PdfRef> {
    if host.pictures().is_none() {
        return Err(err("g.pdf: no renderer to show pages with"));
    }
    let stop = Stop::new(host);
    let me: Rc<RefCell<std::rc::Weak<Pdf>>> = Rc::default();
    let mine = me.clone();
    let post = mailbox(host, &stop, "pdf", move |(generation, said): (u64, Said)| {
        let pdf = mine.borrow().upgrade();
        if let Some(pdf) = pdf {
            pdf.hear(generation, said);
        }
    })?;
    let pdf = Rc::new(Pdf {
        host: host.clone(),
        stop: stop.clone(),
        post,
        open: RefCell::default(),
        generation: Cell::new(0),
        clock: Cell::new(0),
        searches: Cell::new(0),
        search: RefCell::default(),
        keep: (t.get::<Option<f64>>("keep")?.unwrap_or(128.0).clamp(0.0, 4096.0) * 1024.0 * 1024.0) as u64,
        src: RefCell::default(),
        state: Signal::new("empty"),
        error: Signal::new(String::new()),
    });
    *me.borrow_mut() = Rc::downgrade(&pdf);
    let me = Rc::downgrade(&pdf);
    *stop.also.borrow_mut() = Some(Box::new(move || {
        if let Some(p) = me.upgrade() {
            p.close();
        }
    }));
    if let Some(src) = t.get::<Option<String>>("src")?.filter(|s| !s.is_empty()) {
        pdf.open(&src, t.get::<Option<String>>("password")?.unwrap_or_default())?;
    }
    Ok(PdfRef(pdf))
}
