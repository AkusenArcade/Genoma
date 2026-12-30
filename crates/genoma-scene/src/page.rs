//! A field on several lines (`multiline`): its text cut at the newlines and
//! each line shaped on its own, when it is first seen. A key shapes the line
//! it is typed in and no other, and a frame draws the lines in view, so a
//! long text costs what a short one does. What a line not seen yet takes up
//! is guessed from its length until it is; the guess is mended without what
//! is in view moving.

use std::sync::Arc;

use genoma_render::{Text, cosmic_text as ct};
use unicode_segmentation::UnicodeSegmentation;

use crate::{Node, Out, TextStyle, field::Editor, flat, optical_shift};

/// How the text is set.
pub struct Look<'a> {
    pub style: TextStyle<'a>,
    pub size: f32,
}

impl Look<'_> {
    pub fn line(&self) -> f32 {
        (self.size * 1.2).ceil()
    }
}

struct Line {
    /// Its first byte in the text.
    start: usize,
    /// How many rows it wraps to, and its width: guessed until `known`.
    rows: u32,
    width: f32,
    known: bool,
    buffer: Option<Arc<ct::Buffer>>,
}

impl Line {
    fn at(start: usize) -> Self {
        Line { start, rows: 1, width: 0.0, known: false, buffer: None }
    }
}

/// A place in the page: the line, the row of it, and how far along the row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub line: usize,
    pub row: usize,
    pub x: f32,
}

pub struct Page {
    lines: Vec<Line>,
    /// Lines go on to the next row at the page's width.
    wraps: bool,
    width: f32,
    /// How many lines keep their shape.
    shaped: usize,
    /// Where a row's letters stand: its baseline under its top, and how far
    /// down they move to look centred in it (`optical_shift`). One for the
    /// whole page, so that no line sits higher than its neighbour.
    letters: Option<(f32, f32)>,
    /// How far lines measured above what is in view have moved it, in all.
    pub shifted: f64,
}

impl Default for Page {
    fn default() -> Self {
        Page { lines: vec![Line::at(0)], wraps: false, width: 0.0, shaped: 0, letters: None, shifted: 0.0 }
    }
}

/// Lines measured, not guessed, to say how tall a page wants to be: past
/// these it is taller than any screen.
const MEASURED: usize = 200;

impl Page {
    /// Lays a text that is there already.
    pub fn start(&mut self, edit: &mut Editor) {
        edit.take_changed();
        self.lines = std::iter::once(0).chain(edit.text().match_indices('\n').map(|(i, _)| i + 1)).map(Line::at).collect();
        self.shaped = 0;
    }

    /// Follows what changed in the text since it was last looked at.
    pub fn sync(&mut self, edit: &mut Editor, size: f32) {
        let Some(c) = edit.take_changed() else { return };
        let text = edit.text();
        let first = self.lines.partition_point(|l| l.start <= c.from).max(1) - 1;
        let last = self.lines.partition_point(|l| l.start <= c.old_to).max(1) - 1;
        let moved = |i: usize| i + c.new_to - c.old_to;
        for l in &mut self.lines[last + 1..] {
            l.start = moved(l.start);
        }
        let from = self.lines[first].start;
        let to = self.lines.get(last + 1).map_or(text.len(), |l| l.start - 1);
        let mut fresh = vec![Line::at(from)];
        fresh.extend(text[from..to].match_indices('\n').map(|(i, _)| Line::at(from + i + 1)));
        let n = fresh.len();
        // The first of them is likely the one typed in: as tall as it was
        // until it is shaped.
        fresh[0].rows = self.lines[first].rows;
        let gone = self.lines.splice(first..=last, fresh);
        self.shaped -= gone.filter(|l| l.buffer.is_some()).count();
        for i in first + 1..first + n {
            self.guess(i, text, size);
        }
    }

    fn guess(&mut self, i: usize, text: &str, size: f32) {
        let (a, b) = self.span(i, text);
        self.lines[i].rows = if self.wraps && self.width > 0.0 { ((b - a) as f32 * size * 0.5 / self.width).ceil().max(1.0) as u32 } else { 1 };
    }

    /// Every line to be shaped again: another font, another width.
    pub fn forget(&mut self, edit: &Editor, size: f32) {
        self.letters = None;
        self.shaped = 0;
        for i in 0..self.lines.len() {
            self.lines[i].buffer = None;
            self.lines[i].known = false;
            self.lines[i].width = 0.0;
            self.guess(i, edit.text(), size);
        }
    }

    pub fn set_width(&mut self, wraps: bool, width: f32, edit: &Editor, size: f32) {
        if self.wraps != wraps || (wraps && self.width != width) {
            (self.wraps, self.width) = (wraps, width);
            self.forget(edit, size);
        }
    }

    /// A line's bytes, without what ends it.
    pub fn span(&self, i: usize, text: &str) -> (usize, usize) {
        let a = self.lines[i].start;
        let b = self.lines.get(i + 1).map_or(text.len(), |l| l.start - 1);
        (a, if text[a..b].ends_with('\r') { b - 1 } else { b })
    }

    pub fn line_of(&self, at: usize) -> usize {
        self.lines.partition_point(|l| l.start <= at).max(1) - 1
    }

    fn rows_before(&self, line: usize) -> f64 {
        if self.wraps { self.lines[..line].iter().map(|l| f64::from(l.rows)).sum() } else { line as f64 }
    }

    /// How large the text is, logical units: as wide as the widest line
    /// seen, and its caret.
    pub fn extent(&self, line: f32) -> [f64; 2] {
        let width = self.lines.iter().map(|l| l.width).fold(0.0, f32::max);
        [f64::from(width) + 1.0, self.rows_before(self.lines.len()) * f64::from(line)]
    }

    fn shape(&mut self, i: usize, fonts: &mut ct::FontSystem, look: &Look<'_>, edit: &Editor) -> Arc<ct::Buffer> {
        if let Some(b) = &self.lines[i].buffer {
            return b.clone();
        }
        let (a, b) = self.span(i, edit.text());
        // A carriage return alone is no line's end here; it is drawn as a
        // space, a byte as it is.
        let mut text = edit.text()[a..b].replace('\r', " ");
        if let Some((pre, _)) = edit.preedit()
            && self.line_of(edit.caret()) == i
        {
            text.insert_str(edit.caret().min(b) - a, pre);
        }
        let mut buffer = ct::Buffer::new_empty(ct::Metrics::new(look.size, look.line()));
        buffer.set_wrap(if self.wraps { ct::Wrap::WordOrGlyph } else { ct::Wrap::None });
        buffer.set_size(self.wraps.then_some(self.width.max(1.0)), None);
        let attrs = ct::AttrsList::new(&look.style.attrs(fonts.db()));
        buffer.lines.push(ct::BufferLine::new(text, ct::LineEnding::None, attrs, ct::Shaping::Advanced));
        buffer.shape_until_scroll(fonts, false);
        let l = &mut self.lines[i];
        (l.rows, l.width, l.known) = (0, 0.0, true);
        for run in buffer.layout_runs() {
            l.rows += 1;
            l.width = l.width.max(run.line_w);
        }
        l.rows = l.rows.max(1);
        let buffer = Arc::new(buffer);
        l.buffer = Some(buffer.clone());
        self.shaped += 1;
        buffer
    }

    /// Where byte `at` of the text falls in its line as drawn, and back,
    /// past what an input method is composing in it.
    fn shown(&self, i: usize, at: usize, edit: &Editor) -> usize {
        let within = at - self.lines[i].start;
        match edit.preedit() {
            Some((pre, _)) if at > edit.caret() && self.line_of(edit.caret()) == i => within + pre.len(),
            Some((pre, cursor)) if at == edit.caret() => within + cursor.unwrap_or(pre.len()).min(pre.len()),
            _ => within,
        }
    }

    fn told(&self, i: usize, shown: usize, edit: &Editor) -> usize {
        let start = self.lines[i].start;
        if let Some((pre, _)) = edit.preedit()
            && self.line_of(edit.caret()) == i
        {
            let caret = edit.caret() - start;
            return start + if shown <= caret { shown } else { shown.saturating_sub(pre.len()).max(caret) };
        }
        start + shown
    }

    /// Where the caret stands before byte `at`; `upstream`, at the end of
    /// the row it wraps at rather than the start of the next.
    pub fn spot(&mut self, at: usize, upstream: bool, fonts: &mut ct::FontSystem, look: &Look<'_>, edit: &Editor) -> Spot {
        let line = self.line_of(at);
        let buffer = self.shape(line, fonts, look, edit);
        let at = self.shown(line, at, edit);
        let row = row_of(&buffer, at, upstream);
        let x = buffer.layout_runs().nth(row).map_or(0.0, |r| caret_in(&r, at));
        Spot { line, row, x: if self.wraps { x.min(self.width - 1.0).max(0.0) } else { x } }
    }

    /// The byte nearest to `x` in a row, and whether it is the place where
    /// the row wraps.
    fn byte_in(&mut self, line: usize, row: usize, x: f32, fonts: &mut ct::FontSystem, look: &Look<'_>, edit: &Editor) -> (usize, bool) {
        let buffer = self.shape(line, fonts, look, edit);
        let Some(run) = buffer.layout_runs().nth(row) else { return (self.span(line, edit.text()).1, false) };
        let at = byte_near(&run, x);
        let upstream = row_of(&buffer, at, false) > row;
        (self.told(line, at, edit), upstream)
    }

    /// The row under `y`, from the top of the text.
    fn row_at(&mut self, y: f64, line: f32) -> (usize, usize) {
        let mut row = (y / f64::from(line)).floor().max(0.0) as usize;
        if !self.wraps {
            return if row < self.lines.len() { (row, 0) } else { (self.lines.len() - 1, usize::MAX) };
        }
        for (i, l) in self.lines.iter().enumerate() {
            if row < l.rows as usize {
                return (i, row);
            }
            row -= l.rows as usize;
        }
        (self.lines.len() - 1, usize::MAX)
    }

    /// The byte under a point of the text, as `byte_in`.
    pub fn hit(&mut self, x: f32, y: f64, fonts: &mut ct::FontSystem, look: &Look<'_>, edit: &Editor) -> (usize, bool) {
        let (line, row) = self.row_at(y, look.line());
        self.shape(line, fonts, look, edit);
        let row = row.min(self.lines[line].rows as usize - 1);
        self.byte_in(line, row, x, fonts, look, edit)
    }

    /// `by` rows down from the caret (up, below 0), as near `goal` as the
    /// row goes: past either end of the text, that end.
    pub fn step(&mut self, by: i64, fonts: &mut ct::FontSystem, look: &Look<'_>, edit: &Editor) -> (usize, bool, f32) {
        let from = self.spot(edit.caret(), edit.upstream, fonts, look, edit);
        let goal = edit.goal.unwrap_or(from.x);
        let (mut line, mut row) = (from.line, from.row as i64 + by);
        loop {
            self.shape(line, fonts, look, edit);
            let rows = i64::from(self.lines[line].rows);
            if row < 0 {
                if line == 0 {
                    return (0, false, goal);
                }
                line -= 1;
                self.shape(line, fonts, look, edit);
                row += i64::from(self.lines[line].rows);
            } else if row >= rows {
                if line + 1 == self.lines.len() {
                    return (edit.text().len(), false, goal);
                }
                row -= rows;
                line += 1;
            } else {
                let (at, upstream) = self.byte_in(line, row as usize, goal, fonts, look, edit);
                return (at, upstream, goal);
            }
        }
    }

    /// Whether the caret's line is read from right to left.
    pub fn rtl(&mut self, fonts: &mut ct::FontSystem, look: &Look<'_>, edit: &Editor) -> bool {
        let buffer = self.shape(self.line_of(edit.caret()), fonts, look, edit);
        reads_left(&buffer)
    }

    /// The start or the end of the caret's row.
    pub fn row_end(&mut self, end: bool, fonts: &mut ct::FontSystem, look: &Look<'_>, edit: &Editor) -> (usize, bool) {
        let spot = self.spot(edit.caret(), edit.upstream, fonts, look, edit);
        let buffer = self.shape(spot.line, fonts, look, edit);
        let (a, b) = rows(&buffer).get(spot.row).copied().unwrap_or((0, 0));
        let at = if end { b } else { a };
        (self.told(spot.line, at, edit), end && spot.row + 1 < self.lines[spot.line].rows as usize)
    }

    /// How tall it is in rows: the first lines measured, the rest guessed.
    pub fn rows(&mut self, enough: f64, fonts: &mut ct::FontSystem, look: &Look<'_>, edit: &Editor) -> f64 {
        if self.wraps {
            let mut rows = 0.0;
            for i in 0..self.lines.len().min(MEASURED) {
                if !self.lines[i].known {
                    self.shape(i, fonts, look, edit);
                }
                rows += f64::from(self.lines[i].rows);
                if rows >= enough {
                    break;
                }
            }
        }
        self.rows_before(self.lines.len())
    }

    /// Shapes what is in view from `scroll` down, and says which line is
    /// first and how far down the text it starts. A line measured for the
    /// first time above the top carries `scroll` with it: what is in view
    /// stays where it is.
    fn view(&mut self, scroll: &mut f64, height: f32, fonts: &mut ct::FontSystem, look: &Look<'_>, edit: &Editor) -> (usize, f64, usize) {
        let h = f64::from(look.line());
        let (first, top) = loop {
            let (i, row) = self.row_at(*scroll, look.line());
            let top = if row == usize::MAX { self.rows_before(i) * h } else { ((*scroll / h).floor().max(0.0) - row as f64) * h };
            if self.lines[i].known {
                self.shape(i, fonts, look, edit);
                break (i, top);
            }
            let was = self.lines[i].rows;
            self.shape(i, fonts, look, edit);
            if top < *scroll {
                let by = (f64::from(self.lines[i].rows) - f64::from(was)) * h;
                let to = (*scroll + by).max(top);
                self.shifted += to - *scroll;
                *scroll = to;
            }
        };
        let (mut y, mut i) = (top, first);
        while i < self.lines.len() && y < *scroll + f64::from(height) {
            self.shape(i, fonts, look, edit);
            y += f64::from(self.lines[i].rows) * h;
            i += 1;
        }
        (first, top, i)
    }

    /// Lines out of sight let go of their shapes, once there are many.
    fn prune(&mut self, first: usize, past: usize) {
        if self.shaped <= 200 + 3 * (past - first) {
            return;
        }
        for (i, l) in self.lines.iter_mut().enumerate() {
            if (i < first || i >= past) && l.buffer.take().is_some() {
                self.shaped -= 1;
            }
        }
    }

    fn letters(&mut self, fonts: &mut ct::FontSystem, look: &Look<'_>) -> (f32, f32) {
        if let Some(l) = self.letters {
            return l;
        }
        let mut b = ct::Buffer::new_empty(ct::Metrics::new(look.size, look.line()));
        b.set_wrap(ct::Wrap::None);
        b.set_text("Hx", &look.style.attrs(fonts.db()), ct::Shaping::Advanced, None);
        b.shape_until_scroll(fonts, false);
        let l = (b.layout_runs().next().map_or(look.size, |r| r.line_y), optical_shift(fonts.db(), &b));
        self.letters = Some(l);
        l
    }
}

/// Whether a one-line buffer is read from right to left: as its first letter
/// that says so is.
pub fn reads_left(buffer: &ct::Buffer) -> bool {
    buffer.layout_runs().next().is_some_and(|r| r.rtl)
}

/// Where each row of a line begins and ends, bytes of the line: a row ends
/// where the next begins.
fn rows(buffer: &ct::Buffer) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut len = 0;
    for run in buffer.layout_runs() {
        len = run.text.len();
        let start = run.glyphs.iter().map(|g| g.start).min().unwrap_or(if out.is_empty() { 0 } else { len });
        // What is before a line's first glyph is that row's.
        out.push((if out.is_empty() { 0 } else { start }, len));
    }
    for i in 1..out.len() {
        out[i - 1].1 = out[i].0;
    }
    if let Some(last) = out.last_mut() {
        last.1 = len;
    }
    out
}

fn row_of(buffer: &ct::Buffer, at: usize, upstream: bool) -> usize {
    let rows = rows(buffer);
    let row = rows.iter().rposition(|r| r.0 <= at).unwrap_or(0);
    if upstream && row > 0 && rows[row].0 == at { row - 1 } else { row }
}

/// What one or more characters are drawn as, in one piece: a letter with its
/// marks, two joined into one shape. Bytes of the line, and its two edges,
/// logical units from the row's start.
#[derive(Clone, Copy)]
struct Cluster {
    from: usize,
    to: usize,
    left: f32,
    right: f32,
    rtl: bool,
}

impl Cluster {
    /// How far along it byte `at` stands: from its left edge for what is
    /// written from the left, from its right edge for what is not.
    fn at(&self, text: &str, at: usize) -> f32 {
        let share = if at <= self.from {
            0.0
        } else if at >= self.to {
            1.0
        } else {
            let (mut before, mut all) = (0, 0);
            for (i, _) in text[self.from..self.to].grapheme_indices(true) {
                before += usize::from(self.from + i < at);
                all += 1;
            }
            before as f32 / all.max(1) as f32
        };
        let along = (self.right - self.left) * share;
        if self.rtl { self.right - along } else { self.left + along }
    }
}

/// A row's clusters, each beside the one before it: from left to right, or
/// from right to left in a line read so. A mark has a glyph of its own
/// beside its letter's, before or after it: they are one here.
fn clusters<'a>(run: &'a ct::LayoutRun<'_>) -> impl Iterator<Item = Cluster> + 'a {
    let mut glyphs = run.glyphs.iter().peekable();
    std::iter::from_fn(move || {
        let g = glyphs.next()?;
        let mut c = Cluster { from: g.start, to: g.end, left: g.x, right: g.x + g.w, rtl: g.level.is_rtl() };
        while let Some(g) = glyphs.next_if(|g| g.start == c.from) {
            c.to = c.to.max(g.end);
            c.left = c.left.min(g.x);
            c.right = c.right.max(g.x + g.w);
        }
        Some(c)
    })
}

/// Where the caret stands before byte `at` in a row, logical units from the
/// row's start: at the edge the character there begins from, and past the
/// last one at the edge that one ends at.
pub fn caret_in(run: &ct::LayoutRun<'_>, at: usize) -> f32 {
    let mut before: Option<Cluster> = None;
    let mut first: Option<Cluster> = None;
    for c in clusters(run) {
        if c.from <= at && at < c.to {
            return c.at(run.text, at);
        }
        if c.to <= at && before.is_none_or(|b| b.to < c.to) {
            before = Some(c);
        }
        if first.is_none_or(|f| c.from < f.from) {
            first = Some(c);
        }
    }
    before.or(first).map_or(0.0, |c| c.at(run.text, at))
}

/// The byte of a row nearest to `x`, logical units from the row's start.
/// Past either end of the row, that end of it as it is read.
pub fn byte_near(run: &ct::LayoutRun<'_>, x: f32) -> usize {
    let (mut from, mut to) = (usize::MAX, 0);
    let (mut left, mut right) = (f32::MAX, f32::MIN);
    let mut near: Option<(f32, usize)> = None;
    for c in clusters(run) {
        (from, to) = (from.min(c.from), to.max(c.to));
        (left, right) = (left.min(c.left), right.max(c.right));
        if x < c.left || x > c.right {
            continue;
        }
        let inside = run.text[c.from..c.to].grapheme_indices(true).map(|(i, _)| c.from + i);
        for at in inside.chain([c.to]) {
            let far = (c.at(run.text, at) - x).abs();
            if near.is_none_or(|(d, _)| far < d) {
                near = Some((far, at));
            }
        }
    }
    match near {
        _ if to == 0 => 0,
        _ if x <= left => if run.rtl { to } else { from },
        _ if x >= right => if run.rtl { from } else { to },
        Some((_, at)) => at,
        None => to,
    }
}

/// Where the characters `from..to` of a row are drawn, from left to right,
/// logical units from the row's start. One stretch, but for a row written
/// both ways: what is next to each other to read may not be so to see.
pub fn stretches(run: &ct::LayoutRun<'_>, from: usize, to: usize) -> Vec<(f32, f32)> {
    let mut found: Vec<(f32, f32)> = clusters(run)
        .filter(|c| c.from < to && c.to > from)
        .map(|c| (c.at(run.text, from), c.at(run.text, to)))
        .map(|(a, b)| (a.min(b), a.max(b)))
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f32, f32)> = Vec::new();
    for (a, b) in found {
        match out.last_mut() {
            Some(last) if a - last.1 < 0.5 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// A page's parts, borrowed apart: the page, its text, and how it is set.
pub fn parts(n: &mut Node) -> Option<(&mut Page, &mut Editor, Look<'_>)> {
    let style = TextStyle { font: n.font.as_deref(), italic: n.italic, tabular: n.tabular, weight: n.weight, tracking: n.tracking };
    let look = Look { style, size: n.font_size };
    let (page, edit) = (n.page.as_deref_mut()?, n.edit.as_deref_mut()?);
    page.sync(edit, look.size);
    Some((page, edit, look))
}

/// How tall a page `width` wide is, logical units; `enough` stops the
/// counting there.
pub fn measure(fonts: &mut ct::FontSystem, n: &mut Node, width: f32, enough: f32) -> f32 {
    let wraps = n.wrap;
    let Some((page, edit, look)) = parts(n) else { return 0.0 };
    page.set_width(wraps, width, edit, look.size);
    let line = look.line();
    (page.rows(f64::from(enough / line), fonts, &look, edit) * f64::from(line)) as f32
}

/// The page: what is selected, its lines in view, what is being composed
/// underlined, and the caret while it has the keys.
pub fn draw(fonts: &mut ct::FontSystem, n: &mut Node, origin: [f32; 2], layout: &taffy::Layout, scale: f32, alpha: f32, out: &mut Out) {
    let fade = |c: [f32; 4]| [c[0], c[1], c[2], c[3] * alpha];
    n.settle_selection();
    let (wraps, colour, focused) = (n.wrap, n.color, n.focused);
    let selected = if n.selection_color[3] > 0.0 { n.selection_color } else { [colour[0], colour[1], colour[2], colour[3] * 0.25] };
    let caret_colour = if n.caret_color[3] > 0.0 { n.caret_color } else { colour };
    let hint = n.edit.as_ref().is_some_and(|e| e.text().is_empty() && e.preedit().is_none()) && !n.placeholder.is_empty();
    let hint_colour = if n.placeholder_color[3] > 0.0 { n.placeholder_color } else { [colour[0], colour[1], colour[2], colour[3] * 0.45] };
    let mut scroll = [f64::from(n.scroll_x), f64::from(n.scroll_y)];
    let left = origin[0] + layout.padding.left;
    let top = origin[1] + layout.padding.top;
    let room = [
        (layout.size.width - layout.padding.left - layout.padding.right).max(1.0),
        (layout.size.height - layout.padding.top - layout.padding.bottom).max(0.0),
    ];
    let hinted = hint.then(|| {
        let across = wraps.then_some(room[0]);
        if let Some(b) = n.buffer.as_ref().filter(|b| b.size().0 == across) {
            return b.clone();
        }
        let style = TextStyle { font: n.font.as_deref(), italic: n.italic, tabular: n.tabular, weight: n.weight, tracking: n.tracking };
        let mut b = ct::Buffer::new_empty(ct::Metrics::new(n.font_size, (n.font_size * 1.2).ceil()));
        b.set_wrap(if wraps { ct::Wrap::WordOrGlyph } else { ct::Wrap::None });
        b.set_size(across, None);
        b.set_text(&n.placeholder, &style.attrs(fonts.db()), ct::Shaping::Advanced, None);
        b.shape_until_scroll(fonts, false);
        let b = Arc::new(b);
        n.buffer = Some(b.clone());
        b
    });
    let Some((page, edit, look)) = parts(n) else { return };
    let line = look.line();
    page.set_width(wraps, room[0], edit, look.size);

    let clamped = |page: &Page, scroll: [f64; 2]| {
        let e = page.extent(line);
        [
            if wraps { 0.0 } else { scroll[0].clamp(0.0, (e[0] - f64::from(room[0])).max(0.0)) },
            scroll[1].clamp(0.0, (e[1] - f64::from(room[1])).max(0.0)),
        ]
    };
    let reveal = std::mem::take(&mut edit.reveal);
    let mut spot = page.spot(edit.caret(), edit.upstream, fonts, &look, edit);
    // Lines measured on the way to the caret may put it out of sight again.
    let mut seen = (0, 0.0, 0);
    for _ in 0..4 {
        let mut held = true;
        if reveal {
            let (x, y) = (f64::from(spot.x), (page.rows_before(spot.line) + spot.row as f64) * f64::from(line));
            let to = [
                scroll[0].max(x - f64::from(room[0]) + 1.0).min(x),
                scroll[1].max(y + f64::from(line) - f64::from(room[1])).min(y),
            ];
            held = to == scroll;
            scroll = to;
        }
        scroll = clamped(page, scroll);
        let was = scroll[1];
        seen = page.view(&mut scroll[1], room[1], fonts, &look, edit);
        scroll = clamped(page, scroll);
        if scroll[1] != was {
            seen = page.view(&mut scroll[1], room[1], fonts, &look, edit);
        } else if held {
            break;
        }
    }
    spot.x = if wraps { spot.x } else { spot.x.max(0.0) };
    let (first, first_top, past) = seen;
    page.prune(first, past);
    let (baseline, shift) = page.letters(fonts, &look);

    let saved = out.clip;
    out.clip = [
        saved[0].max(left * scale),
        saved[1].max(top * scale),
        saved[2].min((left + room[0]) * scale),
        saved[3].min((top + room[1]) * scale),
    ];
    let px = |v: f32| (v * scale).round();
    let hair = scale.round().max(1.0);
    // Rows fall on whole pixels counted from the text's own top, so their
    // spacing does not shimmer as it scrolls.
    let base = (f64::from(top) - scroll[1]) * f64::from(scale);
    let row_y = |down: f64| (base.round() + (down * f64::from(scale)).round()) as f32;
    let across = left - scroll[0] as f32;

    if let Some(b) = hinted {
        // Read from right to left, it is against the right side.
        let w = if reads_left(&b) && wraps { room[0] } else { b.layout_runs().map(|r| r.line_w).fold(0.0, f32::max) };
        let h = b.layout_runs().count() as f32 * line;
        let line_y = b.layout_runs().next().map_or(0.0, |r| r.line_y);
        let y = row_y(0.0) + ((baseline + shift) * scale).round() - (line_y * scale).round();
        out.list.push_text(Text { buffer: b, origin: [px(left), y], scale, color: fade(hint_colour), clip: out.clip }, [w * scale, h * scale]);
    }
    let selection = if edit.preedit().is_some() { None } else { edit.selection() };
    let composing = edit.preedit().map(|(pre, _)| (page.line_of(edit.caret()), pre.len()));
    let mut down = first_top;
    for i in first..past {
        let buffer = page.shape(i, fonts, &look, edit);
        let (a, b) = page.span(i, edit.text());
        let marks = selection.is_some_and(|(s, e)| s <= b && e > a) || composing.is_some_and(|(l, _)| l == i);
        if marks {
            let bounds = rows(&buffer);
            for (r, run) in buffer.layout_runs().enumerate() {
                let y = row_y(down + r as f64 * f64::from(line));
                let height = row_y(down + (r + 1) as f64 * f64::from(line)) - y;
                let (ra, rb) = bounds[r];
                if let Some((s, e)) = selection {
                    let (from, to) = (s.max(a) - a, e.min(b) - a);
                    let (from, to) = (from.max(ra), to.min(rb));
                    let mut marked = stretches(&run, from, to);
                    // The newline taken too shows past the line's end.
                    if r + 1 == bounds.len() && e > b && s <= b {
                        let end = caret_in(&run, rb);
                        let more = look.size * 0.35;
                        let (x0, x1) = if run.rtl { (end - more, end) } else { (end, end + more) };
                        match marked.iter_mut().find(|m| m.0 <= x1 + 0.5 && m.1 >= x0 - 0.5) {
                            Some(m) => *m = (m.0.min(x0), m.1.max(x1)),
                            None => marked.push((x0, x1)),
                        }
                    }
                    for (x0, x1) in marked {
                        let rect = flat([px(across + x0), y], [px(across + x1) - px(across + x0), height], 2.0 * scale, fade(selected), out);
                        out.list.push_rect(rect);
                    }
                }
                if let Some((l, len)) = composing
                    && l == i
                {
                    let at = edit.caret() - a;
                    let (from, to) = (at.max(ra), (at + len).min(rb));
                    for (x0, x1) in stretches(&run, from, to) {
                        let rect = flat([px(across + x0), y + height - hair], [px(across + x1) - px(across + x0), hair], 0.0, fade(colour), out);
                        out.list.push_rect(rect);
                    }
                }
            }
        }
        let count = page.lines[i].rows;
        if b > a || composing.is_some_and(|(l, _)| l == i) {
            // A line with a taller face in it (an emoji) keeps the page's
            // baseline.
            let line_y = buffer.layout_runs().next().map_or(0.0, |r| r.line_y);
            let y = row_y(down) + ((baseline + shift) * scale).round() - (line_y * scale).round();
            let width = if wraps && reads_left(&buffer) { room[0] } else { page.lines[i].width };
            let size = [width * scale, count as f32 * line * scale];
            out.list.push_text(Text { buffer, origin: [px(across), y], scale, color: fade(colour), clip: out.clip }, size);
        }
        down += f64::from(count) * f64::from(line);
    }
    let caret_down = (page.rows_before(spot.line) + spot.row as f64) * f64::from(line);
    let caret_y = row_y(caret_down);
    if focused {
        let rect = flat([px(across + spot.x), caret_y], [hair, row_y(caret_down + f64::from(line)) - caret_y], 0.0, fade(caret_colour), out);
        out.list.push_rect(rect);
    }
    out.clip = saved;
    (n.scroll_x, n.scroll_y) = (scroll[0] as f32, scroll[1] as f32);
    n.caret_rect = Some([across + spot.x, caret_y / scale, 1.0, line]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, NodeId, Prop, Role, Scene, Value};

    const SIZE: f32 = 15.0;
    const LINE: f32 = 18.0;

    fn page(props: &[(Prop, Value)]) -> (Scene, NodeId) {
        let mut scene = Scene::new(Arc::new(std::sync::Mutex::new(ct::FontSystem::new())));
        let node = scene.create(Kind::Field, Role::None);
        scene.append(scene.root(), node);
        let base = [
            (Prop::Multiline, Value::Bool(true)),
            (Prop::FontSize, Value::Number(SIZE)),
            (Prop::Color, Value::Color([1.0; 4])),
            (Prop::Focused, Value::Bool(true)),
        ];
        for (p, v) in base.iter().chain(props) {
            scene.set(node, *p, v.clone(), None).unwrap();
        }
        scene.watch_field(node);
        frame(&mut scene);
        (scene, node)
    }

    fn frame(scene: &mut Scene) -> crate::DrawList {
        scene.layout(None, None);
        scene.draw_list(1.0)
    }

    fn key(scene: &mut Scene, node: NodeId, name: &str, ctrl: bool, shift: bool) {
        assert!(scene.field_key(node, name, None, ctrl, shift).unwrap().used, "{name}");
        frame(scene);
    }

    fn caret(scene: &Scene, node: NodeId) -> usize {
        scene.tree.get_node_context(node).unwrap().edit.as_ref().unwrap().caret()
    }

    fn selected(scene: &Scene, node: NodeId) -> String {
        scene.tree.get_node_context(node).unwrap().edit.as_ref().unwrap().selected().to_owned()
    }

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    fn sized(w: f32, h: f32, more: &[(Prop, Value)]) -> Vec<(Prop, Value)> {
        let mut v = vec![(Prop::Width, Value::Number(w)), (Prop::Height, Value::Number(h))];
        v.extend(more.iter().cloned());
        v
    }

    #[test]
    fn it_is_as_tall_as_its_lines_up_to_its_most() {
        let (mut scene, node) = page(&[(Prop::Width, Value::Number(200.0)), (Prop::Wrap, Value::Bool(true)), (Prop::MaxHeight, Value::Number(LINE * 4.0))]);
        let height = |scene: &Scene| scene.tree.layout(node).unwrap().size.height;
        assert_eq!(height(&scene), LINE, "empty, a line");
        for (t, rows) in [("a\nb", 2.0), ("a\nb\n", 3.0), ("word and word and word and word and word", 2.0), ("1\n2\n3\n4\n5\n6", 4.0)] {
            scene.set(node, Prop::Text, text(t), None).unwrap();
            frame(&mut scene);
            assert_eq!(height(&scene), rows * LINE, "{t:?}");
        }
        assert_eq!(scene.scroll_info(node).unwrap().room[1], 2.0 * LINE);
    }

    #[test]
    fn up_and_down_keep_to_their_column_across_a_short_line() {
        let (mut scene, node) = page(&sized(400.0, 200.0, &[(Prop::Text, text("abcdefgh\nxy\nabcdefgh"))]));
        for _ in 0..6 {
            key(&mut scene, node, "Right", false, false);
        }
        key(&mut scene, node, "Down", false, false);
        assert_eq!(caret(&scene, node), 11, "the end of xy");
        key(&mut scene, node, "Down", false, false);
        assert_eq!(caret(&scene, node), 18, "the sixth letter again");
        key(&mut scene, node, "Up", false, true);
        key(&mut scene, node, "Up", false, true);
        assert_eq!(selected(&scene, node), "gh\nxy\nabcdef");
        key(&mut scene, node, "Up", false, false);
        assert_eq!(caret(&scene, node), 0, "past the first line, its start");
        key(&mut scene, node, "End", true, false);
        key(&mut scene, node, "Home", false, false);
        assert_eq!(caret(&scene, node), 12);
    }

    #[test]
    fn a_wrapped_line_is_walked_by_its_rows() {
        let words = "one two three four five six seven eight nine ten";
        let (mut scene, node) = page(&sized(120.0, 200.0, &[(Prop::Wrap, Value::Bool(true)), (Prop::Text, text(words))]));
        key(&mut scene, node, "End", false, false);
        let end = caret(&scene, node);
        assert!(end > 0 && end < words.len() && words.as_bytes()[end - 1] == b' ', "{end}");
        let y = scene.field_caret_rect(node).unwrap()[1];
        assert_eq!(y, 0.0, "at the end of its row, not the start of the next");
        key(&mut scene, node, "Home", false, false);
        assert_eq!(caret(&scene, node), 0);
        let mut rows = 1;
        loop {
            let was = caret(&scene, node);
            key(&mut scene, node, "Down", false, false);
            if caret(&scene, node) == words.len() {
                break;
            }
            assert!(caret(&scene, node) > was);
            assert_eq!(scene.field_caret_rect(node).unwrap()[1], rows as f32 * LINE);
            rows += 1;
        }
        assert!(rows >= 3, "{rows}");
    }

    #[test]
    fn a_long_text_shapes_what_it_shows() {
        let long: String = (0..100_000).map(|i| format!("line number {i}\n")).collect();
        for wrap in [false, true] {
            let (mut scene, node) = page(&sized(300.0, 360.0, &[(Prop::Wrap, Value::Bool(wrap)), (Prop::Text, text(&long))]));
            let list = frame(&mut scene);
            assert_eq!(list.texts.len(), 20, "the lines in view");
            key(&mut scene, node, "End", true, false);
            let info = scene.scroll_info(node).unwrap();
            let n = scene.tree.get_node_context(node).unwrap();
            assert_eq!(n.scroll_y, info.room[1], "wrap {wrap}: at its end");
            assert!(n.page.as_ref().unwrap().shaped < 300);
            for name in ["Page_Up", "Up", "Page_Down"] {
                key(&mut scene, node, name, false, false);
            }
            scene.field_insert(node, "x\ny");
            let list = frame(&mut scene);
            assert!(list.texts.len() <= 21);
            let n = scene.tree.get_node_context(node).unwrap();
            assert!(n.page.as_ref().unwrap().shaped < 300, "{}", n.page.as_ref().unwrap().shaped);
        }
    }

    #[test]
    fn a_line_learned_to_be_taller_above_leaves_the_view_where_it_is() {
        let long = "word ".repeat(120);
        let body: String = (0..300).map(|i| format!("{i} {long}\n")).collect();
        let (mut scene, node) = page(&sized(300.0, 200.0, &[(Prop::Wrap, Value::Bool(true)), (Prop::Text, text(&body))]));
        key(&mut scene, node, "End", true, false);
        // Up a little at a time, as a touchpad does: what was in view moves
        // by as much, whatever is found above.
        let mut before: Option<Vec<(usize, f32)>> = None;
        for step in 0..400 {
            let list = frame(&mut scene);
            let now: Vec<(usize, f32)> = list.texts.iter().map(|t| (Arc::as_ptr(&t.buffer) as usize, t.origin[1])).collect();
            if let Some(before) = &before {
                let mut met = 0;
                for (b, y) in before {
                    if let Some((_, to)) = now.iter().find(|(n, _)| n == b) {
                        assert!((to - y - 37.0).abs() <= 1.0, "step {step}: moved by {}", to - y);
                        met += 1;
                    }
                }
                assert!(met > 0, "step {step}");
            }
            before = Some(now);
            let y = scene.tree.get_node_context(node).unwrap().scroll_y;
            scene.set(node, Prop::ScrollY, Value::Number(y - 37.0), None).unwrap();
        }
        assert!(scene.scroll_info(node).unwrap().shifted != 0.0, "there was something to learn");
    }

    #[test]
    fn presses_and_drags_reach_across_lines() {
        let body: String = (0..50).map(|i| format!("row {i}\n")).collect();
        let (mut scene, node) = page(&sized(200.0, 10.0 * LINE, &[(Prop::Text, text(&body))]));
        scene.field_press(node, 0.0, 2.5 * LINE, false);
        scene.field_drag(node, 500.0, 4.5 * LINE);
        assert_eq!(selected(&scene, node), "row 2\nrow 3\nrow 4");
        // Held below the edge, the text comes along by itself, to its end.
        scene.field_drag(node, 0.0, 14.0 * LINE);
        let start = std::time::Instant::now();
        let mut frames = 0;
        while scene.advance(start + std::time::Duration::from_millis(16 * frames), 1.0).moving {
            frame(&mut scene);
            frames += 1;
            assert!(frames < 2000, "never came to the end");
        }
        assert!(frames > 5, "{frames}");
        assert!(selected(&scene, node).ends_with("row 49\n"), "{:?}", selected(&scene, node));
        scene.field_let_go();
        scene.field_drag(node, 0.0, 0.0);
        assert!(!scene.advance(start + std::time::Duration::from_secs(60), 1.0).moving);
    }

    #[test]
    fn what_is_asked_to_be_selected_comes_into_view_and_is_told() {
        let body: String = (0..500).map(|i| format!("è row {i}\n")).collect();
        let (mut scene, node) = page(&sized(200.0, 10.0 * LINE, &[(Prop::Text, text(&body))]));
        let news = scene.take_field_news();
        assert_eq!(news[0].1.caret, Some(crate::Caret { from: 1, to: 0, line: 1, column: 1 }));
        assert_eq!(news[0].1.scroll.unwrap()[3], 491.0 * LINE);
        assert!(scene.take_field_news().is_empty());
        let at = body.find("row 300").unwrap();
        scene.set(node, Prop::Selection, Value::Numbers(vec![at as f32 + 1.0, at as f32 + 7.0]), None).unwrap();
        frame(&mut scene);
        assert_eq!(selected(&scene, node), "row 300");
        let news = scene.take_field_news();
        assert_eq!(news[0].1.caret, Some(crate::Caret { from: at + 1, to: at + 7, line: 301, column: 10 }));
        let y = news[0].1.scroll.unwrap()[1];
        assert!(y <= 300.0 * LINE && 301.0 * LINE <= y + 10.0 * LINE, "{y}");
    }

    #[test]
    fn composing_moves_no_line_but_the_caret_s() {
        let (mut scene, node) = page(&sized(300.0, 200.0, &[(Prop::Text, text("ab\ncd\nef"))]));
        key(&mut scene, node, "Down", false, false);
        key(&mut scene, node, "Right", false, false);
        let before = frame(&mut scene);
        scene.field_preedit(node, Some(("にほ".into(), Some(3))));
        let list = frame(&mut scene);
        let said = |l: &crate::DrawList| l.texts.iter().map(|t| t.buffer.lines[0].text().to_owned()).collect::<Vec<_>>();
        assert_eq!(said(&list), ["ab", "cにほd", "ef"]);
        assert!(Arc::ptr_eq(&list.texts[0].buffer, &before.texts[0].buffer) && Arc::ptr_eq(&list.texts[2].buffer, &before.texts[2].buffer));
        scene.field_preedit(node, None);
        assert_eq!(said(&frame(&mut scene)), ["ab", "cd", "ef"]);
        scene.field_insert(node, "日本");
        assert_eq!(said(&frame(&mut scene)), ["ab", "c日本d", "ef"]);
    }

    /// Whatever is done to it, a page's lines are those of its text, each
    /// drawn as it would be in a page laid anew, and as cosmic-text lays the
    /// whole text at once.
    #[test]
    fn a_page_is_what_laying_its_text_anew_would_be() {
        let mut seed = 11u64;
        let mut dice = move |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let (mut scene, node) = page(&sized(160.0, 120.0, &[(Prop::Wrap, Value::Bool(true))]));
        let bits = ["a", "word ", "\n", "\r\n", "é", "a longer stretch of words ", "\t", "\n\n", "日本"];
        for round in 0..1200 {
            match dice(12) {
                0..=3 => _ = scene.field_insert(node, bits[dice(bits.len())]),
                4 => _ = scene.field_key(node, "BackSpace", None, dice(2) == 0, false),
                5 => _ = scene.field_key(node, ["Up", "Down", "Page_Up", "Page_Down"][dice(4)], None, false, dice(3) == 0),
                6 => _ = scene.field_key(node, ["Home", "End", "Left", "Right"][dice(4)], None, dice(2) == 0, dice(3) == 0),
                7 => _ = scene.field_key(node, "z", None, true, dice(2) == 0),
                8 => scene.field_press(node, dice(200) as f32 - 20.0, dice(160) as f32 - 20.0, dice(3) == 0),
                9 => scene.set(node, Prop::Width, Value::Number([160.0, 90.0][dice(2)]), None).unwrap(),
                10 => scene.set(node, Prop::ScrollY, Value::Number(dice(400) as f32), None).unwrap(),
                _ => {
                    let mut t = scene.field_text(node).unwrap();
                    let mut at = dice(t.len() + 1);
                    while !t.is_char_boundary(at) {
                        at -= 1;
                    }
                    t.insert_str(at, bits[dice(bits.len())]);
                    scene.set(node, Prop::Text, Value::Text(t), None).unwrap();
                }
            }
            if dice(3) != 0 {
                continue;
            }
            frame(&mut scene);
            let t = scene.field_text(node).unwrap();
            let fonts = scene.fonts.clone();
            let mut fonts = fonts.lock().unwrap();
            let (page, edit, look) = parts(scene.tree.get_node_context_mut(node).unwrap()).unwrap();
            let starts: Vec<usize> = std::iter::once(0).chain(t.match_indices('\n').map(|(i, _)| i + 1)).collect();
            assert_eq!(page.lines.iter().map(|l| l.start).collect::<Vec<_>>(), starts, "round {round}");
            assert_eq!(page.lines.iter().filter(|l| l.buffer.is_some()).count(), page.shaped);
            let rows = page.rows(f64::INFINITY, &mut fonts, &look, edit);
            let whole = {
                let mut b = ct::Buffer::new_empty(ct::Metrics::new(SIZE, LINE));
                b.set_wrap(ct::Wrap::WordOrGlyph);
                b.set_size(Some(page.width), None);
                b.set_text(&t.replace("\r\n", "\n"), &look.style.attrs(fonts.db()), ct::Shaping::Advanced, None);
                // A text that ends in a newline has a line after it, which
                // cosmic-text leaves out.
                b.shape_until_scroll(&mut fonts, false);
                b.layout_runs().count() + usize::from(b.lines.len() < starts.len())
            };
            assert_eq!(rows as usize, whole, "round {round}: {t:?}");
            // Every place in it is found again by its spot.
            for i in 0..page.lines.len() {
                let (a, b) = page.span(i, &t);
                for at in (a..=b).filter(|i| edit.boundary(*i) == *i) {
                    let s = page.spot(at, false, &mut fonts, &look, edit);
                    let y = (page.rows_before(s.line) + s.row as f64 + 0.5) * f64::from(LINE);
                    let (back, _) = page.hit(s.x, y, &mut fonts, &look, edit);
                    let again = page.spot(back, false, &mut fonts, &look, edit);
                    // A space that hangs past the edge has its caret at the edge.
                    assert!(back == at || (again.x - s.x).abs() < if s.x >= page.width - 1.0 { 5.0 } else { 0.01 }, "round {round}: {at} {s:?} came back {back} {again:?} in {t:?}");
                }
            }
        }
    }

    const HEBREW: &str = "שלום עולם";
    const ARABIC: &str = "السلام عليكم";

    /// A line's shape, `width` wide if it has one.
    fn line(text: &str, width: Option<f32>) -> ct::Buffer {
        let mut fonts = ct::FontSystem::new();
        let mut b = ct::Buffer::new_empty(ct::Metrics::new(SIZE, LINE));
        b.set_size(width, None);
        b.set_text(text, &ct::Attrs::new(), ct::Shaping::Advanced, None);
        b.shape_until_scroll(&mut fonts, false);
        b
    }

    fn letters(text: &str) -> Vec<usize> {
        text.grapheme_indices(true).map(|(i, _)| i).chain([text.len()]).collect()
    }

    #[test]
    fn a_line_read_from_the_right_is_walked_from_its_right() {
        // The last has marks over its letters, drawn as glyphs of their own.
        for text in [HEBREW, ARABIC, "שָׁלוֹם", "مَرْحَبًا"] {
            let b = line(text, None);
            assert!(reads_left(&b), "{text}");
            let run = b.layout_runs().next().unwrap();
            let at: Vec<f32> = letters(text).iter().map(|i| caret_in(&run, *i)).collect();
            assert!((at[0] - run.line_w).abs() < 0.5, "{text} starts at the right: {at:?}");
            assert!(at.last().unwrap().abs() < 0.5, "{text} ends at the left: {at:?}");
            assert!(at.windows(2).all(|w| w[1] < w[0]), "{text}: {at:?}");
            for (i, x) in letters(text).into_iter().zip(at) {
                assert_eq!(byte_near(&run, x), i, "{text} at {x}");
            }
            assert_eq!(byte_near(&run, -50.0), text.len());
            assert_eq!(byte_near(&run, run.line_w + 50.0), 0);
        }
    }

    #[test]
    fn a_selection_both_ways_is_marked_where_it_is_drawn() {
        let text = "abc שלום def";
        let b = line(text, None);
        let run = b.layout_runs().next().unwrap();
        let whole = stretches(&run, 0, text.len());
        assert_eq!(whole.len(), 1, "{whole:?}");
        assert!((whole[0].1 - run.line_w).abs() < 0.5);
        // "c", the space and the first Hebrew letter, which is drawn at the
        // right end of its word: two pieces, with the rest of it between.
        let some = stretches(&run, 2, 6);
        assert_eq!(some.len(), 2, "{some:?}");
        assert!(some[0].1 + 5.0 < some[1].0, "{some:?}");
        // No more is marked than what is selected.
        let wide: f32 = some.iter().map(|s| s.1 - s.0).sum();
        let of: f32 = run.glyphs.iter().filter(|g| g.start >= 2 && g.end <= 6).map(|g| g.w).sum();
        assert!((wide - of).abs() < 0.5, "{wide} for {of}");
        assert!(stretches(&run, 3, 3).is_empty());
        // All one way, it is one piece from caret to caret.
        for text in [HEBREW, ARABIC] {
            let b = line(text, Some(300.0));
            let run = b.layout_runs().next().unwrap();
            for (from, to) in [(0, text.len()), (2, 8), (0, 4)] {
                let some = stretches(&run, from, to);
                assert_eq!(some.len(), 1, "{text} {from}..{to}: {some:?}");
                let ends = (caret_in(&run, to), caret_in(&run, from));
                assert!((some[0].0 - ends.0).abs() < 0.5 && (some[0].1 - ends.1).abs() < 0.5, "{some:?} for {ends:?}");
            }
        }
        // The ends of the line are its ends, whatever is drawn there.
        for text in ["abc שלום", "שלום abc"] {
            let b = line(text, None);
            let run = b.layout_runs().next().unwrap();
            let ends = if run.rtl { [text.len(), 0] } else { [0, text.len()] };
            assert_eq!([byte_near(&run, -9.0), byte_near(&run, run.line_w + 9.0)], ends, "{text}");
        }
    }

    #[test]
    fn left_goes_left_whichever_way_the_line_is_read() {
        for lines in [false, true] {
            let mut scene = Scene::new(Arc::new(std::sync::Mutex::new(ct::FontSystem::new())));
            let node = scene.create(Kind::Field, Role::None);
            scene.append(scene.root(), node);
            for (p, v) in [
                (Prop::Multiline, Value::Bool(lines)),
                (Prop::Wrap, Value::Bool(lines)),
                (Prop::FontSize, Value::Number(SIZE)),
                (Prop::Width, Value::Number(300.0)),
                (Prop::Focused, Value::Bool(true)),
                (Prop::Text, Value::Text(HEBREW.into())),
            ] {
                scene.set(node, p, v, None).unwrap();
            }
            let caret = |scene: &mut Scene, key: &str| {
                scene.field_key(node, key, None, false, false);
                frame(scene);
                scene.tree.get_node_context(node).unwrap().caret_rect.unwrap()[0]
            };
            let start = caret(&mut scene, "Home");
            assert!((298.0..=300.0).contains(&start), "it starts at the field's right side: {start}");
            let left = caret(&mut scene, "Left");
            assert!(left < start, "{left} from {start}");
            assert_eq!(caret(&mut scene, "Right"), start);
            let end = caret(&mut scene, "End");
            assert!(end < left && end > 150.0, "{end}");
            // A press where the caret stood puts it there again.
            scene.field_press(node, left, 5.0, false);
            assert_eq!(scene.tree.get_node_context(node).unwrap().edit.as_ref().unwrap().caret(), 2);
        }
    }

    #[test]
    fn a_label_read_from_the_right_stays_in_its_box() {
        let mut fonts = ct::FontSystem::new();
        for (text, max, wrap) in [(HEBREW, None, false), (HEBREW, Some(400.0), false), (ARABIC, Some(60.0), true), (ARABIC, Some(50.0), false)] {
            let mut n = Node::new(Kind::Text, Role::None);
            (n.text, n.font_size, n.max_width, n.wrap) = (text.into(), SIZE, max, wrap);
            let b = crate::shape(&mut fonts, &mut n);
            let rows = b.layout_runs().count();
            let own = b.layout_runs().map(|r| r.line_w).fold(0.0, f32::max).ceil();
            // As wide as itself, and in a box with room to spare.
            for room in [own, own + 80.0] {
                let (b, across) = crate::to_the_right(&mut fonts, &mut n, room);
                assert_eq!(b.layout_runs().count(), rows, "{text} breaks where it did");
                let edges = |r: &ct::LayoutRun<'_>| {
                    let left = r.glyphs.iter().map(|g| g.x).fold(f32::MAX, f32::min);
                    (left + across, r.glyphs.iter().map(|g| g.x + g.w).fold(f32::MIN, f32::max) + across)
                };
                for r in b.layout_runs() {
                    let (left, right) = edges(&r);
                    assert!(left > -1.0 && (right - room).abs() < 1.0, "{text} {max:?} in {room}: {left}..{right}");
                }
            }
        }
    }
}
