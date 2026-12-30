//! The last log lines, in fixed memory a signal handler can read.

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

pub(crate) const SIZE: usize = 24 * 1024;
static RING: [AtomicU8; SIZE] = [const { AtomicU8::new(0) }; SIZE];
/// Bytes ever written.
static END: AtomicUsize = AtomicUsize::new(0);

/// A logger that also keeps what it lets through.
pub struct Tee<L>(pub L);

impl<L: log::Log> log::Log for Tee<L> {
    fn enabled(&self, m: &log::Metadata) -> bool {
        self.0.enabled(m)
    }

    fn log(&self, r: &log::Record) {
        if self.0.enabled(r.metadata()) {
            keep(&format!("{:5} {}: {}\n", r.level(), r.target(), r.args()));
        }
        self.0.log(r);
    }

    fn flush(&self) {
        self.0.flush();
    }
}

/// Two threads at once each take their own stretch.
pub(crate) fn keep(line: &str) {
    let line = &line.as_bytes()[..line.len().min(SIZE / 8)];
    let at = END.fetch_add(line.len(), Ordering::Relaxed);
    for (i, b) in line.iter().enumerate() {
        RING[(at + i) % SIZE].store(*b, Ordering::Relaxed);
    }
}

/// Hands the bytes kept, oldest first, to `each`. No allocation, no lock.
pub(crate) fn read(mut each: impl FnMut(&[u8])) {
    let end = END.load(Ordering::Relaxed);
    let mut chunk = [0u8; 256];
    let mut at = end.saturating_sub(SIZE);
    while at < end {
        let n = (end - at).min(chunk.len());
        for (i, b) in chunk[..n].iter_mut().enumerate() {
            *b = RING[(at + i) % SIZE].load(Ordering::Relaxed);
        }
        each(&chunk[..n]);
        at += n;
    }
}

pub(crate) fn text() -> String {
    let mut all = Vec::new();
    read(|b| all.extend_from_slice(b));
    whole_lines(&all, END.load(Ordering::Relaxed) > SIZE)
}

/// As text, without the first line when the ring went over its start.
pub(crate) fn whole_lines(bytes: &[u8], cut: bool) -> String {
    let text = String::from_utf8_lossy(bytes);
    match text.split_once('\n') {
        Some((_, rest)) if cut => rest.to_owned(),
        _ => text.into_owned(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_last_lines_are_kept_whole() {
        for i in 0..4000 {
            super::keep(&format!("line {i}\n"));
        }
        let text = super::text();
        assert!(text.len() <= super::SIZE);
        assert!(text.starts_with("line "), "{:?}", &text[..20]);
        assert!(text.ends_with("line 3999\n"));
    }
}
