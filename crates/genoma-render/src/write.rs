//! Buffers written in the command encoder, in order, instead of through the
//! queue (which writes everything before the submission runs): so several
//! drawings that reuse the pipelines' buffers (a frame's groups, then the
//! frame) go in one submission, each reading its own data.

pub(crate) struct Write<'a> {
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub belt: &'a mut wgpu::util::StagingBelt,
}

impl Write<'_> {
    /// `data` into `buffer` at `offset`, at this point of the encoder.
    pub(crate) fn put(&mut self, buffer: &wgpu::Buffer, offset: u64, data: &[u8]) {
        let Some(size) = wgpu::BufferSize::new(data.len() as u64) else { return };
        self.belt.write_buffer(self.encoder, buffer, offset, size).copy_from_slice(data);
    }
}
