//! How far the shell would have the windows on each monitor out of focus,
//! for a compositor that draws them itself (Stroma's `soften` in
//! stroma-scene-v1): what Luau's `g.windows_soften` says, read when lists
//! are sent.

use std::cell::RefCell;
use std::collections::BTreeMap;

thread_local! {
    static SOFTEN: RefCell<BTreeMap<String, f64>> = const { RefCell::new(BTreeMap::new()) };
}

/// The windows on `output` out of focus by `blur` logical units, 0 for
/// none.
pub fn set(output: &str, blur: f64) {
    SOFTEN.with(|s| s.borrow_mut().insert(output.to_owned(), blur.max(0.0)));
}

/// What the shell last said, by monitor; empty when it never did.
pub fn get() -> BTreeMap<String, f64> {
    SOFTEN.with(|s| s.borrow().clone())
}
