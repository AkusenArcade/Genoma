//! PDF documents: opened (with a password where they ask one), their pages
//! drawn whole or in part at any size, and what a page says: its text with
//! where each character lies, its links, and the document's outline.
//!
//! Everything is measured in the page's points (1/72 of an inch) from the
//! top left corner of the page as it is seen: turned and cropped as the
//! file asks.
//!
//! What it does not do: write. Pages put in another order, turned or put
//! together with another file's are the work of a program made for it.

mod links;
pub mod text;

use std::sync::Arc;

use hayro::{
    RenderCache, RenderSettings,
    hayro_interpret::{Context, InterpreterCache, InterpreterSettings, interpret_page, util::TransformExt},
    hayro_syntax::{DecryptionError, LoadPdfError, Pdf, page::Page},
    kurbo::{Affine, Rect},
    render_into,
    vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit, color::palette::css::WHITE},
};

pub use links::{Entry, Link, Target};
pub use text::PageText;

/// Why a document does not open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// It asks for a password, or the one given is not its own.
    Locked,
    Broken(String),
}

/// What a document is, read as it opens.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    /// Each page's width and height.
    pub pages: Vec<[f32; 2]>,
    /// The title its author gave it.
    pub title: Option<String>,
    pub outline: Vec<Entry>,
}

/// A page, or a part of one, drawn on white paper.
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    /// BGRA rows, opaque, tight.
    pub data: Vec<u8>,
}

/// The longest side a drawing may have, pixels.
pub const LARGEST: u32 = 8192;

pub struct Document {
    pdf: Pdf,
}

impl Document {
    /// `data`: the file, whole.
    pub fn open(data: Arc<Vec<u8>>, password: &str) -> Result<Document, Fault> {
        match Pdf::new_with_password(data, password) {
            Ok(pdf) if pdf.pages().is_empty() => Err(Fault::Broken("a PDF without pages".into())),
            Ok(pdf) => Ok(Document { pdf }),
            Err(LoadPdfError::Decryption(DecryptionError::PasswordProtected)) => Err(Fault::Locked),
            Err(LoadPdfError::Decryption(e)) => Err(Fault::Broken(e.to_string())),
            Err(LoadPdfError::Invalid) => Err(Fault::Broken("not a PDF, or a damaged one".into())),
        }
    }

    pub fn info(&self) -> Info {
        Info {
            pages: self.pdf.pages().iter().map(|p| p.render_dimensions().into()).collect(),
            title: self.pdf.metadata().title.as_deref().map(links::words).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()),
            outline: links::outline(&self.pdf),
        }
    }

    /// What draws its pages, one after the other: fonts and pictures met
    /// on one are kept for the next.
    pub fn pages(&self) -> Pages<'_> {
        Pages { pdf: &self.pdf, cache: RenderCache::new(), settings: InterpreterSettings::default() }
    }

    fn page(&self, page: usize) -> Option<&Page<'_>> {
        self.pdf.pages().get(page)
    }

    /// The text of a page, counted from 0, the invisible text laid over a
    /// scanned one included.
    pub fn text(&self, page: usize) -> PageText {
        let Some(p) = self.page(page) else { return PageText::default() };
        let cache = InterpreterCache::new();
        let (w, h) = p.render_dimensions();
        let sheet = Rect::new(0.0, 0.0, f64::from(w), f64::from(h));
        let mut context = Context::new(p.initial_transform(true).to_kurbo(), sheet, &cache, p.xref(), InterpreterSettings::default());
        let mut reader = text::Reader::new(sheet);
        interpret_page(p, &mut context, &mut reader);
        reader.done()
    }

    pub fn links(&self, page: usize) -> Vec<Link> {
        self.page(page).map(|p| links::links(&self.pdf, p)).unwrap_or_default()
    }
}

pub struct Pages<'a> {
    pdf: &'a Pdf,
    cache: RenderCache<'a>,
    settings: InterpreterSettings,
}

impl Pages<'_> {
    /// A page (from 0) drawn as if the whole of it were `width` pixels
    /// wide; `part` (x, y, width, height, fractions of the page) is what is
    /// drawn of it.
    pub fn draw(&self, page: usize, width: f32, part: [f32; 4]) -> Result<Bitmap, String> {
        let p = self.pdf.pages().get(page).ok_or_else(|| format!("no page {}", page + 1))?;
        let (pw, ph) = p.render_dimensions();
        if !(pw > 0.0 && ph > 0.0 && width.is_finite() && width > 0.0) {
            return Err(format!("page {} has no size", page + 1));
        }
        if !part.iter().all(|v| v.is_finite()) || part[2] <= 0.0 || part[3] <= 0.0 {
            return Err("no part of the page to draw".into());
        }
        let scale = f64::from(width / pw);
        // On whole pixels: parts side by side meet without a seam.
        let whole = [f64::from(width).round().max(1.0), (f64::from(ph) * scale).round().max(1.0)];
        let edge = |at: f32, side: usize| (f64::from(at) * whole[side]).round();
        let (x0, y0) = (edge(part[0], 0), edge(part[1], 1));
        let (w, h) = ((edge(part[0] + part[2], 0) - x0).max(1.0), (edge(part[1] + part[3], 1) - y0).max(1.0));
        let largest = f64::from(LARGEST);
        if w > largest || h > largest {
            return Err(format!("{w}x{h} pixels: a side goes up to {LARGEST}"));
        }
        let fit = Affine::scale_non_uniform(whole[0] / f64::from(pw), whole[1] / f64::from(ph));
        let place = Affine::translate((-x0, -y0)) * fit * p.initial_transform(true).to_kurbo();
        let mut context = RenderContext::new(w as u16, h as u16);
        render_into(p, &self.cache, &self.settings, &RenderSettings::default(), &mut context, place);
        context.flush();
        let mut drawn = Pixmap::new(context.width(), context.height());
        context.render_with(&mut drawn, &mut Resources::default(), RasterizerSettings { target_init: TargetInit::Clear(WHITE), ..Default::default() });
        let mut data = drawn.data_as_u8_slice().to_vec();
        for px in data.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        Ok(Bitmap { width: w as u32, height: h as u32, data })
    }
}
