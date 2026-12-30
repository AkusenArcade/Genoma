//! The surface as assistive technology sees it (PRD §12, question 5): what
//! each node is, what it is called, the state it is in, and the text of a
//! field. Built only while something listens.

use crate::{Kind, NodeId, Prop, Scene};

/// The node's meaning for assistive technology.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Role {
    #[default]
    None,
    Group,
    Label,
    Button,
    Slider,
    Timer,
    Status,
    Alert,
    Checkbox,
    Switch,
    Radio,
    Link,
    Heading,
    Image,
    Progress,
    Field,
    Combo,
    TabList,
    Tab,
    List,
    ListItem,
    Tree,
    TreeItem,
    Menu,
    MenuItem,
    Dialog,
    Tooltip,
}

pub const ROLES: &[(&str, Role)] = &[
    ("group", Role::Group),
    ("label", Role::Label),
    ("button", Role::Button),
    ("slider", Role::Slider),
    ("timer", Role::Timer),
    ("status", Role::Status),
    ("alert", Role::Alert),
    ("checkbox", Role::Checkbox),
    ("switch", Role::Switch),
    ("radio", Role::Radio),
    ("link", Role::Link),
    ("heading", Role::Heading),
    ("image", Role::Image),
    ("progress", Role::Progress),
    ("field", Role::Field),
    ("combo", Role::Combo),
    ("tab_list", Role::TabList),
    ("tab", Role::Tab),
    ("list", Role::List),
    ("list_item", Role::ListItem),
    ("tree", Role::Tree),
    ("tree_item", Role::TreeItem),
    ("menu", Role::Menu),
    ("menu_item", Role::MenuItem),
    ("dialog", Role::Dialog),
    ("tooltip", Role::Tooltip),
];

impl Role {
    pub fn from_name(name: &str) -> Option<Role> {
        ROLES.iter().find(|(n, _)| *n == name).map(|(_, r)| *r)
    }

    /// Something pressed: the keyboard's focus reaches it, and what is
    /// written inside is its name unless it has one.
    pub fn is_pressed(self) -> bool {
        matches!(
            self,
            Role::Button
                | Role::Checkbox
                | Role::Switch
                | Role::Radio
                | Role::Link
                | Role::Combo
                | Role::Tab
                | Role::ListItem
                | Role::TreeItem
                | Role::MenuItem
        )
    }

    /// Whose name is what is written inside it, unless it has one.
    fn named_within(self) -> bool {
        self.is_pressed() || matches!(self, Role::Heading | Role::Label | Role::Status | Role::Alert | Role::Tooltip | Role::Timer)
    }
}

/// What a node says of itself besides its role and its name (`description`,
/// `value`, `checked`…). Kept apart: few nodes say any.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub description: Option<String>,
    pub value: Option<f32>,
    pub value_min: Option<f32>,
    pub value_max: Option<f32>,
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    pub disabled: bool,
    /// The one the arrows are on, where an interface walks by itself.
    pub active: bool,
}

/// A field's text, its caret and the selection's other end (bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub text: String,
    pub caret: usize,
    pub anchor: usize,
    pub secret: bool,
    pub lines: bool,
    pub placeholder: String,
}

/// One node as assistive technology sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Accessible {
    pub id: u64,
    pub role: Role,
    pub name: Option<String>,
    pub said: Said,
    pub field: Option<Written>,
    /// It can be pressed, and the keyboard's focus can reach it.
    pub pressed: bool,
    /// x, y, width, height, logical units, as last drawn.
    pub bounds: [f32; 4],
    pub children: Vec<u64>,
}

impl Scene {
    /// What assistive technology sees: every node with a role or a text, by
    /// a stable id, with its bounds as last drawn (logical units) and its
    /// nearest such descendants. The first entry is the root.
    pub fn accessible(&self) -> Vec<Accessible> {
        let mut out = vec![Accessible {
            id: u64::from(self.root),
            role: Role::Group,
            name: None,
            said: Said::default(),
            field: None,
            pressed: false,
            bounds: self.tree.get_node_context(self.root).map_or([0.0; 4], |n| n.extent),
            children: Vec::new(),
        }];
        let mut children = Vec::new();
        self.accessible_under(self.root, false, &mut out, &mut children);
        out[0].children = children;
        out
    }

    /// `named`: around them is something whose name their texts already are.
    fn accessible_under(&self, node: NodeId, named: bool, out: &mut Vec<Accessible>, found: &mut Vec<u64>) {
        for child in self.tree.children(node).unwrap_or_default() {
            let Some(n) = self.tree.get_node_context(child) else { continue };
            if !n.present || n.opacity <= 0.0 {
                continue;
            }
            let role = match (n.role, n.kind) {
                (Role::None | Role::Group, Kind::Field) => Role::Field,
                (Role::None, Kind::Text) if !named && !n.text.is_empty() => Role::Label,
                (role, _) => role,
            };
            if role == Role::None {
                self.accessible_under(child, named, out, found);
                continue;
            }
            let index = out.len();
            let within = role.named_within();
            let name = n.name.clone().filter(|s| !s.is_empty()).or_else(|| {
                let mut words = Vec::new();
                if within {
                    self.written_in(child, &mut words);
                }
                (!words.is_empty()).then(|| words.join(" "))
            });
            out.push(Accessible {
                id: u64::from(child),
                role,
                name,
                said: n.said.as_deref().cloned().unwrap_or_default(),
                field: n.edit.as_ref().map(|e| {
                    let anchor = e.selection().map_or(e.caret(), |(from, to)| if from == e.caret() { to } else { from });
                    Written {
                        text: e.text().to_owned(),
                        caret: e.caret(),
                        anchor,
                        secret: n.secret,
                        lines: n.page.is_some(),
                        placeholder: n.placeholder.clone(),
                    }
                }),
                pressed: n.interactive && (role.is_pressed() || role == Role::Slider),
                bounds: n.bounds,
                children: Vec::new(),
            });
            found.push(u64::from(child));
            let mut inner = Vec::new();
            self.accessible_under(child, within, out, &mut inner);
            out[index].children = inner;
        }
    }

    /// The texts seen in `node`, itself included, in the tree's order; not
    /// those of something inside with a meaning of its own.
    fn written_in(&self, node: NodeId, out: &mut Vec<String>) {
        let Some(n) = self.tree.get_node_context(node) else { return };
        if n.kind == Kind::Text && !n.text.trim().is_empty() {
            out.push(n.text.trim().to_owned());
        }
        for child in self.tree.children(node).unwrap_or_default() {
            if self.tree.get_node_context(child).is_some_and(|c| c.present && c.opacity > 0.0 && c.role == Role::None) {
                self.written_in(child, out);
            }
        }
    }

    /// Told that assistive technology listens, or no longer: what only it
    /// is told (a name, a state) then asks for a frame when it changes.
    pub fn set_heard(&mut self, heard: bool) {
        self.dirty |= heard && !self.heard;
        self.heard = heard;
    }

    /// The keyboard's focus walks to this field, which hears it come and go.
    pub fn set_takes_focus(&mut self, node: NodeId) {
        if let Some(n) = self.tree.get_node_context_mut(node) {
            n.takes_focus = true;
        }
    }

    /// The fields with the keys that hear the focus come and go: one, but
    /// for the moment another is pressed.
    pub fn walked_fields(&self) -> Vec<NodeId> {
        let mut found = Vec::new();
        self.walk(self.root, &mut |id, n| {
            if n.takes_focus && n.focused {
                found.push(id);
            }
        });
        found
    }

    /// What a node says of itself, if it does.
    pub fn said(&self, node: NodeId) -> Option<&Said> {
        self.tree.get_node_context(node)?.said.as_deref()
    }

    /// Takes back what a node told assistive technology.
    pub fn unsay(&mut self, node: NodeId, prop: Prop) {
        let Some(n) = self.tree.get_node_context_mut(node) else { return };
        if prop == Prop::Name {
            n.name = None;
        }
        if let Some(said) = n.said.as_deref_mut() {
            match prop {
                Prop::Description => said.description = None,
                Prop::Value => said.value = None,
                Prop::ValueMin => said.value_min = None,
                Prop::ValueMax => said.value_max = None,
                Prop::Checked => said.checked = None,
                Prop::Selected => said.selected = None,
                Prop::Expanded => said.expanded = None,
                Prop::Disabled => said.disabled = false,
                Prop::Active => said.active = false,
                _ => {}
            }
        }
        self.dirty |= self.heard;
    }

    /// The caret and the selection put where assistive technology asks
    /// (bytes); false when that is not in the text.
    pub fn field_select(&mut self, node: NodeId, anchor: usize, caret: usize) -> bool {
        let Some(edit) = self.tree.get_node_context_mut(node).and_then(|n| n.edit.as_mut()) else { return false };
        if !edit.text().is_char_boundary(anchor) || !edit.text().is_char_boundary(caret) {
            return false;
        }
        edit.select(anchor, caret);
        edit.reveal = true;
        self.dirty = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;

    fn text(s: &mut Scene, under: NodeId, words: &str) -> NodeId {
        let t = s.create(Kind::Text, Role::None);
        s.append(under, t);
        s.set(t, Prop::Text, Value::Text(words.into()), None).unwrap();
        t
    }

    fn put(s: &mut Scene, under: NodeId, role: Role) -> NodeId {
        let n = s.create(Kind::Capsule, role);
        s.append(under, n);
        n
    }

    #[test]
    fn a_button_is_called_what_is_written_in_it() {
        let mut s = crate::tests::empty_scene();
        let root = s.root();
        let row = put(&mut s, root, Role::ListItem);
        text(&mut s, row, "notes.txt");
        text(&mut s, row, "4 KB");
        let delete = put(&mut s, row, Role::Button);
        s.set(delete, Prop::Name, Value::Text("Delete".into()), None).unwrap();
        text(&mut s, delete, "×");
        text(&mut s, root, "2 files");
        let all = s.accessible();
        let seen: Vec<_> = all.iter().skip(1).map(|a| (a.role, a.name.as_deref())).collect();
        assert_eq!(seen, [(Role::ListItem, Some("notes.txt 4 KB")), (Role::Button, Some("Delete")), (Role::Label, Some("2 files"))]);
        assert_eq!(all[1].children, [u64::from(delete)]);
    }

    #[test]
    fn what_a_node_says_of_itself_is_told() {
        let mut s = crate::tests::empty_scene();
        let root = s.root();
        let n = put(&mut s, root, Role::Switch);
        for (prop, value) in [
            (Prop::Checked, Value::Bool(true)),
            (Prop::Disabled, Value::Bool(true)),
            (Prop::Description, Value::Text("Both ears".into())),
            (Prop::Value, Value::Number(3.0)),
        ] {
            s.set(n, prop, value, None).unwrap();
        }
        let said = &s.accessible()[1].said;
        assert_eq!((said.checked, said.disabled, said.value), (Some(true), true, Some(3.0)));
        assert_eq!(said.description.as_deref(), Some("Both ears"));
    }

    #[test]
    fn a_field_is_one_whatever_it_is_told() {
        let mut s = crate::tests::empty_scene();
        let root = s.root();
        let f = s.create(Kind::Field, Role::None);
        s.append(root, f);
        s.set(f, Prop::Text, Value::Text("héllo".into()), None).unwrap();
        assert!(s.field_select(f, 0, 3));
        assert!(!s.field_select(f, 0, 2), "inside a letter");
        let a = &s.accessible()[1];
        let w = a.field.as_ref().unwrap();
        assert_eq!((a.role, w.text.as_str(), w.caret, w.anchor), (Role::Field, "héllo", 3, 0));
    }

    #[test]
    fn the_focus_walks_what_is_pressed_and_the_fields_that_listen() {
        let mut s = crate::tests::empty_scene();
        let root = s.root();
        let row = put(&mut s, root, Role::ListItem);
        let off = put(&mut s, root, Role::Button);
        let (deaf, heard) = (s.create(Kind::Field, Role::None), s.create(Kind::Field, Role::None));
        for f in [deaf, heard] {
            s.append(root, f);
        }
        for n in [row, off] {
            s.set_interactive(n, true);
        }
        for n in [row, off, deaf, heard] {
            s.set(n, Prop::Width, Value::Number(20.0), None).unwrap();
            s.set(n, Prop::Height, Value::Number(20.0), None).unwrap();
        }
        s.set(off, Prop::Disabled, Value::Bool(true), None).unwrap();
        s.set_takes_focus(heard);
        s.layout(Some(200.0), Some(200.0));
        let _ = s.draw_list(1.0);
        assert_eq!(s.focusables(root), [row, heard]);
        s.set(heard, Prop::Focused, Value::Bool(true), None).unwrap();
        assert_eq!(s.walked_fields(), [heard]);
    }

    #[test]
    fn a_name_nobody_hears_asks_for_no_frame() {
        let mut s = crate::tests::empty_scene();
        let root = s.root();
        let n = put(&mut s, root, Role::Button);
        s.dirty = false;
        s.set(n, Prop::Name, Value::Text("Play".into()), None).unwrap();
        assert!(!s.dirty);
        s.set_heard(true);
        s.dirty = false;
        s.set(n, Prop::Name, Value::Text("Pause".into()), None).unwrap();
        assert!(s.dirty);
    }

    #[test]
    fn every_role_has_one_name() {
        for (i, (name, role)) in ROLES.iter().enumerate() {
            assert_eq!(Role::from_name(name), Some(*role));
            assert!(ROLES[..i].iter().all(|(n, r)| n != name && r != role));
        }
    }
}
