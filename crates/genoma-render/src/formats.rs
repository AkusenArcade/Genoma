//! Pipelines by the format they draw in. A compositor draws one screen in
//! 8-bit BGRA and another, in HDR, in half floats (`Encoding::Pq`): every
//! drawing's pipelines are made for each format the first time it is
//! drawn in, and the one in use chosen before each drawing.

use std::collections::HashMap;

pub(crate) struct ByFormat<P> {
    made: HashMap<wgpu::TextureFormat, P>,
    current: wgpu::TextureFormat,
}

impl<P> ByFormat<P> {
    pub(crate) fn new(format: wgpu::TextureFormat, first: P) -> ByFormat<P> {
        ByFormat { made: HashMap::from([(format, first)]), current: format }
    }

    /// `format`'s pipelines, made now if they never were, in use from now.
    pub(crate) fn choose(&mut self, format: wgpu::TextureFormat, make: impl FnOnce(wgpu::TextureFormat) -> P) {
        self.made.entry(format).or_insert_with(|| make(format));
        self.current = format;
    }

    /// The pipelines in use.
    pub(crate) fn get(&self) -> &P {
        &self.made[&self.current]
    }

    pub(crate) fn format(&self) -> wgpu::TextureFormat {
        self.current
    }
}
