//! `g.palette`: the colours of a picture (genoma-scene's `palette`), found
//! on a thread of their own and handed back through the channel into the
//! loop `g.dbus`, `g.pam` and `g.contours` use.

use std::rc::Rc;

use genoma_scene::palette::{Ask, palette};
use mlua::{Function, Table};

use crate::dbus::{Dbus, Delivery, Dyn};

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

/// `g.palette { src = path, size = 256, colours = 16, on_done = function(colours,
/// width, height) end }`. `colours` is a list, the most used first, each
/// `{ l, a, b, share, colour }`: Oklab lightness and axes, the share of the
/// picture's pixels nearest to it, and "#rrggbb". A picture that cannot be
/// read gives `nil`.
pub fn start(inbox: &Rc<Dbus>, t: Table) -> mlua::Result<()> {
    let source: String = t.get("src")?;
    let source = crate::io::expand(&source).display().to_string();
    let base = Ask::default();
    let ask = Ask {
        size: t.get::<Option<u32>>("size")?.unwrap_or(base.size).clamp(16, 1024),
        colours: t.get::<Option<usize>>("colours")?.unwrap_or(base.colours).clamp(1, 256),
    };
    let on_done: Function = t.get("on_done")?;
    let (id, out) = inbox.listen(on_done);
    std::thread::Builder::new()
        .name("genoma-palette".into())
        .spawn(move || {
            let values = match palette(&source, ask) {
                Some(p) => vec![
                    Dyn::List(
                        p.colours
                            .into_iter()
                            .map(|c| {
                                Dyn::Map(vec![
                                    (Dyn::Str("l".into()), Dyn::Num(c.l as f64)),
                                    (Dyn::Str("a".into()), Dyn::Num(c.a as f64)),
                                    (Dyn::Str("b".into()), Dyn::Num(c.b as f64)),
                                    (Dyn::Str("share".into()), Dyn::Num(c.share as f64)),
                                    (Dyn::Str("colour".into()), Dyn::Str(format!("#{:02x}{:02x}{:02x}", c.rgb[0], c.rgb[1], c.rgb[2]))),
                                ])
                            })
                            .collect(),
                    ),
                    Dyn::Int(p.width as i64),
                    Dyn::Int(p.height as i64),
                ],
                None => {
                    log::warn!("g.palette {source}: could not be read");
                    vec![Dyn::Nil]
                }
            };
            let _ = out.send(Delivery { id, result: Ok(values), last: true });
        })
        .map_err(|e| err(format!("g.palette: no thread: {e}")))?;
    Ok(())
}
