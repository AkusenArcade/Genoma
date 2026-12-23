//! `g.render`: nodes drawn once into a PNG, with no surface and no screen's
//! scale: a logical unit is a pixel of the picture. For an interface whose
//! work is a picture (an editor's marks over a screenshot), drawn by what
//! draws it on the screen, so the file is what was seen.
//!
//! The tree is built, drawn and let go within the call: what loads by itself
//! later (a `g.image`) is not there yet. A `g.picture` already shown is, and
//! is what a full-size picture is drawn from.

use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Instant};

use genoma_core::reactive::Scope;
use genoma_scene::Scene;
use mlua::{Function, Table, Value};

use crate::{
    Handlers,
    dbus::{Dbus, Delivery, Dyn},
    io::HostRef,
};

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

/// `g.render { path = "~/a.png", width = 1920, height = 1080, node,
/// on_done = function(error) end }`.
pub fn start(host: &HostRef, inbox: &Rc<Dbus>, t: Table) -> mlua::Result<()> {
    let (Some(pictures), Some(fonts)) = (host.pictures(), host.fonts()) else {
        return Err(err("g.render: no renderer to draw with"));
    };
    let path = crate::io::expand(&t.get::<String>("path")?);
    let side = |name: &str| -> mlua::Result<u32> {
        let n = t.get::<Option<f64>>(name)?.unwrap_or(0.0).round();
        let largest = pictures.largest();
        if n >= 1.0 && n <= f64::from(largest) {
            Ok(n as u32)
        } else {
            Err(err(format!("g.render: {name} wants 1 to {largest} pixels, not {n}")))
        }
    };
    let (width, height) = (side("width")?, side("height")?);
    let content: Value = t.get(1)?;
    let on_done: Function = t.get("on_done")?;

    let scene = Rc::new(RefCell::new(Scene::new(fonts)));
    let handlers: Handlers = Rc::default();
    // In a scope of its own, disposed once drawn: no binding goes on
    // following for a picture already made.
    let (scope, built) = Scope::new(|| crate::build_tree(&content, &None, &Some((width, height)), None, true, &scene, &handlers, 0));
    let drawn = built.map(|holder| {
        let mut s = scene.borrow_mut();
        let root = s.root();
        s.append(root, holder);
        let _ = s.advance(Instant::now(), 1.0);
        s.layout(Some(width as f32), Some(height as f32));
        pictures.snapshot(width, height, s.draw_list(1.0))
    });
    scope.dispose();
    let answer = drawn?;

    let (id, out) = inbox.listen(on_done);
    std::thread::Builder::new()
        .name("genoma-render-file".into())
        .spawn(move || {
            let written = answer.recv().unwrap_or_else(|_| Err("the render thread is gone".into())).and_then(|rgba| write(&path, width, height, rgba));
            let said = match written {
                Ok(()) => Dyn::Nil,
                Err(why) => {
                    log::warn!("g.render: {why}");
                    Dyn::Str(why)
                }
            };
            let _ = out.send(Delivery { id, result: Ok(vec![said]), last: true });
        })
        .map_err(|e| err(format!("g.render: no thread: {e}")))?;
    Ok(())
}

/// Written beside `path`, then put in its place: a picture replaced is
/// whole at every moment, the old one or the new.
fn write(path: &PathBuf, width: u32, height: u32, rgba: Vec<u8>) -> Result<(), String> {
    let said = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let image = image::RgbaImage::from_raw(width, height, rgba).ok_or("a picture of the wrong size")?;
    let mut name = path.file_name().ok_or_else(|| said(&"not a file's name"))?.to_owned();
    name.push(format!(".{}.part", std::process::id()));
    let part = path.with_file_name(name);
    let done = image.save_with_format(&part, image::ImageFormat::Png).map_err(|e| said(&e)).and_then(|()| std::fs::rename(&part, path).map_err(|e| said(&e)));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_takes_its_place_whole_or_not_at_all() {
        let dir = std::env::temp_dir().join(format!("genoma-render-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.png");
        write(&file, 2, 1, vec![255, 0, 0, 255, 0, 0, 255, 128]).unwrap();
        assert_eq!(image::open(&file).unwrap().to_rgba8().into_raw(), [255, 0, 0, 255, 0, 0, 255, 128]);
        assert!(write(&file, 9, 9, vec![0; 4]).is_err());
        assert!(write(&dir.join("none/a.png"), 1, 1, vec![0; 4]).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing left beside it");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
