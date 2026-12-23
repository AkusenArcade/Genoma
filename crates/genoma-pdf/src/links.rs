//! Where a document leads: the links on its pages and its outline, read
//! from the file's own objects.

use std::collections::HashSet;

use hayro::{
    hayro_interpret::util::TransformExt,
    hayro_syntax::{
        Pdf,
        object::{Array, Dict, MaybeRef, Name, Object, Rect, String as Bytes},
        page::Page,
    },
    kurbo::Point,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// A page, from 0, and how far down it, when the file says.
    Page { page: usize, y: Option<f32> },
    /// Out of the document: an address, given as the file writes it. It is
    /// whoever opens it that decides which are safe.
    Address(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    /// x0, y0, x1, y1.
    pub area: [f32; 4],
    pub target: Target,
}

/// A line of the outline, in reading order; `level` from 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub title: String,
    pub level: usize,
    pub target: Option<Target>,
}

/// An outline longer or deeper than any real one is a file made to hurt.
const ENTRIES: usize = 20_000;
const DEEPEST: usize = 32;

/// The file's own strings: UTF-16 or UTF-8 where they say so, else
/// PDFDocEncoding, which is Latin-1 but for a few signs.
pub(crate) fn words(bytes: &[u8]) -> String {
    let wide = |rest: &[u8], big: bool| {
        let units: Vec<u16> = rest.chunks_exact(2).map(|p| if big { u16::from_be_bytes([p[0], p[1]]) } else { u16::from_le_bytes([p[0], p[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    let text = match bytes {
        [0xfe, 0xff, rest @ ..] => wide(rest, true),
        [0xff, 0xfe, rest @ ..] => wide(rest, false),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => bytes
            .iter()
            .map(|b| match b {
                0x80 => '•',
                0x83 => '…',
                0x84 => '—',
                0x85 => '–',
                0x8d => '“',
                0x8e => '”',
                0x8f => '‘',
                0x90 => '’',
                0x92 => '™',
                0x93 => 'ﬁ',
                0x94 => 'ﬂ',
                0xa0 => '€',
                b => char::from(*b),
            })
            .collect(),
    };
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn root(pdf: &Pdf) -> Option<Dict<'_>> {
    pdf.xref().get::<Dict<'_>>(pdf.xref().root_id())
}

pub(crate) fn links(pdf: &Pdf, page: &Page<'_>) -> Vec<Link> {
    let Some(annotations) = page.raw().get::<Array<'_>>("Annots") else { return Vec::new() };
    let place = page.initial_transform(true).to_kurbo();
    annotations
        .filter_iter::<Dict<'_>>()
        .filter(|a| a.get::<Name<'_>>("Subtype").is_some_and(|s| s.as_str() == "Link"))
        .filter_map(|a| {
            let r = a.get::<Rect>("Rect")?;
            let (p, q) = (place * Point::new(r.x0, r.y0), place * Point::new(r.x1, r.y1));
            let area = [p.x.min(q.x) as f32, p.y.min(q.y) as f32, p.x.max(q.x) as f32, p.y.max(q.y) as f32];
            Some(Link { area, target: target(pdf, &a)? })
        })
        .collect()
}

/// Where a link or a line of the outline leads: its action, or its
/// destination.
fn target(pdf: &Pdf, from: &Dict<'_>) -> Option<Target> {
    if let Some(action) = from.get::<Dict<'_>>("A") {
        return match action.get::<Name<'_>>("S")?.as_str() {
            "URI" => Some(Target::Address(words(action.get::<Bytes<'_>>("URI")?.as_bytes()).trim().to_owned())),
            "GoTo" => destination(pdf, action.get::<Object<'_>>("D")?, 0),
            _ => None,
        };
    }
    destination(pdf, from.get::<Object<'_>>("Dest")?, 0)
}

/// A destination: written there, or by a name kept in the document.
fn destination(pdf: &Pdf, d: Object<'_>, deep: usize) -> Option<Target> {
    if deep > 4 {
        return None;
    }
    match d {
        Object::Array(a) => place(pdf, &a),
        Object::Dict(d) => destination(pdf, d.get::<Object<'_>>("D")?, deep + 1),
        Object::Name(n) => named(pdf, n.as_str().as_bytes(), deep),
        Object::String(s) => named(pdf, s.as_bytes(), deep),
        _ => None,
    }
}

fn named(pdf: &Pdf, name: &[u8], deep: usize) -> Option<Target> {
    let root = root(pdf)?;
    if let Some(d) = root.get::<Dict<'_>>("Dests").and_then(|d| d.get::<Object<'_>>(name)) {
        return destination(pdf, d, deep + 1);
    }
    let mut nodes = vec![root.get::<Dict<'_>>("Names")?.get::<Dict<'_>>("Dests")?];
    let mut seen = 0;
    while let Some(node) = nodes.pop() {
        seen += 1;
        if seen > ENTRIES {
            return None;
        }
        // A branch says its first and last name.
        if let Some(limits) = node.get::<Array<'_>>("Limits") {
            let ends: Vec<Bytes<'_>> = limits.filter_iter().collect();
            if let [first, last] = &ends[..]
                && (name < first.as_bytes() || name > last.as_bytes())
            {
                continue;
            }
        }
        if let Some(names) = node.get::<Array<'_>>("Names") {
            let mut pairs = names.iter::<Object<'_>>();
            while let (Some(key), Some(value)) = (pairs.next(), pairs.next()) {
                if matches!(&key, Object::String(k) if k.as_bytes() == name) {
                    return destination(pdf, value, deep + 1);
                }
            }
        }
        if let Some(kids) = node.get::<Array<'_>>("Kids") {
            nodes.extend(kids.filter_iter::<Dict<'_>>());
        }
    }
    None
}

/// `[page /XYZ left top zoom]` and its kin.
fn place(pdf: &Pdf, a: &Array<'_>) -> Option<Target> {
    let pages = pdf.pages();
    let page = match a.raw_iter().next()? {
        MaybeRef::Ref(r) => pages.iter().position(|p| p.raw().obj_id() == Some(r.into()))?,
        // A number is another document's way, met in this one's too.
        MaybeRef::NotRef(o) => usize::try_from(o.into_i32()?).ok().filter(|n| *n < pages.len())?,
    };
    let rest: Vec<Object<'_>> = a.iter::<Object<'_>>().skip(1).collect();
    let number = |n: usize| rest.get(n).cloned().and_then(Object::into_f32).map(f64::from);
    let kind = rest.first().cloned().and_then(Object::into_name);
    let top = match kind.as_ref().map(|k| k.as_str()) {
        Some("XYZ") => number(2),
        Some("FitH" | "FitBH") => number(1),
        Some("FitR") => number(4),
        _ => None,
    };
    let p = &pages[page];
    let y = top.map(|t| {
        let x = p.intersected_crop_box().x0;
        ((p.initial_transform(true).to_kurbo() * Point::new(x, t)).y as f32).clamp(0.0, p.render_dimensions().1)
    });
    Some(Target::Page { page, y })
}

pub(crate) fn outline(pdf: &Pdf) -> Vec<Entry> {
    let mut out = Vec::new();
    let Some(first) = root(pdf).and_then(|r| r.get::<Dict<'_>>("Outlines")).and_then(|o| o.get::<Dict<'_>>("First")) else { return out };
    let mut met = HashSet::new();
    let mut waiting = vec![(first, 0)];
    while let Some((item, level)) = waiting.pop() {
        if out.len() >= ENTRIES || item.obj_id().is_some_and(|id| !met.insert(id)) {
            continue;
        }
        // Its children first, then what follows it.
        if let Some(next) = item.get::<Dict<'_>>("Next") {
            waiting.push((next, level));
        }
        if level < DEEPEST
            && let Some(child) = item.get::<Dict<'_>>("First")
        {
            waiting.push((child, level + 1));
        }
        let title = item.get::<Bytes<'_>>("Title").map(|t| words(t.as_bytes()).trim().to_owned()).unwrap_or_default();
        out.push(Entry { title, level, target: target(pdf, &item) });
    }
    out
}
