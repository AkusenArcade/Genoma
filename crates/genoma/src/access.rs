//! What a screen reader sees and does (PRD §12, question 5): each surface is
//! an AT-SPI window through AccessKit, holding what the scene says of its
//! nodes (genoma-scene's `access`). It follows the keyboard's focus and the
//! caret, and what it asks for (a press, a caret put elsewhere) is done as
//! the person would have.
//!
//! Nothing is built while no assistive technology listens: `listening` is
//! false, and a surface asks for nothing more than that.

use std::{collections::HashMap, time::Instant};

use accesskit::{
    Action, ActionData, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Live, Node, NodeId, Rect, Role, TextDirection,
    TextPosition, TextSelection, TreeId, TreeInfo, TreeUpdate,
};
use genoma_render::SurfaceId;
use genoma_scene::{
    Accessible, Role as SceneRole,
    access::Written,
};
use smithay_client_toolkit::reexports::calloop::channel::Sender;
use unicode_segmentation::UnicodeSegmentation;

/// What came from the accessibility bus, on a thread of its own.
pub enum Asked {
    Listening,
    Stopped,
    Do(ActionRequest),
}

pub type Asks = Sender<(SurfaceId, Asked)>;

/// What assistive technology wants done, in the scene's words.
#[derive(Clone, Debug, PartialEq)]
pub enum Wanted {
    Press(u64),
    Focus(u64),
    /// A slider one step down or up.
    Step(u64, bool),
    /// A slider brought to a value, as near as its steps come.
    Bring(u64, f32),
    Reveal(u64),
    /// The field's whole text.
    Write(u64, String),
    /// What is selected in a field, or its caret's place, replaced.
    Insert(u64, String),
    /// A field's anchor and caret, bytes.
    Select(u64, usize, usize),
}

pub struct Access {
    adapter: accesskit_unix::Adapter,
    pub listening: bool,
    /// When it was last told, and whether it is about to be again.
    pub told: Option<Instant>,
    pub due: bool,
    last: Option<(String, u64, Vec<Accessible>)>,
    walking: bool,
    runs: Runs,
}

struct Handler(SurfaceId, Asks);

impl ActivationHandler for Handler {
    /// Asked of the main thread, which answers with an update.
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        let _ = self.1.send((self.0, Asked::Listening));
        None
    }
}

impl ActionHandler for Handler {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.1.send((self.0, Asked::Do(request)));
    }
}

impl DeactivationHandler for Handler {
    fn deactivate_accessibility(&mut self) {
        let _ = self.1.send((self.0, Asked::Stopped));
    }
}

fn role(a: &Accessible) -> Role {
    match a.role {
        SceneRole::None | SceneRole::Group => Role::Group,
        SceneRole::Label => Role::Label,
        SceneRole::Button => Role::Button,
        SceneRole::Slider => Role::Slider,
        SceneRole::Timer => Role::Timer,
        SceneRole::Status => Role::Status,
        SceneRole::Alert => Role::Alert,
        SceneRole::Checkbox => Role::CheckBox,
        SceneRole::Switch => Role::Switch,
        SceneRole::Radio => Role::RadioButton,
        SceneRole::Link => Role::Link,
        SceneRole::Heading => Role::Heading,
        SceneRole::Image => Role::Image,
        SceneRole::Progress => Role::ProgressIndicator,
        SceneRole::Field => match &a.field {
            Some(f) if f.secret => Role::PasswordInput,
            Some(f) if f.lines => Role::MultilineTextInput,
            _ => Role::TextInput,
        },
        SceneRole::Combo => Role::ComboBox,
        SceneRole::TabList => Role::TabList,
        SceneRole::Tab => Role::Tab,
        SceneRole::List => Role::ListBox,
        SceneRole::ListItem => Role::ListBoxOption,
        SceneRole::Tree => Role::Tree,
        SceneRole::TreeItem => Role::TreeItem,
        SceneRole::Menu => Role::Menu,
        SceneRole::MenuItem if a.said.checked.is_some() => Role::MenuItemCheckBox,
        SceneRole::MenuItem => Role::MenuItem,
        SceneRole::Dialog => Role::Dialog,
        SceneRole::Tooltip => Role::Tooltip,
    }
}

/// The most characters of a run: a word's place in it is told in a byte.
const RUN: usize = 255;
/// Where the runs' own ids begin, past any of the scene's nodes.
const RUN_IDS: u64 = 1 << 62;

/// A stretch of a field's text as AccessKit wants it: a line, or a piece of
/// a long one.
#[derive(Debug, PartialEq)]
struct Run {
    /// Where each of its characters begins in the field's text, and its end.
    at: Vec<usize>,
    value: String,
    lengths: Vec<u8>,
    words: Vec<u8>,
    /// The next one goes on with its line.
    goes_on: bool,
}

fn runs_of(field: &Written) -> Vec<Run> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut lines: Vec<&str> = field.text.split_inclusive('\n').collect();
    // After the last line break there is a line, still empty.
    if field.text.is_empty() || field.text.ends_with('\n') {
        lines.push("");
    }
    for line in lines {
        // A character is what the arrows go over; one too long for a byte
        // (a letter under a heap of marks) is told in pieces.
        let mut characters: Vec<&str> = Vec::new();
        for g in line.graphemes(true) {
            if g.len() <= usize::from(u8::MAX) {
                characters.push(g);
            } else {
                characters.extend(g.split("").filter(|c| !c.is_empty()));
            }
        }
        let pieces = characters.len().div_ceil(RUN).max(1);
        for i in 0..pieces {
            let piece = &characters[i * RUN..characters.len().min((i + 1) * RUN)];
            let mut run = Run { at: vec![at], value: String::new(), lengths: Vec::new(), words: Vec::new(), goes_on: i + 1 < pieces };
            let mut before = false;
            for (n, c) in piece.iter().enumerate() {
                let word = c.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_');
                if word && !before {
                    run.words.push(n as u8);
                }
                before = word;
                // A password's letters stay here.
                let shown = if field.secret { "•" } else { c };
                run.value.push_str(shown);
                run.lengths.push(shown.len() as u8);
                at += c.len();
                run.at.push(at);
            }
            if field.secret {
                run.words.clear();
            }
            out.push(run);
        }
    }
    out
}

/// Which run a place in the text (bytes) is in, and which character of it.
fn place(runs: &[Run], byte: usize) -> (usize, usize) {
    let i = runs.iter().rposition(|r| r.at[0] <= byte).unwrap_or(0);
    (i, runs.get(i).map_or(0, |r| r.at.iter().rposition(|a| *a <= byte).unwrap_or(0)))
}

/// The ids of the runs of each field, the same from one update to the next,
/// and what each was: where an answer that names one points.
#[derive(Default)]
struct Runs {
    ids: HashMap<(u64, usize), u64>,
    last: HashMap<u64, (u64, Vec<usize>)>,
}

impl Runs {
    fn id(&mut self, field: u64, n: usize) -> u64 {
        let next = RUN_IDS + self.ids.len() as u64;
        *self.ids.entry((field, n)).or_insert(next)
    }

    /// The field and the byte a place in a run is.
    fn byte(&self, place: &TextPosition) -> Option<(u64, usize)> {
        let (field, at) = self.last.get(&place.node.0)?;
        Some((*field, *at.get(place.character_index)?))
    }
}

/// A value as it was written: 0.55, where the scene's single precision
/// made wider would be read out as 0.550000011920929.
fn told(v: f32) -> f64 {
    v.to_string().parse().unwrap_or(v.into())
}

/// The row the interface's arrows are on.
fn row(nodes: &[Accessible]) -> Option<u64> {
    nodes.iter().find(|n| n.said.active).map(|n| n.id)
}

/// What the scene says, as AccessKit's tree. `walking`: the arrows moved
/// over the rows beside the field with the keys (a launcher's), so the row
/// is what is read, until something is typed again.
fn tree(title: &str, focus: u64, walking: bool, nodes: &[Accessible], runs: &mut Runs) -> TreeUpdate {
    runs.last.clear();
    let root = NodeId(nodes[0].id);
    let known = |id: u64| nodes.iter().any(|n| n.id == id);
    let mut focus = if known(focus) { focus } else { root.0 };
    let mut out = Vec::with_capacity(nodes.len());
    let active = row(nodes);
    // On nothing pressed, nor written in: the row the arrows are on.
    if let Some(a) = active
        && !nodes.iter().any(|n| n.id == focus && (n.pressed || n.field.is_some()))
    {
        focus = a;
    }
    for (i, a) in nodes.iter().enumerate() {
        let mut node = Node::new(if i == 0 { Role::Window } else { role(a) });
        let mut children: Vec<NodeId> = a.children.iter().map(|c| NodeId(*c)).collect();
        if i == 0 {
            node.set_label(title.to_owned());
        } else if let Some(name) = &a.name {
            node.set_label(name.clone());
            // A label's text is its value too: that is what a screen
            // reader reads out of a text, as AccessKit models it.
            if a.role == SceneRole::Label {
                node.set_value(name.clone());
            }
        }
        let said = &a.said;
        // AccessKit's AT-SPI side does not carry `expanded` yet (0.21): it is
        // said in words besides.
        let open = said.expanded.map(|open| if open { "expanded" } else { "collapsed" }.to_owned());
        let words: Vec<String> = said.description.clone().into_iter().chain(open).collect();
        if !words.is_empty() {
            node.set_description(words.join(", "));
        }
        if said.disabled {
            node.set_disabled();
        }
        if let Some(on) = said.checked {
            node.set_toggled(on.into());
        }
        if let Some(on) = said.selected {
            node.set_selected(on);
        }
        if let Some(open) = said.expanded {
            node.set_expanded(open);
        }
        if matches!(a.role, SceneRole::Slider | SceneRole::Progress) {
            node.set_min_numeric_value(told(said.value_min.unwrap_or(0.0)));
            node.set_max_numeric_value(told(said.value_max.unwrap_or(1.0)));
        }
        if let Some(v) = said.value {
            node.set_numeric_value(told(v));
        }
        match a.role {
            SceneRole::Status => node.set_live(Live::Polite),
            SceneRole::Alert => node.set_live(Live::Assertive),
            SceneRole::Dialog => node.set_modal(),
            _ => {}
        }
        if a.pressed && !said.disabled {
            node.add_action(Action::Focus);
            node.add_action(Action::ScrollIntoView);
            if a.role == SceneRole::Slider {
                node.add_action(Action::Increment);
                node.add_action(Action::Decrement);
                node.add_action(Action::SetValue);
            } else {
                node.add_action(Action::Click);
            }
        }
        if let Some(field) = &a.field {
            for action in [Action::Focus, Action::SetValue, Action::ReplaceSelectedText, Action::SetTextSelection] {
                node.add_action(action);
            }
            if !field.placeholder.is_empty() {
                node.set_placeholder(field.placeholder.clone());
            }
            if let (Some(row), true) = (active, walking && focus == a.id) {
                node.set_active_descendant(NodeId(row));
            }
            let stretches = runs_of(field);
            let ids: Vec<NodeId> = (0..stretches.len()).map(|n| NodeId(runs.id(a.id, n))).collect();
            let to = |byte: usize| {
                let (r, c) = place(&stretches, byte);
                TextPosition { node: ids[r], character_index: c }
            };
            node.set_text_selection(TextSelection { anchor: to(field.anchor), focus: to(field.caret) });
            let mut before = None;
            for (n, run) in stretches.into_iter().enumerate() {
                let mut text = Node::new(Role::TextRun);
                text.set_value(run.value);
                text.set_character_lengths(run.lengths);
                text.set_word_starts(run.words);
                text.set_text_direction(TextDirection::LeftToRight);
                if let Some(b) = before {
                    text.set_previous_on_line(b);
                }
                before = run.goes_on.then_some(ids[n]);
                if run.goes_on {
                    text.set_next_on_line(ids[n + 1]);
                }
                runs.last.insert(ids[n].0, (a.id, run.at));
                out.push((ids[n], text));
            }
            children.extend(ids);
        }
        let [x, y, w, h] = a.bounds;
        node.set_bounds(Rect { x0: x as f64, y0: y as f64, x1: (x + w) as f64, y1: (y + h) as f64 });
        node.set_children(children);
        out.push((NodeId(a.id), node));
    }
    let mut info = TreeInfo::new(root);
    info.toolkit_name = Some("Genoma".into());
    info.toolkit_version = Some(env!("CARGO_PKG_VERSION").into());
    TreeUpdate { nodes: out, tree: Some(info), tree_id: TreeId::ROOT, focus: NodeId(focus) }
}

/// Whether the person walks the rows beside the field with the keys, from
/// what changed: the focus or the field's text and caret, no; the row, yes.
fn walks(before: Option<(u64, &[Accessible])>, now: (u64, &[Accessible]), was: bool) -> bool {
    let Some(before) = before else { return false };
    let written = |of: (u64, &[Accessible])| of.1.iter().find(|n| n.id == of.0).and_then(|n| n.field.clone());
    if before.0 != now.0 || written(before) != written(now) {
        return false;
    }
    was || row(before.1) != row(now.1)
}

impl Access {
    pub fn new(surface: SurfaceId, asks: &Asks) -> Access {
        let handler = || Handler(surface, asks.clone());
        let adapter = accesskit_unix::Adapter::new(handler(), handler(), handler());
        Access { adapter, listening: false, told: None, due: false, last: None, walking: false, runs: Runs::default() }
    }

    /// Publishes the tree if it differs from the last one published. `focus`
    /// is the node with the keyboard's focus, or the nearest that speaks
    /// around it; `keys`, whether the surface has the keyboard.
    pub fn update(&mut self, title: String, focus: u64, keys: bool, nodes: Vec<Accessible>) {
        self.told = Some(Instant::now());
        let now = (title, focus, nodes);
        if self.last.as_ref() != Some(&now) {
            self.walking = walks(self.last.as_ref().map(|l| (l.1, &l.2[..])), (now.1, &now.2), self.walking);
            let (runs, walking) = (&mut self.runs, self.walking);
            self.adapter.update_if_active(|| tree(&now.0, now.1, walking, &now.2, runs));
            self.last = Some(now);
        }
        self.adapter.update_window_focus_state(keys);
    }

    pub fn listen(&mut self, on: bool) {
        self.listening = on;
        self.last = None;
    }

    pub fn wanted(&self, request: ActionRequest) -> Option<Wanted> {
        let node = request.target_node.0;
        Some(match (request.action, request.data) {
            (Action::Click, _) => Wanted::Press(node),
            (Action::Focus, _) => Wanted::Focus(node),
            (Action::Increment, _) => Wanted::Step(node, true),
            (Action::Decrement, _) => Wanted::Step(node, false),
            (Action::ScrollIntoView, _) => Wanted::Reveal(node),
            (Action::SetValue, Some(ActionData::NumericValue(v))) => Wanted::Bring(node, v as f32),
            (Action::SetValue, Some(ActionData::Value(text))) => Wanted::Write(node, text.into()),
            (Action::ReplaceSelectedText, Some(ActionData::Value(text))) => Wanted::Insert(node, text.into()),
            (Action::SetTextSelection, Some(ActionData::SetTextSelection(to))) => {
                let ((field, anchor), (other, caret)) = (self.runs.byte(&to.anchor)?, self.runs.byte(&to.focus)?);
                (field == other).then_some(Wanted::Select(field, anchor, caret))?
            }
            (action, _) => {
                log::debug!("accessibility: {action:?} on {node} is not something Genoma does");
                return None;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use genoma_scene::access::Said;

    fn field(text: &str, caret: usize) -> Written {
        Written { text: text.into(), caret, anchor: caret, secret: false, lines: true, placeholder: String::new() }
    }

    fn node(id: u64, role: SceneRole, children: &[u64]) -> Accessible {
        Accessible { id, role, name: None, said: Said::default(), field: None, pressed: false, bounds: [0.0; 4], children: children.into() }
    }

    fn whole(runs: &[Run]) -> String {
        runs.iter().map(|r| r.value.as_str()).collect()
    }

    #[test]
    fn a_text_is_told_a_line_at_a_time() {
        let f = field("due parole\n\nè così\n", 13);
        let runs = runs_of(&f);
        assert_eq!(runs.iter().map(|r| r.value.as_str()).collect::<Vec<_>>(), ["due parole\n", "\n", "è così\n", ""]);
        assert_eq!(runs[0].words, [0, 4]);
        assert_eq!(runs[2].lengths, [2, 1, 1, 1, 1, 2, 1]);
        assert_eq!(place(&runs, 11), (1, 0));
        assert_eq!(place(&runs, 14), (2, 1), "past the è");
        assert_eq!(place(&runs, f.text.len()), (3, 0), "the empty line at the end");
    }

    #[test]
    fn a_long_line_goes_on_from_run_to_run() {
        let f = field(&"parola ".repeat(100), 0);
        let runs = runs_of(&f);
        assert_eq!(runs.iter().map(|r| (r.lengths.len(), r.goes_on)).collect::<Vec<_>>(), [(255, true), (255, true), (190, false)]);
        assert_eq!(whole(&runs), f.text);
        assert_eq!(place(&runs, 255), (1, 0));
    }

    #[test]
    fn a_heap_of_marks_is_told_whole() {
        let f = field(&format!("e{}x", "\u{301}".repeat(200)), 0);
        let runs = runs_of(&f);
        assert_eq!(whole(&runs), f.text);
        assert_eq!(runs.iter().flat_map(|r| &r.lengths).map(|l| usize::from(*l)).sum::<usize>(), f.text.len());
    }

    #[test]
    fn a_password_is_dots() {
        let f = Written { secret: true, ..field("pèsca", 3) };
        let runs = runs_of(&f);
        assert_eq!((whole(&runs).as_str(), runs[0].words.len()), ("•••••", 0));
        assert_eq!(place(&runs, 3), (0, 2));
    }

    #[test]
    fn the_focus_is_the_field_with_the_row_the_arrows_are_on() {
        let mut list = vec![node(1, SceneRole::Group, &[2, 3]), node(2, SceneRole::Field, &[]), node(3, SceneRole::ListItem, &[])];
        list[1].field = Some(field("", 0));
        list[2].said.active = true;
        let mut runs = Runs::default();
        let update = tree("Launcher", 2, true, &list, &mut runs);
        assert_eq!(update.focus, NodeId(2));
        let typed = &update.nodes.iter().find(|(id, _)| *id == NodeId(2)).unwrap().1;
        assert_eq!(typed.active_descendant(), Some(NodeId(3)));
        // Without a field, the row itself.
        assert_eq!(tree("Menu", 1, false, &list, &mut runs).focus, NodeId(3));
        assert_eq!(tree("Menu", 99, false, &list[..2], &mut runs).focus, NodeId(1), "one that is gone");
    }

    #[test]
    fn the_arrows_read_the_row_and_typing_the_field() {
        let mut a = vec![node(1, SceneRole::Group, &[2, 3, 4]), node(2, SceneRole::Field, &[]), node(3, SceneRole::ListItem, &[]), node(4, SceneRole::ListItem, &[])];
        a[1].field = Some(field("fi", 2));
        a[2].said.active = true;
        assert!(!walks(None, (2, &a), false));
        let mut b = a.clone();
        (b[2].said.active, b[3].said.active) = (false, true);
        assert!(walks(Some((2, &a)), (2, &b), false));
        assert!(walks(Some((2, &b)), (2, &b), true), "still on it");
        // Typed: the first row is another, and the field is what is read.
        let mut c = a.clone();
        c[1].field = Some(field("fil", 3));
        assert!(!walks(Some((2, &b)), (2, &c), true));
    }

    #[test]
    fn a_value_is_told_as_it_was_written() {
        assert_eq!((told(0.55), told(0.1 + 0.2), told(40.0)), (0.55, 0.3, 40.0));
    }

    #[test]
    fn a_place_in_a_run_is_one_in_the_text() {
        let mut list = vec![node(1, SceneRole::Group, &[2]), node(2, SceneRole::Field, &[])];
        list[1].field = Some(field("uno\nè due", 0));
        let mut runs = Runs::default();
        let update = tree("", 2, false, &list, &mut runs);
        let second = update.nodes[1..].iter().find(|(_, n)| n.value() == Some("è due")).unwrap().0;
        assert_eq!(runs.byte(&TextPosition { node: second, character_index: 1 }), Some((2, 6)));
        assert_eq!(runs.byte(&TextPosition { node: second, character_index: 9 }), None);
    }
}
