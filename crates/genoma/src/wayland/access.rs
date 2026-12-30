//! The surfaces told to assistive technology, and what it asks of them done
//! (crate::access).

use std::time::{Duration, Instant};

use genoma_scene::NodeId;
use genoma_script::{Input, Key};
use smithay_client_toolkit::reexports::calloop::{
    LoopHandle,
    channel::{Event, channel},
    timer::{TimeoutAction, Timer},
};

use super::{App, Role};
use crate::access::{Access, Asked, Wanted};

/// Told at most this often while a surface moves: a screen reader is not
/// quicker, and each time the whole of it is read.
const BEAT: Duration = Duration::from_millis(100);

impl App {
    pub(super) fn hear_access(&mut self, handle: &LoopHandle<'static, App>) {
        let (asks, asked) = channel();
        let heard = handle.insert_source(asked, |event, _, app: &mut App| {
            let Event::Msg((surface, asked)) = event else { return };
            let Some(i) = app.surfaces.iter().position(|s| s.id == surface) else { return };
            match asked {
                Asked::Listening | Asked::Stopped => {
                    let on = matches!(asked, Asked::Listening);
                    log::debug!("surface {surface}: assistive technology {}", if on { "listens" } else { "is gone" });
                    if let Some(a) = app.surfaces[i].access.as_mut() {
                        a.listen(on);
                    }
                    app.surfaces[i].scene.borrow_mut().set_heard(on);
                    app.tell_access(i, true);
                }
                Asked::Do(request) => {
                    if let Some(wanted) = app.surfaces[i].access.as_ref().and_then(|a| a.wanted(request)) {
                        app.do_wanted(i, wanted);
                    }
                }
            }
        });
        if heard.is_ok() {
            self.access_asks = Some(asks);
        }
    }

    /// Surface `i` as it is now, told if anything listens; `now`, without
    /// waiting for its turn.
    pub(super) fn tell_access(&mut self, i: usize, now: bool) {
        let keys = self.keys_go_to() == Some(i);
        let title = self.access_title(i);
        let Some(asks) = &self.access_asks else { return };
        let s = &mut self.surfaces[i];
        let shown = s.configured && !s.asleep && !matches!(s.role, Role::Popup(None) | Role::Window(None) | Role::Picture(_));
        if !shown {
            s.access = None;
            return;
        }
        let id = s.id;
        let access = s.access.get_or_insert_with(|| Access::new(id, asks));
        if !access.listening {
            return;
        }
        if let Some(wait) = access.told.and_then(|t| BEAT.checked_sub(t.elapsed())).filter(|_| !now) {
            if !std::mem::replace(&mut access.due, true)
                && let Some(handle) = &self.handle
            {
                let _ = handle.insert_source(Timer::from_deadline(Instant::now() + wait), move |_, _, app| {
                    if let Some(i) = app.surfaces.iter().position(|s| s.id == id) {
                        app.tell_access(i, true);
                    }
                    TimeoutAction::Drop
                });
            }
            return;
        }
        access.due = false;
        let scene = s.scene.borrow();
        let mut nodes = scene.accessible();
        // The focus walks while a field keeps the keys (`g.focus_next`): it
        // is on the row the arrows are on.
        if let (Some(field), Some(on)) = (scene.focused_field(), s.focused)
            && field != on
        {
            for n in &mut nodes {
                n.said.active = n.id == u64::from(on);
            }
        }
        // A focus on something that says nothing is told as on what is
        // around it.
        let mut focus = scene.focused_field().or(s.focused).or_else(|| scene.catcher());
        while let Some(f) = focus
            && !nodes.iter().any(|n| n.id == u64::from(f))
        {
            focus = scene.parent(f);
        }
        drop(scene);
        let focus = focus.map_or(nodes[0].id, u64::from);
        access.update(title, focus, keys, nodes);
    }

    /// The surface a key pressed now would go to (`App::key`).
    fn keys_go_to(&self) -> Option<usize> {
        let on = self.keyboard_on.as_ref().and_then(|wl| self.by_wl(wl))?;
        let field = |i: usize| self.surfaces[i].scene.borrow().focused_field().is_some();
        let catches = |i: usize| self.surfaces[i].scene.borrow().catcher().is_some();
        let any = |f: &dyn Fn(usize) -> bool| (0..self.surfaces.len()).find(|i| f(*i));
        if field(on) {
            return Some(on);
        }
        any(&field).or_else(|| (self.walk_scope(on).is_some() || catches(on)).then_some(on)).or_else(|| any(&catches)).or(Some(on))
    }

    fn access_title(&self, i: usize) -> String {
        let s = &self.surfaces[i];
        if s.role.is_window() {
            return self.title_of(i);
        }
        let name = self.specs.get(s.spec).map(|spec| spec.namespace.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Genoma".into());
        match &s.output {
            Some(o) => format!("{name} on {o}"),
            None => name,
        }
    }

    fn do_wanted(&mut self, i: usize, wanted: Wanted) {
        log::debug!("surface {}: assistive technology asks {wanted:?}", self.surfaces[i].id);
        let scene = self.surfaces[i].scene.clone();
        // One that is gone, or not to be pressed any more, is let be.
        let reaches = |id: u64| {
            let node = NodeId::from(id);
            scene.borrow().accessible().iter().any(|a| a.id == id && !a.said.disabled && (a.pressed || a.field.is_some())).then_some(node)
        };
        let middle = |node: NodeId| {
            let [_, _, w, h] = scene.borrow().extent(node).unwrap_or([0.0; 4]);
            (w / 2.0, h / 2.0)
        };
        match wanted {
            Wanted::Press(id) => {
                if let Some(node) = reaches(id) {
                    let (x, y) = middle(node);
                    self.deliver(i, node, Input::Click(272, x, y, 1));
                }
            }
            Wanted::Focus(id) => {
                if let Some(node) = reaches(id) {
                    let walked = scene.borrow().focusables(scene.borrow().root()).contains(&node);
                    if !walked && scene.borrow().is_field(node) {
                        // As a press, which is what gives a field the keys;
                        // its caret stays where it was.
                        let (x, y) = middle(node);
                        self.deliver(i, node, Input::Press(272, x, y, false));
                        self.deliver(i, node, Input::Release(272, x, y));
                        self.deliver(i, node, Input::Click(272, x, y, 1));
                    } else {
                        self.walk_from_field(i);
                        self.focus_on(i, node);
                        self.ring_focus(i);
                    }
                }
            }
            Wanted::Step(id, up) => {
                if let Some(node) = reaches(id) {
                    self.step_slider(i, node, up);
                }
            }
            Wanted::Bring(id, to) => {
                if let Some(node) = reaches(id) {
                    // A step at a time while each brings it nearer.
                    for _ in 0..1000 {
                        let far = |scene: &genoma_scene::Scene| scene.said(node).and_then(|s| s.value).map(|v| to - v);
                        let Some(before) = far(&scene.borrow()) else { break };
                        if before.abs() < f32::EPSILON {
                            break;
                        }
                        self.step_slider(i, node, before > 0.0);
                        let after = far(&scene.borrow()).unwrap_or(before);
                        if after.abs() >= before.abs() {
                            // One too far is taken back; one that did
                            // nothing is the end of the way.
                            if after != before {
                                self.step_slider(i, node, before < 0.0);
                            }
                            break;
                        }
                    }
                }
            }
            Wanted::Reveal(id) => {
                if let Some(node) = reaches(id) {
                    let extent = scene.borrow().extent(node);
                    if let Some([x, y, w, h]) = extent {
                        self.deliver(i, node, Input::FocusWithin(x, y, w, h));
                    }
                    self.reveal_focused(i, node);
                }
            }
            Wanted::Select(id, anchor, caret) => {
                scene.borrow_mut().field_select(NodeId::from(id), anchor, caret);
            }
            Wanted::Write(id, text) => {
                let node = NodeId::from(id);
                let end = scene.borrow().field_text(node).map_or(0, |t| t.len());
                scene.borrow_mut().field_select(node, 0, end);
                self.write_field(i, node, &text);
            }
            Wanted::Insert(id, text) => self.write_field(i, NodeId::from(id), &text),
        }
        self.tell_access(i, true);
    }

    /// A step as the arrows make it.
    fn step_slider(&mut self, i: usize, node: NodeId, up: bool) {
        let key = |name: &str| Key { name: name.to_owned(), text: None, ctrl: false, shift: false, alt: false, logo: false, code: 0 };
        self.deliver(i, node, Input::Key(key(if up { "Right" } else { "Left" })));
    }

    fn write_field(&mut self, i: usize, node: NodeId, text: &str) {
        let scene = self.surfaces[i].scene.clone();
        if scene.borrow_mut().field_insert(node, text) {
            let whole = scene.borrow().field_text(node).unwrap_or_default();
            self.deliver(i, node, Input::Change(whole));
        }
    }
}
