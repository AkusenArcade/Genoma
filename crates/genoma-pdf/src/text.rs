//! What a page says, and where: the characters in the order the file draws
//! them, each in its box, with the spaces and the line ends the file leaves
//! out (it only places letters) read from the distance between them.

use std::collections::HashSet;

use hayro::{
    hayro_interpret::{
        BlendMode, ClipPath, Device, DrawMode, DrawProps, Image, ImageDrawProps, SoftMask,
        font::{Glyph, GlyphRun},
        hayro_cmap::BfString,
    },
    kurbo::{BezPath, Point, Rect, Vec2},
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

/// What comes before a letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Before {
    Nothing,
    Space,
    Line,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Letter {
    /// What it reads as: more than one character for a ligature.
    pub text: String,
    /// x0, y0, x1, y1.
    pub area: [f32; 4],
    pub before: Before,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageText {
    pub letters: Vec<Letter>,
}

/// How much a choice by two points takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Letter,
    Word,
    Line,
}

/// A gap wider than this share of the letters' size is a space.
const SPACE: f64 = 0.12;
/// A letter further than this from the line of the one before it, or this
/// far back along it, begins another line.
const OFF_LINE: f64 = 0.5;

pub(crate) struct Reader {
    sheet: Rect,
    letters: Vec<Letter>,
    /// Where the last letter ended, which way its line goes, its size.
    last: Option<(Point, Vec2, f64)>,
    /// A space drawn as a letter, waiting for the one after it.
    space: bool,
    /// Letters already met, and where: a bold made by drawing twice, a
    /// fill and then a stroke, are read once.
    met: HashSet<(String, i64, i64)>,
}

impl Reader {
    pub(crate) fn new(sheet: Rect) -> Reader {
        Reader { sheet, letters: Vec::new(), last: None, space: false, met: HashSet::new() }
    }

    pub(crate) fn done(self) -> PageText {
        PageText { letters: self.letters }
    }
}

impl<'a> Device<'a> for Reader {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        for g in run.glyphs() {
            let text = match g.as_unicode() {
                Some(BfString::Char(c)) => c.to_string(),
                Some(BfString::String(s)) => s,
                None => continue,
            };
            let place = props.transform * g.transform();
            let advance = match &**g {
                Glyph::Outline(o) => o.advance_width(),
                Glyph::Type3(t) => t.advance_width(),
            };
            let advance = f64::from(advance.unwrap_or(500.0));
            let at = place * Point::ZERO;
            let end = place * Point::new(advance, 0.0);
            let c = place.as_coeffs();
            let size = (c[2] * c[2] + c[3] * c[3]).sqrt() * 1000.0;
            let along = (c[0] * c[0] + c[1] * c[1]).sqrt();
            if !(size.is_finite() && size > 0.01 && along > 0.0) {
                continue;
            }
            let way = Vec2::new(c[0] / along, c[1] / along);
            if text.chars().all(|c| c.is_whitespace() || c.is_control()) {
                // Where it stands is where the next letter is measured from.
                self.space = true;
                if let Some((e, d, s)) = &mut self.last
                    && off_line(*e, *d, *s, at, size).is_none()
                {
                    *e = end;
                }
                continue;
            }
            if !self.met.insert((text.clone(), (at.x * 4.0).round() as i64, (at.y * 4.0).round() as i64)) {
                continue;
            }
            let corners = [(0.0, -200.0), (advance, -200.0), (0.0, 800.0), (advance, 800.0)].map(|(x, y)| place * Point::new(x, y));
            let area = corners.iter().skip(1).fold(Rect::from_points(corners[0], corners[0]), |r, p| r.union_pt(*p));
            // Outside the sheet it is not seen.
            if !area.overlaps(self.sheet) {
                continue;
            }
            let before = match self.last {
                None => Before::Nothing,
                Some((e, d, s)) => match off_line(e, d, s, at, size) {
                    None => Before::Line,
                    Some(gap) if self.space || gap > size.max(s) * SPACE => Before::Space,
                    Some(_) => Before::Nothing,
                },
            };
            self.space = false;
            self.last = Some((end, way, size));
            self.letters.push(Letter { text, area: [area.x0 as f32, area.y0 as f32, area.x1 as f32, area.y1 as f32], before });
        }
    }
}

/// How far along its line a letter at `at` is from where the last ended;
/// None when it is on another.
fn off_line(end: Point, way: Vec2, last: f64, at: Point, size: f64) -> Option<f64> {
    let step = at - end;
    let (along, away) = (step.dot(way), step.cross(way).abs());
    let size = size.max(last);
    (away <= size * OFF_LINE && along >= -size * OFF_LINE).then_some(along)
}

impl PageText {
    /// The letters `from` to `to`, both within, as text.
    pub fn read(&self, from: usize, to: usize) -> String {
        let mut out = String::new();
        for (n, l) in self.letters.iter().enumerate().take(to.saturating_add(1)).skip(from) {
            if n > from {
                match l.before {
                    Before::Nothing => {}
                    Before::Space => out.push(' '),
                    Before::Line => out.push('\n'),
                }
            }
            out.push_str(&l.text);
        }
        // Ligatures drawn as one sign ("ﬁ") are the letters they stand for.
        out.chars().flat_map(plain).collect()
    }

    pub fn all(&self) -> String {
        self.read(0, usize::MAX)
    }

    /// The boxes behind the letters `from` to `to`: one for each line, or
    /// each piece of a line with a wide gap in it (columns, a table).
    pub fn areas(&self, from: usize, to: usize) -> Vec<[f32; 4]> {
        let mut out: Vec<[f32; 4]> = Vec::new();
        for (n, l) in self.letters.iter().enumerate().take(to.saturating_add(1)).skip(from) {
            let a = l.area;
            if n > from
                && l.before != Before::Line
                && let Some(r) = out.last_mut()
            {
                let tall = (r[3] - r[1]).max(a[3] - a[1]);
                if a[0] - r[2] < tall * 2.0 && r[0] - a[2] < tall * 2.0 {
                    *r = [r[0].min(a[0]), r[1].min(a[1]), r[2].max(a[2]), r[3].max(a[3])];
                    continue;
                }
            }
            out.push(a);
        }
        out
    }

    /// The letter nearest to a point: one on its own row first.
    pub fn nearest(&self, x: f32, y: f32) -> Option<usize> {
        let off = |v: f32, a: f32, b: f32| (a - v).max(v - b).max(0.0);
        let far = |l: &Letter| {
            let (dx, dy) = (off(x, l.area[0], l.area[2]), off(y, l.area[1], l.area[3]));
            // Up or down counts for more: a row's margin is that row's.
            dx * dx + dy * dy * 64.0
        };
        self.letters.iter().enumerate().min_by(|a, b| far(a.1).total_cmp(&far(b.1))).map(|(n, _)| n)
    }

    /// Whether a point is on a letter or in the small gaps between them.
    pub fn over(&self, x: f32, y: f32) -> bool {
        self.letters.iter().any(|l| {
            let [x0, y0, x1, y1] = l.area;
            let room = (y1 - y0) * 0.3;
            x >= x0 - room && x <= x1 + room && y >= y0 && y <= y1
        })
    }

    /// The letters between two points (None: the page's start, its end),
    /// first and last within, whole words or lines as `unit` asks. None
    /// where there is no text, or, letter by letter, when the points have
    /// none between them.
    pub fn between(&self, a: Option<[f32; 2]>, b: Option<[f32; 2]>, unit: Unit) -> Option<(usize, usize)> {
        let end = self.letters.len().checked_sub(1)?;
        let at = |p: Option<[f32; 2]>, none: usize| p.map_or(Some(none), |p| self.nearest(p[0], p[1]));
        let (first, last) = (at(a, 0)?, at(b, end)?);
        // On one letter, the point further left is the first.
        let turned = first > last || (first == last && matches!((a, b), (Some(a), Some(b)) if a[0] > b[0]));
        let ((mut from, p), (mut to, q)) = if turned { ((last, b), (first, a)) } else { ((first, a), (last, b)) };
        if unit == Unit::Letter {
            // A letter is taken once the pointer has passed its middle.
            let past = |n: usize, p: [f32; 2]| {
                let r = self.letters[n].area;
                p[0] > (r[0] + r[2]) / 2.0
            };
            if p.is_some_and(|p| past(from, p)) {
                from += 1;
            }
            if q.is_some_and(|q| !past(to, q)) {
                to = to.checked_sub(1)?;
            }
            return (from <= to).then_some((from, to));
        }
        let ends = |l: &Letter| l.before == Before::Line || (unit == Unit::Word && l.before == Before::Space);
        while from > 0 && !ends(&self.letters[from]) {
            from -= 1;
        }
        while to + 1 < self.letters.len() && !ends(&self.letters[to + 1]) {
            to += 1;
        }
        Some((from, to))
    }

    /// Where `asked` is said: each time its first and last letter. Capitals
    /// and accents count for nothing, a line's end is a space, and a word
    /// broken by a hyphen at one is found whole.
    pub fn find(&self, asked: &str) -> Vec<(usize, usize)> {
        let asked: Vec<char> = asked.split_whitespace().collect::<Vec<_>>().join(" ").chars().flat_map(folded).collect();
        if asked.is_empty() {
            return Vec::new();
        }
        let mut said: Vec<(char, usize)> = Vec::new();
        for (n, l) in self.letters.iter().enumerate() {
            match l.before {
                Before::Nothing => {}
                Before::Line if n > 1 && said.last().is_some_and(|c| c.0 == '-') && self.letters[n - 2].text.chars().all(char::is_alphabetic) && l.text.chars().all(char::is_lowercase) => {
                    said.pop();
                }
                _ => said.push((' ', n)),
            }
            said.extend(l.text.chars().flat_map(folded).map(|c| (c, n)));
        }
        let mut out = Vec::new();
        let mut at = 0;
        while at + asked.len() <= said.len() {
            if said[at..at + asked.len()].iter().zip(&asked).all(|(s, a)| s.0 == *a) {
                out.push((said[at].1, said[at + asked.len() - 1].1));
                at += asked.len();
            } else {
                at += 1;
            }
        }
        out
    }
}

/// A ligature as its letters; anything else as it is.
fn plain(c: char) -> impl Iterator<Item = char> {
    let ligature = ('\u{fb00}'..='\u{fb06}').contains(&c);
    std::iter::once(c).nfkc().filter(move |_| ligature).chain((!ligature).then_some(c))
}

/// As it is compared: small, without accents, signs of one kind alike.
fn folded(c: char) -> impl Iterator<Item = char> {
    let c = match c {
        '\u{2010}'..='\u{2015}' | '\u{ad}' => '-',
        '\u{2018}' | '\u{2019}' => '\'',
        '\u{201c}' | '\u{201d}' => '"',
        c => c,
    };
    std::iter::once(c).nfkd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase)
}
