//! Documents written here, object by object, and read back.

use std::sync::Arc;

use genoma_pdf::{Document, Entry, Fault, Target, text::Unit};

/// A PDF of these objects, numbered from 1; the first is the catalog.
fn file(objects: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut at = Vec::new();
    for (n, o) in objects.iter().enumerate() {
        at.push(out.len());
        out.extend(format!("{} 0 obj\n{o}\nendobj\n", n + 1).bytes());
    }
    let table = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for a in at {
        out.extend(format!("{a:010} 00000 n \n").bytes());
    }
    out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n", objects.len() + 1).bytes());
    out
}

fn stream(content: &str) -> String {
    format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len())
}

/// Objects 1 to 4 (catalog, pages, font, the page's content) and page 5.
fn one_page(content: &str, page: &str, catalog: &str) -> Vec<String> {
    vec![
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"),
        "<< /Type /Pages /Kids [5 0 R] /Count 1 >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        stream(content),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F 3 0 R >> >> /Contents 4 0 R {page} >>"),
    ]
}

fn open(objects: &[String]) -> Document {
    Document::open(Arc::new(file(objects)), "").expect("opens")
}

fn pixel(b: &genoma_pdf::Bitmap, x: u32, y: u32) -> [u8; 3] {
    let at = ((y * b.width + x) * 4) as usize;
    [b.data[at + 2], b.data[at + 1], b.data[at]]
}

/// Red in the bottom left quarter of the page.
const RED: &str = "1 0 0 rg 0 0 100 50 re f";

#[test]
fn a_page_is_drawn_upright_on_white() {
    let d = open(&one_page(RED, "", ""));
    assert_eq!(d.info().pages, vec![[200.0, 100.0]]);
    let b = d.pages().draw(0, 400.0, [0.0, 0.0, 1.0, 1.0]).unwrap();
    assert_eq!((b.width, b.height), (400, 200));
    assert_eq!(pixel(&b, 50, 150), [255, 0, 0]);
    assert_eq!(pixel(&b, 50, 50), [255, 255, 255]);
    assert_eq!(pixel(&b, 350, 150), [255, 255, 255]);
}

#[test]
fn a_turned_page_is_seen_turned() {
    let d = open(&one_page(RED, "/Rotate 90", ""));
    assert_eq!(d.info().pages, vec![[100.0, 200.0]]);
    let b = d.pages().draw(0, 100.0, [0.0, 0.0, 1.0, 1.0]).unwrap();
    // Clockwise: the bottom left goes to the top left.
    assert_eq!(pixel(&b, 20, 40), [255, 0, 0]);
    assert_eq!(pixel(&b, 80, 40), [255, 255, 255]);
}

#[test]
fn parts_of_a_page_are_the_page() {
    let d = open(&one_page("0 0 1 rg 13 7 91 61 re f BT /F 20 Tf 20 60 Td (Parts) Tj ET", "", ""));
    let pages = d.pages();
    let whole = pages.draw(0, 333.0, [0.0, 0.0, 1.0, 1.0]).unwrap();
    let left = pages.draw(0, 333.0, [0.0, 0.0, 0.5, 1.0]).unwrap();
    let right = pages.draw(0, 333.0, [0.5, 0.0, 0.5, 1.0]).unwrap();
    assert_eq!(left.width + right.width, whole.width);
    for y in 0..whole.height {
        for x in 0..whole.width {
            let part = if x < left.width { pixel(&left, x, y) } else { pixel(&right, x - left.width, y) };
            let w = pixel(&whole, x, y);
            assert!((0..3).all(|c| part[c].abs_diff(w[c]) <= 2), "{x},{y}: {part:?} for {w:?}");
        }
    }
}

#[test]
fn what_cannot_be_drawn_is_said() {
    let d = open(&one_page(RED, "", ""));
    let pages = d.pages();
    assert!(pages.draw(1, 100.0, [0.0, 0.0, 1.0, 1.0]).is_err());
    assert!(pages.draw(0, 90_000.0, [0.0, 0.0, 1.0, 1.0]).is_err());
    assert!(pages.draw(0, f32::NAN, [0.0, 0.0, 1.0, 1.0]).is_err());
    // A small part of it at that size is.
    assert_eq!(pages.draw(0, 90_000.0, [0.5, 0.5, 0.01, 0.01]).unwrap().width, 900);
}

#[test]
fn text_has_its_spaces_and_lines_back() {
    // The words placed apart without a space between them, a line below,
    // and a bold made by writing twice.
    let d = open(&one_page(
        "BT /F 10 Tf 10 80 Td (One) Tj 30 0 Td (two) Tj -30 -14 Td (three four) Tj 0 0 Td (three four) Tj ET",
        "",
        "",
    ));
    assert_eq!(d.text(0).all(), "One two\nthree four");
}

#[test]
fn invisible_text_is_read() {
    let d = open(&one_page("BT 3 Tr /F 10 Tf 10 80 Td (scanned) Tj ET", "", ""));
    assert_eq!(d.text(0).all(), "scanned");
}

#[test]
fn text_is_found_and_chosen_where_it_lies() {
    let d = open(&one_page("BT /F 10 Tf 10 80 Td (Alpha beta gamma) Tj 0 -20 Td (second exam-) Tj 0 -20 Td (ple here) Tj ET", "", ""));
    let t = d.text(0);
    let found = t.find("BETA");
    assert_eq!(found.len(), 1);
    assert_eq!(t.read(found[0].0, found[0].1), "beta");
    let area = t.areas(found[0].0, found[0].1);
    assert_eq!(area.len(), 1);
    // On its line (its foot 20 below the top), right of "Alpha".
    assert!(area[0][1] < 20.0 && area[0][3] > 20.0 && area[0][0] > 30.0, "{area:?}");
    // Over a line's end, and over a word broken there.
    assert_eq!(t.find("gamma second").len(), 1);
    assert_eq!(t.find("example").len(), 1);
    assert!(t.find("  ").is_empty());

    let middle = [(area[0][0] + area[0][2]) / 2.0, 18.0];
    let (a, b) = t.between(Some(middle), Some(middle), Unit::Word).unwrap();
    assert_eq!(t.read(a, b), "beta");
    let (a, b) = t.between(Some(middle), Some(middle), Unit::Line).unwrap();
    assert_eq!(t.read(a, b), "Alpha beta gamma");
    // The same letters whichever way the pointer went.
    let (up, down) = ([0.0, 15.0], [190.0, 38.0]);
    assert_eq!(t.between(Some(up), Some(down), Unit::Letter), t.between(Some(down), Some(up), Unit::Letter));
    let (a, b) = t.between(Some(up), Some(down), Unit::Letter).unwrap();
    assert_eq!(t.read(a, b), "Alpha beta gamma\nsecond exam-");
    assert_eq!(t.areas(a, b).len(), 2);
    // From a point on, and up to one: a choice over more pages.
    let (a, b) = t.between(Some(up), None, Unit::Letter).unwrap();
    assert_eq!(t.read(a, b), t.all());
    let (a, b) = t.between(None, Some([area[0][0], 18.0]), Unit::Letter).unwrap();
    assert_eq!(t.read(a, b), "Alpha");
    assert!(t.over(middle[0], middle[1]) && !t.over(150.0, 70.0));
    // Within one letter, whichever way.
    let l = t.letters[0].area;
    let (left, right) = ([l[0] + 0.5, 18.0], [l[2] - 0.5, 18.0]);
    assert_eq!(t.between(Some(left), Some(right), Unit::Letter), Some((0, 0)));
    assert_eq!(t.between(Some(right), Some(left), Unit::Letter), Some((0, 0)));
    // A press without a move takes nothing.
    assert_eq!(t.between(Some(middle), Some(middle), Unit::Letter), None);
}

#[test]
fn accents_and_ligatures_are_no_hindrance() {
    let mut objects = one_page("BT /F 10 Tf 10 80 Td (perch\\351 no) Tj ET", "", "");
    objects[2] = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into();
    let d = open(&objects);
    assert_eq!(d.text(0).find("perche").len() + d.text(0).find("PERCHÉ").len(), 2, "{:?}", d.text(0).all());
}

/// Two pages, links of every kind on the first, and an outline.
fn led() -> Document {
    open(&[
        "<< /Type /Catalog /Pages 2 0 R /Outlines 7 0 R /Names << /Dests << /Names [(there) [4 0 R /XYZ 0 75 null]] >> >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 100] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Annots [5 0 R 6 0 R << /Subtype /Link /Rect [0 0 1 1] /A << /S /Launch /F (sh) >> >> << /Subtype /Text /Rect [0 0 9 9] >>] >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
        "<< /Subtype /Link /Rect [10 80 60 90] /A << /S /URI /URI (https://example.org/a) >> >>".into(),
        "<< /Subtype /Link /Rect [10 60 60 70] /Dest (there) >>".into(),
        "<< /First 8 0 R /Last 9 0 R >>".into(),
        "<< /Title <FEFF004300610066 00E9> /Dest [3 0 R /Fit] /First 10 0 R /Next 9 0 R >>".into(),
        // It says it is followed by the one before it.
        "<< /Title (Second) /A << /S /GoTo /D (there) >> /Next 8 0 R >>".into(),
        "<< /Title (Within) >>".into(),
    ])
}

#[test]
fn links_lead_where_the_file_says() {
    let links = led().links(0);
    assert_eq!(links.len(), 2, "{links:?}");
    assert_eq!(links[0].area, [10.0, 10.0, 60.0, 20.0]);
    assert_eq!(links[0].target, Target::Address("https://example.org/a".into()));
    assert_eq!(links[1].target, Target::Page { page: 1, y: Some(25.0) });
    assert!(led().links(1).is_empty());
    assert!(led().links(9).is_empty());
}

#[test]
fn an_outline_is_read_once_even_in_a_circle() {
    let says = |title: &str, level, target| Entry { title: title.into(), level, target };
    assert_eq!(
        led().info().outline,
        vec![
            says("Café", 0, Some(Target::Page { page: 0, y: None })),
            says("Within", 1, None),
            says("Second", 0, Some(Target::Page { page: 1, y: Some(25.0) })),
        ]
    );
}

#[test]
fn a_locked_document_asks_for_its_password() {
    let locked = Arc::new(include_bytes!("locked.pdf").to_vec());
    assert_eq!(Document::open(locked.clone(), "").err(), Some(Fault::Locked));
    assert_eq!(Document::open(locked.clone(), "wrong").err(), Some(Fault::Locked));
    assert_eq!(Document::open(locked, "stoma").unwrap().text(0).all(), "Kept shut");
}

#[test]
fn what_is_not_a_pdf_is_refused() {
    for bytes in [&b""[..], b"%PDF-1.7", b"hello", &file(&one_page(RED, "", ""))[..200]] {
        assert!(matches!(Document::open(Arc::new(bytes.to_vec()), ""), Err(Fault::Broken(_))));
    }
}
