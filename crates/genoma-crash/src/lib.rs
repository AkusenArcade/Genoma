//! What a run that ends badly leaves behind (docs/1.0-plan.md, 1): a report
//! in `$XDG_STATE_HOME/genoma/crashes`, readable as it is. Nothing is sent.
//!
//! A panic is written by the panic hook. A fatal signal is written by a
//! handler that only makes system calls and reads fixed memory, into a raw
//! file; `finish`, in a process of its own (or the next run, when that one
//! could not start), turns it into the report.

mod log_ring;
mod raw;
mod report;

use std::{
    cell::Cell,
    fs,
    panic::PanicHookInfo,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub use log_ring::Tee;
pub use raw::roomy_stack;

/// How many reports are kept.
const KEPT: usize = 10;
/// How many panics one run writes down: a thread that panics at every try
/// says nothing new after a few.
const PANICS: usize = 5;

struct Run {
    program: String,
    version: String,
    dir: PathBuf,
    started: Instant,
    facts: Mutex<Vec<(String, String)>>,
    /// The report this run writes, once it has one.
    report: Mutex<Option<PathBuf>>,
}

static RUN: OnceLock<Run> = OnceLock::new();
static PANICKED: AtomicUsize = AtomicUsize::new(0);
/// The run is over and its report written: a panic while leaving is not news.
static CLOSED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Where the reports are kept.
pub fn dir() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    state
        .or_else(|| std::env::home_dir().map(|h| h.join(".local/state")))
        .unwrap_or_else(std::env::temp_dir)
        .join("genoma/crashes")
}

/// Watches this run: `program` as it is known, `version` as the report says
/// it after the name, `finish` the arguments that
/// make this same executable call [`finish`] with the raw file's path after
/// them. `on_panic` is told the name of each thread that panics, after its
/// report is written. Returns the report of the last run of the same program
/// if that one crashed and nobody was told.
pub fn install(program: &str, version: &str, finish_args: &[&str], on_panic: impl Fn(&str) + Send + Sync + 'static) -> Option<PathBuf> {
    let program: String = program.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    let dir = dir();
    if let Err(e) = fs::create_dir_all(&dir) {
        log::warn!("crash reports: {}: {e}", dir.display());
    }
    // Before this run's own exists: what a run before could not finish.
    for left in raw::left_behind(&dir) {
        let _ = finish(&left);
    }
    let untold = untold(&dir, &program);
    prune(&dir);
    let run = Run { program, version: version.to_owned(), dir, started: Instant::now(), facts: Mutex::default(), report: Mutex::default() };
    if RUN.set(run).is_err() {
        return None;
    }
    let run = RUN.get()?;
    raw::arm(&run.dir, &run.program, &run.version, finish_args);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if QUIET.get() {
            return;
        }
        before(info);
        if CLOSED.load(Ordering::Relaxed) {
            return;
        }
        if PANICKED.fetch_add(1, Ordering::Relaxed) < PANICS {
            panicked(run, info);
        }
        on_panic(std::thread::current().name().unwrap_or("unnamed"));
    }));
    untold
}

/// Something about the machine or the run that a report should say.
pub fn fact(name: &str, value: &str) {
    let Some(run) = RUN.get() else { return };
    let Ok(mut facts) = run.facts.lock() else { return };
    match facts.iter_mut().find(|(n, _)| n == name) {
        Some(f) => f.1 = value.to_owned(),
        None => facts.push((name.to_owned(), value.to_owned())),
    }
    raw::keep_facts(&facts);
}

/// Runs `work`, whose panics its caller expects and answers for: they are
/// neither printed nor reported.
pub fn expecting_panics<T>(work: impl FnOnce() -> T) -> T {
    struct Back(bool);
    impl Drop for Back {
        fn drop(&mut self) {
            QUIET.set(self.0);
        }
    }
    let _back = Back(QUIET.replace(true));
    work()
}

/// A run that ends by something neither a panic nor a signal, but a defect
/// all the same: a protocol error.
pub fn failed(what: &str) {
    let Some(run) = RUN.get() else { return };
    write(run, &report::Report { what: what.to_owned(), backtrace: std::backtrace::Backtrace::force_capture().to_string(), ..run.about() });
}

/// Adds a section to this run's report, if it has one.
pub fn attach(title: &str, text: &str) {
    let Some(path) = RUN.get().and_then(written) else { return };
    let text = format!("\n== {title}\n{}\n", report::homeless(text.trim_end()));
    let _ = append(&path, &text);
}

/// Nothing more is written for this run.
pub fn close() {
    CLOSED.store(true, Ordering::Relaxed);
}

/// Where this run's report is, once it has one.
pub fn written_report() -> Option<PathBuf> {
    RUN.get().and_then(written)
}

/// Every report kept, the newest first.
pub fn reports() -> Vec<PathBuf> {
    kept(&dir())
}

/// What a program's `crash` command does with what follows it: nothing prints
/// the last report, `list` the path of each one kept, `--finish RAW` is what
/// a crashing run starts. `program`: only its reports, not everyone's.
pub fn command(args: &[String], program: Option<&str>) -> Result<(), String> {
    let ours = || reports().into_iter().filter(|r| program.is_none_or(|p| is_of(r, p)));
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--finish", raw] => finish(raw.as_ref()).map(|_| ()),
        ["list"] => {
            ours().for_each(|r| println!("{}", r.display()));
            Ok(())
        }
        [] => {
            match ours().next() {
                Some(path) => println!("{}\n\n{}", path.display(), fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?),
                None => println!("no crash reports in {}", dir().display()),
            }
            Ok(())
        }
        _ => Err("nothing, or `list`".to_owned()),
    }
}

/// Turns a raw file into the report beside it, and takes the raw one away.
pub fn finish(raw: &Path) -> Result<PathBuf, String> {
    raw::finish(raw)
}

impl Run {
    fn about(&self) -> report::Report {
        report::Report {
            program: self.program.clone(),
            version: self.version.clone(),
            when: now(),
            up: Some(self.started.elapsed().as_secs()),
            facts: self.facts.try_lock().map(|f| f.clone()).unwrap_or_default(),
            log: log_ring::text(),
            ..Default::default()
        }
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn written(run: &Run) -> Option<PathBuf> {
    run.report.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn panicked(run: &Run, info: &PanicHookInfo) {
    let thread = std::thread::current();
    let payload = info.payload();
    let message = payload.downcast_ref::<&str>().copied().or_else(|| payload.downcast_ref::<String>().map(String::as_str)).unwrap_or("(no message)");
    let at = info.location().map(|l| format!(" at {l}")).unwrap_or_default();
    let what = format!("thread '{}' panicked{at}: {message}", thread.name().unwrap_or("unnamed"));
    write(run, &report::Report { what, backtrace: std::backtrace::Backtrace::force_capture().to_string(), ..run.about() });
}

/// The first of a run makes its report; the ones after are added to it.
fn write(run: &Run, r: &report::Report) {
    let mut held = run.report.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(path) = held.as_ref() {
        let _ = append(path, &format!("\n== And then\n{}\n\n{}\n", report::homeless(&r.what), report::homeless(r.backtrace.trim_end())));
        return;
    }
    let path = run.dir.join(format!("{}-{}-{}.txt", run.program, report::stamp(r.when), std::process::id()));
    match private(&path, &r.to_string()) {
        Ok(()) => {
            log::error!("crash report: {}", path.display());
            *held = Some(path);
        }
        Err(e) => log::error!("no crash report: {}: {e}", path.display()),
    }
}

/// A file only its owner reads.
fn private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?.write_all(text.as_bytes())
}

fn append(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    fs::OpenOptions::new().append(true).open(path)?.write_all(text.as_bytes())
}

fn kept(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<(SystemTime, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    all.sort_by(|a, b| b.cmp(a));
    all.into_iter().map(|(_, p)| p).collect()
}

fn prune(dir: &Path) {
    for old in kept(dir).into_iter().skip(KEPT) {
        let _ = fs::remove_file(old);
    }
}

/// Whether a report is `program`'s: `<program>-<when>.txt`. Bioma's lock is
/// `bioma-lock`, whose reports are not `bioma`'s.
fn is_of(report: &Path, program: &str) -> bool {
    let name = report.file_name().and_then(|n| n.to_str()).unwrap_or("");
    name.strip_prefix(program).and_then(|n| n.strip_prefix('-')).is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()))
}

/// The program's newest report, if it was not told of before: a mark beside
/// the reports names the last one told.
fn untold(dir: &Path, program: &str) -> Option<PathBuf> {
    let newest = kept(dir).into_iter().find(|p| is_of(p, program))?;
    let mark = dir.join(format!("{program}.told"));
    let name = newest.file_name()?.to_str()?.to_owned();
    if fs::read_to_string(&mark).is_ok_and(|told| told == name) {
        return None;
    }
    let _ = fs::write(&mark, name);
    Some(newest)
}
