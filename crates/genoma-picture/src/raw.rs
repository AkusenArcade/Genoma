//! Raw photographs, as cameras write them (ARW, CR2, CR3, NEF, RAF, ORF,
//! RW2, PEF, DNG and others), read by `rawler`: no library of the system's,
//! whose next version would keep every program on Genoma from starting.
//!
//! A raw file carries the camera's own rendering, a JPEG of any size. Where
//! that is large enough for what is asked, it is the picture. Where it is
//! not (Sony's is 1616 wide), the sensor's data is developed at full size
//! and given the tones of the camera's rendering, so the photograph looks
//! the same small and large.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::Mutex,
};

use image::{DynamicImage, RgbImage, metadata::Orientation};
use rawler::{
    RawImage,
    decoders::{Decoder, RawDecodeParams, RawMetadata},
    formats::tiff::Rational,
    imgop::develop::RawDevelop,
    rawsource::RawSource,
};

use crate::{Taken, smaller, turns_sideways};

/// The names raw files go by. Most begin as a TIFF does, so the first bytes
/// alone do not tell them from one.
const NAMES: [&str; 27] = [
    "3fr", "ari", "arw", "cr2", "cr3", "crw", "dcr", "dcs", "dng", "erf", "fff", "iiq", "kdc", "mef", "mos", "mrw", "nef", "nrw", "orf", "pef", "raf",
    "raw", "rw2", "rwl", "sr2", "srw", "x3f",
];

/// More than this many pixels are not developed: some 24 bytes are held for
/// each while it lasts. The camera's rendering is shown instead.
const MOST_PIXELS: usize = 160_000_000;

/// One at a time: the pictures beside the one shown are read too, and each
/// takes most of a gigabyte for half a second.
static DEVELOPING: Mutex<()> = Mutex::new(());

pub fn is_raw(head: &[u8], path: &Path) -> bool {
    let begins = |with: &[u8]| head.starts_with(with);
    // Fujifilm, Canon CR3 and CR2, Minolta, Sigma: marks of their own.
    if begins(b"FUJIFILMCCD-RAW") || begins(b"\0MRM") || begins(b"FOVb") {
        return true;
    }
    if head.len() >= 12 && (&head[4..12] == b"ftypcrx " || (begins(b"II*\0") && &head[8..10] == b"CR")) {
        return true;
    }
    // TIFF, and Olympus's and Panasonic's own turns of it.
    let tiff = [&b"II*\0"[..], b"MM\0*", b"IIRO", b"IIRS", b"MMOR", b"IIU\0", b"II\x1a\0"].iter().any(|m| begins(m));
    tiff && path.extension().and_then(|e| e.to_str()).is_some_and(|e| NAMES.iter().any(|n| e.eq_ignore_ascii_case(n)))
}

struct Raw {
    source: RawSource,
    decoder: Box<dyn Decoder>,
    metadata: RawMetadata,
}

/// `work` on the file at `path`. The decoder gives up on some files by
/// panicking: that is an error here, not the end of the program.
fn with<T>(path: &Path, work: impl FnOnce(&Raw) -> Result<T, String>) -> Result<T, String> {
    let read = AssertUnwindSafe(|| {
        let source = RawSource::new(path).map_err(|e| e.to_string())?;
        let decoder = rawler::get_decoder(&source).map_err(|e| e.to_string())?;
        let metadata = decoder.raw_metadata(&source, &RawDecodeParams::default()).map_err(|e| e.to_string())?;
        work(&Raw { source, decoder, metadata })
    });
    genoma_crash::expecting_panics(|| catch_unwind(read)).unwrap_or_else(|_| Err("a raw file that could not be read".into()))
}

impl Raw {
    fn orientation(&self) -> Orientation {
        self.metadata.exif.orientation.and_then(|o| Orientation::from_exif(o as u8)).unwrap_or(Orientation::NoTransforms)
    }

    /// The sensor's picture; only its measures when `measures`.
    fn sensor(&self, measures: bool) -> Result<RawImage, String> {
        self.decoder.raw_image(&self.source, &RawDecodeParams::default(), measures).map_err(|e| e.to_string())
    }

    /// The largest rendering the camera left in the file.
    fn rendering(&self) -> Option<DynamicImage> {
        let params = RawDecodeParams::default();
        let found = [
            self.decoder.full_image(&self.source, &params),
            self.decoder.preview_image(&self.source, &params),
            self.decoder.thumbnail_image(&self.source, &params),
        ];
        found.into_iter().filter_map(|r| r.ok().flatten()).max_by_key(|p| p.width())
    }
}

/// The size it is developed at, before it is turned upright.
fn measures(raw: &RawImage) -> (u32, u32) {
    raw.crop_area.or(raw.active_area).map_or((raw.width as u32, raw.height as u32), |r| (r.d.w as u32, r.d.h as u32))
}

pub fn size(path: &Path) -> Option<(u32, u32)> {
    with(path, |raw| {
        let (w, h) = measures(&raw.sensor(true)?);
        Ok(if turns_sideways(raw.orientation()) { (h, w) } else { (w, h) })
    })
    .ok()
}

pub fn open(path: &Path, most: Option<u32>) -> Result<DynamicImage, String> {
    with(path, |raw| {
        let (w, h) = measures(&raw.sensor(true)?);
        let wanted = most.map_or(w.max(h), |m| m.min(w.max(h)));
        // Some cameras letterbox their rendering: only what the sensor saw.
        let rendering = raw.rendering().map(|p| shaped(p, w, h));
        let enough = rendering.as_ref().is_some_and(|p| p.width().max(p.height()) >= wanted);
        let mut picture = if enough || (w as usize * h as usize > MOST_PIXELS && rendering.is_some()) {
            smaller(rendering.ok_or("no rendering")?, Some(wanted))
        } else {
            let mut picture = developed(raw)?;
            tone(&mut picture, rendering.map(DynamicImage::into_rgb8).as_ref());
            smaller(DynamicImage::ImageRgb8(picture), most)
        };
        // A rendering a pixel off the measures `size` gives is made them.
        if wanted == w.max(h) && (picture.width(), picture.height()) != (w, h) && enough {
            picture = picture.resize_exact(w, h, image::imageops::FilterType::Triangle);
        }
        picture.apply_orientation(raw.orientation());
        Ok(picture)
    })
}

/// The middle of `picture` in the proportions of `w` × `h`.
fn shaped(picture: DynamicImage, w: u32, h: u32) -> DynamicImage {
    let (pw, ph) = (picture.width(), picture.height());
    let (wanted, is) = (w as f64 / h.max(1) as f64, pw as f64 / ph.max(1) as f64);
    if (wanted / is - 1.0).abs() < 0.01 {
        return picture;
    }
    let (cw, ch) = if is > wanted { ((ph as f64 * wanted).round() as u32, ph) } else { (pw, (pw as f64 / wanted).round() as u32) };
    let (cw, ch) = (cw.clamp(1, pw), ch.clamp(1, ph));
    picture.crop_imm((pw - cw) / 2, (ph - ch) / 2, cw, ch)
}

fn developed(raw: &Raw) -> Result<RgbImage, String> {
    let _one = DEVELOPING.lock().unwrap_or_else(|e| e.into_inner());
    let sensor = raw.sensor(false)?;
    let picture = RawDevelop::default().develop_intermediate(&sensor).map_err(|e| e.to_string())?;
    drop(sensor);
    picture.to_dynamic_image().map(DynamicImage::into_rgb8).ok_or_else(|| "a raw file of the wrong size".into())
}

/// Gives a developed picture the tones of the camera's rendering: for each
/// channel the curve that takes one's distribution of values to the
/// other's. With no rendering to follow, it is only brought up until its
/// lights are light.
fn tone(picture: &mut RgbImage, like: Option<&RgbImage>) {
    let have = distribution(picture);
    let curves: [[u8; 256]; 3] = match like {
        Some(like) => {
            let want = distribution(like);
            std::array::from_fn(|c| curve(&have[c], &want[c]))
        }
        None => {
            // The brightest channel's 99.5th percentile to 245, by no more
            // than two and a half times.
            let light = have.iter().map(|d| d.iter().position(|v| *v >= 0.995).unwrap_or(255)).max().unwrap_or(255).max(1);
            let gain = (245.0 / light as f64).clamp(1.0, 2.5);
            [std::array::from_fn(|i| (i as f64 * gain).round().min(255.0) as u8); 3]
        }
    };
    for px in picture.pixels_mut() {
        for (v, curve) in px.0.iter_mut().zip(&curves) {
            *v = curve[*v as usize];
        }
    }
}

/// For each channel, the share of pixels at or under each value.
fn distribution(picture: &RgbImage) -> [[f64; 256]; 3] {
    let mut counts = [[0u64; 256]; 3];
    for px in picture.pixels() {
        for (c, v) in px.0.iter().enumerate() {
            counts[c][*v as usize] += 1;
        }
    }
    let all = (picture.width() as f64 * picture.height() as f64).max(1.0);
    counts.map(|channel| {
        let mut under = 0;
        channel.map(|n| {
            under += n;
            under as f64 / all
        })
    })
}

/// The curve taking values distributed as `have` to `want`, never falling,
/// smoothed so a flat sky does not come out in steps.
fn curve(have: &[f64; 256], want: &[f64; 256]) -> [u8; 256] {
    let mut to = 0usize;
    let steps: [f64; 256] = std::array::from_fn(|i| {
        // The middle of the share this value holds.
        let share = (have[i] + if i > 0 { have[i - 1] } else { 0.0 }) / 2.0;
        while to < 255 && want[to] < share {
            to += 1;
        }
        to as f64
    });
    std::array::from_fn(|i| {
        let (from, until) = (i.saturating_sub(4), (i + 4).min(255));
        // The same reach on both sides, so the ends stay where they are.
        let reach = (i - from).min(until - i);
        let around = &steps[i - reach..=i + reach];
        (around.iter().sum::<f64>() / around.len() as f64).round() as u8
    })
}

pub fn taken(path: &Path) -> Option<Taken> {
    with(path, |raw| {
        let (exif, metadata) = (&raw.metadata.exif, &raw.metadata);
        let text = |s: &str| Some(s.trim_matches(['\0', ' ']).to_owned()).filter(|s| !s.is_empty());
        let number = |r: &Rational| (r.d != 0).then(|| r.n as f64 / r.d as f64);
        let degrees = |dms: &Option<[Rational; 3]>, reference: &Option<String>, negative: &str| {
            let [d, m, s] = dms.as_ref()?;
            let value = number(d)? + number(m)? / 60.0 + number(s)? / 3600.0;
            Some(if reference.as_ref().is_some_and(|r| r.trim_matches(['\0', ' ']).eq_ignore_ascii_case(negative)) { -value } else { value })
        };
        let when = exif.date_time_original.as_deref().or(exif.create_date.as_deref()).and_then(text);
        let offset = exif.offset_time_original.as_deref().and_then(text);
        let gps = exif.gps.as_ref();
        Ok(Taken {
            make: text(&metadata.make),
            model: text(&metadata.model),
            lens: exif.lens_model.as_deref().and_then(text).or_else(|| metadata.lens.as_ref().and_then(|l| text(&l.lens_model))),
            exposure: exif.exposure_time.as_ref().and_then(number),
            aperture: exif.fnumber.as_ref().and_then(number),
            iso: exif.iso_speed_ratings.filter(|v| *v != u16::MAX).map(u32::from).or(exif.iso_speed).or(exif.recommended_exposure_index),
            focal: exif.focal_length.as_ref().and_then(number),
            when: when.map(|w| offset.map_or(w.clone(), |o| format!("{w} {o}"))),
            latitude: gps.and_then(|g| degrees(&g.gps_latitude, &g.gps_latitude_ref, "S")),
            longitude: gps.and_then(|g| degrees(&g.gps_longitude, &g.gps_longitude_ref, "W")),
        })
    })
    .ok()
    .filter(|t| *t != Taken::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_raw_file_is_told_from_a_tiff() {
        let sony = b"II*\0\x08\0\0\0\x12\0\0\0";
        assert!(is_raw(sony, Path::new("DSC01.ARW")));
        assert!(!is_raw(sony, Path::new("scan.tif")));
        assert!(!is_raw(b"\xff\xd8\xff\xe0", Path::new("not.arw")));
        assert!(is_raw(b"\0\0\0\x18ftypcrx \0\0\0\x01", Path::new("x")));
        assert!(is_raw(b"FUJIFILMCCD-RAW 0201", Path::new("x")));
    }

    #[test]
    fn a_broken_raw_file_is_an_error() {
        let file = std::env::temp_dir().join(format!("genoma-raw-{}.arw", std::process::id()));
        std::fs::write(&file, b"II*\0\x08\0\0\0\xff\xff\0\0garbage").unwrap();
        assert!(open(&file, None).is_err());
        assert_eq!(size(&file), None);
        assert_eq!(taken(&file), None);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn a_picture_takes_the_tones_of_another() {
        let ramp = |f: fn(u32) -> u32| RgbImage::from_fn(256, 64, move |x, _| image::Rgb([f(x) as u8; 3]));
        let mut dark = ramp(|x| x / 2);
        tone(&mut dark, Some(&ramp(|x| x)));
        assert!((dark.get_pixel(128, 0)[0] as i32 - 128).abs() < 6);
        assert!(dark.get_pixel(250, 0)[0] > 235);
        let mut alone = ramp(|x| x / 4);
        tone(&mut alone, None);
        assert!((150..=165).contains(&alone.get_pixel(255, 0)[0]));
    }
}
