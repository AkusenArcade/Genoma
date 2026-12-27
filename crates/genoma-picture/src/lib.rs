//! Pictures from files: PNG, JPEG, WebP, GIF, TIFF, BMP (the `image`
//! crate), JPEG XL (jxl-oxide), HEIC and AVIF (libheif), and cameras' raw
//! files (`raw`). Each comes upright,
//! as its file says it is to be seen (EXIF orientation, HEIF's own turns),
//! and in sRGB, its embedded colour profile undone, as 8-bit RGBA rows.
//!
//! What `g.image`, `g.picture` and the thumbnail service read. Decoding is
//! in this process: a picture shown is one the user chose, or one a
//! thumbnailer's sandbox reads (`genoma thumbnail`).

mod raw;

use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

use image::{DynamicImage, ImageDecoder, RgbaImage, metadata::Orientation};

/// What a file is, by its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// One the `image` crate reads.
    Image(image::ImageFormat),
    JpegXl,
    /// HEIC or AVIF: both are HEIF, read by libheif.
    Heif,
    /// A camera's raw file.
    Raw,
    Svg,
}

/// The kind of the file at `path`, or None when it is no picture read here.
pub fn kind(path: &Path) -> Option<Kind> {
    let mut head = [0u8; 64];
    let n = File::open(path).and_then(|mut f| read_up_to(&mut f, &mut head)).ok()?;
    kind_of(&head[..n], path)
}

fn read_up_to(f: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

fn kind_of(head: &[u8], path: &Path) -> Option<Kind> {
    if raw::is_raw(head, path) {
        return Some(Kind::Raw);
    }
    if head.starts_with(&[0xFF, 0x0A]) || head.starts_with(&[0, 0, 0, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A]) {
        return Some(Kind::JpegXl);
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        // The major brand, then the compatible ones, to the box's end.
        let size = (u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize).clamp(16, head.len());
        let brands = std::iter::once(&head[8..12]).chain(head[16..size].chunks_exact(4));
        for brand in brands {
            if matches!(brand, b"avif" | b"avis" | b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1") {
                return Some(Kind::Heif);
            }
        }
    }
    if let Ok(format) = image::guess_format(head) {
        return Some(Kind::Image(format));
    }
    let svg = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz"));
    svg.then_some(Kind::Svg)
}

/// The most a picture may take to decode: a 16384 square, RGBA.
const MOST_BYTES: u64 = 1 << 30;

/// The longest side an SVG is drawn at when `most` does not say: sharp for
/// a zoom of several times on a large screen.
const SVG_SIDE: u32 = 4096;

/// The picture at `path`, upright and in sRGB. `most`, when given, is the
/// longest side it is brought down to (never up). An SVG is drawn with its
/// longest side `most` (4096 without it).
pub fn read(path: &Path, most: Option<u32>) -> Result<RgbaImage, String> {
    open(path, most).map(DynamicImage::into_rgba8)
}

/// As `read`, in the layout it was decoded in where its colours allow
/// (a photograph's three channels are not widened to four at full size).
pub fn open(path: &Path, most: Option<u32>) -> Result<DynamicImage, String> {
    match kind(path) {
        Some(Kind::Image(format)) => {
            let mut reader = image::ImageReader::new(BufReader::new(File::open(path).map_err(|e| e.to_string())?));
            reader.set_format(format);
            let mut limits = image::Limits::default();
            limits.max_alloc = Some(MOST_BYTES);
            reader.limits(limits);
            from_decoder(reader.into_decoder().map_err(|e| e.to_string())?, true, most)
        }
        Some(Kind::JpegXl) => {
            let decoder = jxl_oxide::integration::JxlDecoder::new(BufReader::new(File::open(path).map_err(|e| e.to_string())?)).map_err(|e| e.to_string())?;
            // Turned already as its own header says; its EXIF is not asked.
            from_decoder(decoder, false, most)
        }
        Some(Kind::Heif) => heif(path, most),
        Some(Kind::Raw) => raw::open(path, most),
        Some(Kind::Svg) => svg(path, most.unwrap_or(SVG_SIDE).min(SVG_SIDE)).map(DynamicImage::ImageRgba8),
        None => Err("not a picture".into()),
    }
}

/// The size `path` is seen at, upright, read from its header only.
pub fn size(path: &Path) -> Option<(u32, u32)> {
    let (w, h, turned) = match kind(path)? {
        Kind::Image(format) => {
            let mut reader = image::ImageReader::new(BufReader::new(File::open(path).ok()?));
            reader.set_format(format);
            let mut decoder = reader.into_decoder().ok()?;
            let (w, h) = decoder.dimensions();
            (w, h, decoder.orientation().map(turns_sideways).unwrap_or(false))
        }
        Kind::JpegXl => {
            let decoder = jxl_oxide::integration::JxlDecoder::new(BufReader::new(File::open(path).ok()?)).ok()?;
            let (w, h) = decoder.dimensions();
            (w, h, false)
        }
        Kind::Heif => {
            let context = libheif_rs::HeifContext::read_from_file(path.to_str()?).ok()?;
            let handle = context.primary_image_handle().ok()?;
            (handle.width(), handle.height(), false)
        }
        Kind::Raw => return raw::size(path),
        Kind::Svg => {
            let size = svg_tree(path).ok()?.size();
            (size.width().ceil() as u32, size.height().ceil() as u32, false)
        }
    };
    Some(if turned { (h, w) } else { (w, h) })
}

fn svg_tree(path: &Path) -> Result<resvg::usvg::Tree, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let options = resvg::usvg::Options { resources_dir: path.parent().map(Path::to_path_buf), ..Default::default() };
    resvg::usvg::Tree::from_data(&data, &options).map_err(|e| e.to_string())
}

/// An SVG drawn with its longest side `side`, as straight RGBA.
fn svg(path: &Path, side: u32) -> Result<RgbaImage, String> {
    use resvg::tiny_skia;
    let tree = svg_tree(path)?;
    let size = tree.size();
    let scale = side as f32 / size.width().max(size.height()).max(1.0);
    let (w, h) = (((size.width() * scale).ceil() as u32).max(1), ((size.height() * scale).ceil() as u32).max(1));
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or("an SVG of no size")?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    let mut raw = pixmap.take();
    // tiny-skia's pixels are premultiplied; these are straight.
    for px in raw.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    RgbaImage::from_raw(w, h, raw).ok_or_else(|| "an SVG of the wrong size".into())
}

/// Whether the file at `path` is an animation (a GIF, WebP or PNG of more
/// than one frame): `read` gives its first frame only.
pub fn animated(path: &Path) -> bool {
    use image::AnimationDecoder;
    let open = || File::open(path).ok().map(BufReader::new);
    match kind(path) {
        Some(Kind::Image(image::ImageFormat::Gif)) => open()
            .and_then(|f| image::codecs::gif::GifDecoder::new(f).ok())
            .is_some_and(|d| d.into_frames().take(2).count() > 1),
        Some(Kind::Image(image::ImageFormat::WebP)) => open().and_then(|f| image::codecs::webp::WebPDecoder::new(f).ok()).is_some_and(|d| d.has_animation()),
        Some(Kind::Image(image::ImageFormat::Png)) => open()
            .and_then(|f| image::codecs::png::PngDecoder::new(f).ok())
            .is_some_and(|d| d.is_apng().unwrap_or(false)),
        _ => false,
    }
}

fn turns_sideways(o: Orientation) -> bool {
    matches!(o, Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH)
}

fn from_decoder(mut decoder: impl ImageDecoder, orient: bool, most: Option<u32>) -> Result<DynamicImage, String> {
    let orientation = if orient { decoder.orientation().unwrap_or(Orientation::NoTransforms) } else { Orientation::NoTransforms };
    let profile = decoder.icc_profile().ok().flatten();
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    picture = smaller(picture, most);
    picture.apply_orientation(orientation);
    Ok(match profile {
        Some(profile) => in_srgb(picture, &profile),
        None => picture,
    })
}

/// `picture` in sRGB: three channels or four kept, anything else made four.
fn in_srgb(picture: DynamicImage, profile: &[u8]) -> DynamicImage {
    match picture {
        DynamicImage::ImageRgb8(mut rgb) => {
            to_srgb(rgb.as_mut(), profile, moxcms::Layout::Rgb);
            DynamicImage::ImageRgb8(rgb)
        }
        other => {
            let mut rgba = other.into_rgba8();
            to_srgb(rgba.as_mut(), profile, moxcms::Layout::Rgba);
            DynamicImage::ImageRgba8(rgba)
        }
    }
}

/// Brought down so its longest side is `most` at most.
fn smaller(picture: DynamicImage, most: Option<u32>) -> DynamicImage {
    match most {
        Some(most) if picture.width().max(picture.height()) > most => {
            let k = most as f64 / picture.width().max(picture.height()) as f64;
            let w = ((picture.width() as f64 * k).round() as u32).max(1);
            let h = ((picture.height() as f64 * k).round() as u32).max(1);
            picture.resize_exact(w, h, image::imageops::FilterType::Triangle)
        }
        _ => picture,
    }
}

fn heif(path: &Path, most: Option<u32>) -> Result<DynamicImage, String> {
    use libheif_rs::{ColorSpace, HeifContext, LibHeif, RgbChroma};
    let name = path.to_str().ok_or("a name that is not UTF-8")?;
    let context = HeifContext::read_from_file(name).map_err(|e| e.to_string())?;
    let handle = context.primary_image_handle().map_err(|e| e.to_string())?;
    let profile = handle.color_profile_raw().map(|p| p.data);
    // libheif turns and mirrors it as the file says (irot, imir).
    let decoded = LibHeif::new().decode(&handle, ColorSpace::Rgb(RgbChroma::Rgba), None).map_err(|e| e.to_string())?;
    let planes = decoded.planes();
    let plane = planes.interleaved.ok_or("no interleaved plane")?;
    let (w, h) = (plane.width, plane.height);
    let row = w as usize * 4;
    let mut data = Vec::with_capacity(row * h as usize);
    for y in 0..h as usize {
        data.extend_from_slice(plane.data.get(y * plane.stride..y * plane.stride + row).ok_or("a short plane")?);
    }
    let picture = RgbaImage::from_raw(w, h, data).ok_or("a plane of the wrong size")?;
    let picture = smaller(DynamicImage::ImageRgba8(picture), most);
    Ok(match profile {
        Some(profile) => in_srgb(picture, &profile),
        None => picture,
    })
}

/// The pixels, in the colours `profile` gives them, turned to sRGB in
/// place. A profile that cannot be read leaves them as they are; one that is
/// sRGB already is not applied.
fn to_srgb(pixels: &mut [u8], profile: &[u8], layout: moxcms::Layout) {
    use moxcms::{ColorProfile, DataColorSpace, TransformOptions};
    let Ok(from) = ColorProfile::new_from_slice(profile) else {
        log::debug!("a colour profile that could not be read: left as it is");
        return;
    };
    if from.color_space != DataColorSpace::Rgb || is_srgb(&from) {
        return;
    }
    let to = ColorProfile::new_srgb();
    let Ok(transform) = from.create_transform_8bit(layout, &to, layout, TransformOptions::default()) else {
        log::debug!("a colour profile with no way to sRGB: left as it is");
        return;
    };
    let source = pixels.to_vec();
    if let Err(e) = transform.transform(&source, pixels) {
        log::debug!("colour profile: {e:?}");
    }
}

/// Whether a profile is sRGB, or near enough that converting would change
/// nothing seen: its primaries and white the same to a few thousandths
/// (profiles round them differently). Its curves are taken to be sRGB's.
fn is_srgb(p: &moxcms::ColorProfile) -> bool {
    let s = moxcms::ColorProfile::new_srgb();
    let near = |a: moxcms::Xyzd, b: moxcms::Xyzd| (a.x - b.x).abs() < 0.003 && (a.y - b.y).abs() < 0.003 && (a.z - b.z).abs() < 0.003;
    near(p.red_colorant, s.red_colorant) && near(p.green_colorant, s.green_colorant) && near(p.blue_colorant, s.blue_colorant)
}

/// What a photograph's EXIF says of how it was taken: each field when the
/// file has it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taken {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    /// Seconds.
    pub exposure: Option<f64>,
    /// The f-number.
    pub aperture: Option<f64>,
    pub iso: Option<u32>,
    /// Millimetres.
    pub focal: Option<f64>,
    /// As the camera wrote it, "2026:08:08 13:25:27", with its offset when
    /// there is one ("+02:00").
    pub when: Option<String>,
    /// Degrees, north and east positive.
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
}

/// The EXIF of the picture at `path` (JPEG, TIFF, HEIF, AVIF, PNG, WebP, raw),
/// or None when it has none.
pub fn taken(path: &Path) -> Option<Taken> {
    use exif::{In, Tag, Value};
    if kind(path) == Some(Kind::Raw) {
        return raw::taken(path);
    }
    let exif = exif::Reader::new().read_from_container(&mut BufReader::new(File::open(path).ok()?)).ok()?;
    let field = |tag: Tag| exif.get_field(tag, In::PRIMARY);
    let text = |tag: Tag| -> Option<String> {
        match &field(tag)?.value {
            Value::Ascii(parts) => {
                let t = parts.iter().map(|p| String::from_utf8_lossy(p).trim().to_owned()).collect::<Vec<_>>().join(" ");
                (!t.is_empty()).then_some(t)
            }
            _ => None,
        }
    };
    let number = |tag: Tag| -> Option<f64> {
        match &field(tag)?.value {
            Value::Rational(r) => r.first().filter(|r| r.denom != 0).map(|r| r.to_f64()),
            Value::SRational(r) => r.first().filter(|r| r.denom != 0).map(|r| r.to_f64()),
            Value::Short(v) => v.first().map(|v| *v as f64),
            Value::Long(v) => v.first().map(|v| *v as f64),
            _ => None,
        }
    };
    let degrees = |tag: Tag, reference: Tag, negative: &str| -> Option<f64> {
        let Value::Rational(dms) = &field(tag)?.value else { return None };
        if dms.len() < 3 || dms.iter().any(|r| r.denom == 0) {
            return None;
        }
        let d = dms[0].to_f64() + dms[1].to_f64() / 60.0 + dms[2].to_f64() / 3600.0;
        Some(if text(reference).is_some_and(|r| r.eq_ignore_ascii_case(negative)) { -d } else { d })
    };
    let when = text(Tag::DateTimeOriginal).or_else(|| text(Tag::DateTime)).map(|w| match text(Tag::OffsetTimeOriginal) {
        Some(offset) => format!("{w} {offset}"),
        None => w,
    });
    let taken = Taken {
        make: text(Tag::Make),
        model: text(Tag::Model),
        lens: text(Tag::LensModel),
        exposure: number(Tag::ExposureTime),
        aperture: number(Tag::FNumber),
        iso: number(Tag::PhotographicSensitivity).map(|v| v as u32),
        focal: number(Tag::FocalLength),
        when,
        latitude: degrees(Tag::GPSLatitude, Tag::GPSLatitudeRef, "S"),
        longitude: degrees(Tag::GPSLongitude, Tag::GPSLongitudeRef, "W"),
    };
    (taken != Taken::default()).then_some(taken)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("genoma-picture-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn kinds_are_known_by_their_first_bytes() {
        let p = Path::new("x");
        assert_eq!(kind_of(&[0xFF, 0x0A, 0, 0], p), Some(Kind::JpegXl));
        let mut heic = [0u8; 32];
        heic[..4].copy_from_slice(&24u32.to_be_bytes());
        heic[4..8].copy_from_slice(b"ftyp");
        heic[8..12].copy_from_slice(b"heic");
        assert_eq!(kind_of(&heic, p), Some(Kind::Heif));
        heic[8..12].copy_from_slice(b"isom");
        heic[16..20].copy_from_slice(b"avif");
        assert_eq!(kind_of(&heic, p), Some(Kind::Heif));
        heic[16..20].copy_from_slice(b"mp42");
        assert_ne!(kind_of(&heic, p), Some(Kind::Heif));
        assert_eq!(kind_of(b"\x89PNG\r\n\x1a\n", p), Some(Kind::Image(image::ImageFormat::Png)));
        assert_eq!(kind_of(b"<svg", Path::new("a.svg")), Some(Kind::Svg));
        assert_eq!(kind_of(b"hello", p), None);
    }

    #[test]
    fn a_picture_is_brought_down_not_up() {
        let dir = scratch("down");
        let file = dir.join("a.png");
        RgbaImage::from_pixel(400, 100, image::Rgba([10, 20, 30, 255])).save(&file).unwrap();
        let p = read(&file, Some(200)).unwrap();
        assert_eq!(p.dimensions(), (200, 50));
        let p = read(&file, Some(1000)).unwrap();
        assert_eq!(p.dimensions(), (400, 100));
        assert_eq!(size(&file), Some((400, 100)));
        let drawing = dir.join("a.svg");
        std::fs::write(&drawing, r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="red"/></svg>"#).unwrap();
        assert_eq!(size(&drawing), Some((40, 20)));
        assert_eq!(read(&drawing, Some(400)).unwrap().dimensions(), (400, 200));
        let _ = std::fs::remove_dir_all(dir);
    }
}
