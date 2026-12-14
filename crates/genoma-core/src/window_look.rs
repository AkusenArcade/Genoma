//! How the shell would have the compositor's windows drawn, for a
//! compositor that draws them itself (Stroma's `window_look` in
//! stroma-scene-v1): what Luau's `g.windows_look` says, read when lists are
//! sent.

use std::cell::Cell;

/// The windows' ring and corners. Colours are sRGB, 0xRRGGBBAA; lengths are
/// logical units; the angle is in degrees, as CSS turns a gradient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowLook {
    /// The focused window's ring, from where its light starts…
    pub ring_from: u32,
    /// …to where it ends, along `ring_angle`.
    pub ring_to: u32,
    /// Every other window's ring.
    pub ring: u32,
    pub ring_width: f64,
    pub ring_angle: f64,
    pub radius: f64,
    /// The colour the compositor's own glass takes a hint of, if said.
    pub tint: Option<u32>,
    /// The shell's tissues, if said: their fill's opacity and the padding
    /// that holds what is side by side in them.
    pub tissue: Option<(f64, f64)>,
}

thread_local! {
    static LOOK: Cell<Option<WindowLook>> = const { Cell::new(None) };
}

pub fn set(look: WindowLook) {
    LOOK.with(|l| l.set(Some(look)));
}

/// What the shell last said; nothing when it never did.
pub fn get() -> Option<WindowLook> {
    LOOK.with(Cell::get)
}
