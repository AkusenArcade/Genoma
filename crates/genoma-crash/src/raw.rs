//! A fatal signal: written raw by the handler, read back by `finish`.
//!
//! The handler may have interrupted anything, the allocator included, so it
//! allocates nothing, takes no lock of ours and formats by hand. What it
//! writes is lines, each section begun by one starting with `\x01`; the
//! frames last, as unwinding a broken stack is what may fail.

use std::{
    ffi::{CStr, CString, c_int, c_void},
    fs, mem,
    path::{Path, PathBuf},
    ptr,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicUsize, Ordering},
    },
};

use crate::{log_ring, report};

const SIGNALS: [c_int; 5] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE, libc::SIGABRT];
/// Room for the handler on a thread's alternate stack: the kernel's own frame
/// can take 3.5 KB of the 8 the standard library gives, and unwinding needs
/// several.
const STACK: usize = 64 * 1024;
const FRAMES: usize = 128;

struct Armed {
    path: CString,
    /// The program and version, and when the run began.
    head: Vec<u8>,
    /// What `pointers` point into.
    _argv: Vec<CString>,
    /// The arguments as execve wants them, ending in null.
    pointers: Vec<usize>,
    before: Vec<libc::sigaction>,
}

static ARMED: OnceLock<Armed> = OnceLock::new();
static FACTS: [AtomicU8; 4096] = [const { AtomicU8::new(0) }; 4096];
static FACTS_LEN: AtomicUsize = AtomicUsize::new(0);
static STRUCK: AtomicBool = AtomicBool::new(false);
static OUT: AtomicI32 = AtomicI32::new(-1);

pub(crate) fn arm(dir: &Path, program: &str, version: &str, finish: &[&str]) {
    use std::os::unix::ffi::OsStrExt;
    let raw = dir.join(format!("{program}-{}.raw", std::process::id()));
    let Ok(path) = CString::new(raw.as_os_str().as_bytes()) else { return };
    let argv: Vec<CString> = std::iter::once("genoma").chain(finish.iter().copied()).filter_map(|a| CString::new(a).ok()).chain([path.clone()]).collect();
    let pointers = argv.iter().map(|a| a.as_ptr() as usize).chain([0]).collect();
    let head = format!("\x01program {program}\n\x01version {version}\n\x01started {}\n", crate::now()).into_bytes();
    roomy_stack();
    // SAFETY: the action is filled whole before it is given; the handler
    // keeps to what a handler may do. What was there before is kept and put
    // back when the signal comes: the standard library's word on a stack
    // that overflowed, or the default, which ends the process and leaves
    // its core.
    unsafe {
        let before = SIGNALS
            .iter()
            .map(|&s| {
                let mut old: libc::sigaction = mem::zeroed();
                libc::sigaction(s, ptr::null(), &mut old);
                old
            })
            .collect();
        if ARMED.set(Armed { path, head, _argv: argv, pointers, before }).is_err() {
            return;
        }
        for s in SIGNALS {
            let mut action: libc::sigaction = mem::zeroed();
            action.sa_sigaction = struck as extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) as usize;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(s, &action, ptr::null_mut());
        }
    }
}

/// Gives this thread an alternate stack the handler fits in: for the threads
/// where a driver runs. Never given back; there are a few of them, as long
/// as the program.
pub fn roomy_stack() {
    // SAFETY: a fresh private mapping, handed to the kernel for this thread
    // and never unmapped.
    unsafe {
        let at = libc::mmap(ptr::null_mut(), STACK, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
        if at != libc::MAP_FAILED {
            libc::sigaltstack(&libc::stack_t { ss_sp: at, ss_flags: 0, ss_size: STACK }, ptr::null_mut());
        }
    }
}

pub(crate) fn keep_facts(facts: &[(String, String)]) {
    let text: String = facts.iter().map(|(n, v)| format!("{n}\t{}\n", v.replace('\n', " "))).collect();
    let bytes = &text.as_bytes()[..text.len().min(FACTS.len())];
    FACTS_LEN.store(0, Ordering::Release);
    for (b, to) in bytes.iter().zip(&FACTS) {
        to.store(*b, Ordering::Relaxed);
    }
    FACTS_LEN.store(bytes.len(), Ordering::Release);
}

fn put(bytes: &[u8]) {
    let fd = OUT.load(Ordering::Relaxed);
    let mut rest = bytes;
    while !rest.is_empty() {
        // SAFETY: the slice's own memory and length.
        let n = unsafe { libc::write(fd, rest.as_ptr().cast(), rest.len()) };
        if n <= 0 {
            return;
        }
        rest = &rest[n as usize..];
    }
}

fn number(mut n: u64, base: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b"0123456789abcdef"[(n % base) as usize];
        n /= base;
        if n == 0 {
            break;
        }
    }
    put(&digits[at..]);
}

unsafe extern "C" {
    static environ: *const *const libc::c_char;
    fn _Unwind_Backtrace(each: extern "C" fn(*mut c_void, *mut c_void) -> c_int, data: *mut c_void) -> c_int;
    fn _Unwind_GetIPInfo(context: *mut c_void, before: *mut c_int) -> usize;
}

extern "C" fn frame(context: *mut c_void, count: *mut c_void) -> c_int {
    // SAFETY: called by the unwinder with its context, and with the counter
    // `struck` gave it.
    unsafe {
        let mut before = 0;
        let ip = _Unwind_GetIPInfo(context, &mut before);
        let count = count.cast::<usize>();
        *count += 1;
        if ip == 0 || *count > FRAMES {
            return 5; // _URC_END_OF_STACK
        }
        // A return address is the instruction after the call. The one that
        // is not is where the signal struck: what comes before is ours.
        if before != 0 {
            put(b"!");
        }
        number(ip as u64 - u64::from(before == 0), 16);
        put(b"\n");
    }
    0
}

/// Each executable part of the program and its libraries: where it is, and
/// how far from where its file says.
extern "C" fn module(info: *mut libc::dl_phdr_info, _: usize, _: *mut c_void) -> c_int {
    // SAFETY: the loader's own description, whole while it calls.
    unsafe {
        let info = &*info;
        for i in 0..usize::from(info.dlpi_phnum) {
            let p = &*info.dlpi_phdr.add(i);
            if p.p_type != libc::PT_LOAD || p.p_flags & libc::PF_X == 0 {
                continue;
            }
            let start = info.dlpi_addr as u64 + p.p_vaddr as u64;
            number(start, 16);
            put(b" ");
            number(start + p.p_memsz as u64, 16);
            put(b" ");
            number(info.dlpi_addr as u64, 16);
            put(b" ");
            if !info.dlpi_name.is_null() {
                put(CStr::from_ptr(info.dlpi_name).to_bytes());
            }
            put(b"\n");
        }
    }
    0
}

extern "C" fn struck(signal: c_int, info: *mut libc::siginfo_t, _: *mut c_void) {
    // SAFETY: only calls a handler may make; `info` is the kernel's.
    unsafe {
        let errno = *libc::__errno_location();
        if let Some(armed) = ARMED.get() {
            // One thread writes. Another struck meanwhile waits for the
            // process to end, a second at the most: ending it at once
            // would cut the first one's words.
            if !STRUCK.swap(true, Ordering::AcqRel) {
                tell(armed, signal, info);
            } else if signal != libc::SIGABRT {
                libc::sleep(1);
            }
        }
        // A fault happens again as the instruction is tried again, for what
        // was there before. A signal that was sent (abort's, a kill) does
        // not: it is sent again, to the default. The standard library's
        // handler would take it for a fault, and the program would go on.
        let before = ARMED.get().and_then(|a| SIGNALS.iter().zip(&a.before).find(|(s, _)| **s == signal));
        match before {
            Some((_, old)) if (*info).si_code > 0 => {
                libc::sigaction(signal, old, ptr::null_mut());
            }
            _ => {
                libc::signal(signal, libc::SIG_DFL);
                libc::raise(signal);
            }
        }
        *libc::__errno_location() = errno;
    }
}

unsafe fn tell(armed: &Armed, signal: c_int, info: *mut libc::siginfo_t) {
    // SAFETY: as `struck`'s.
    unsafe {
        let fd = libc::open(armed.path.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_CLOEXEC, 0o600);
        if fd < 0 {
            return;
        }
        OUT.store(fd, Ordering::Relaxed);
        put(&armed.head);
        let mut time: libc::timespec = mem::zeroed();
        libc::clock_gettime(libc::CLOCK_REALTIME, &mut time);
        put(b"\x01when ");
        number(time.tv_sec as u64, 10);
        put(b"\n\x01signal ");
        number(signal as u64, 10);
        if (*info).si_code > 0 {
            put(b"\n\x01address ");
            number((*info).si_addr() as u64, 16);
        }
        let mut name = [0u8; 16];
        libc::prctl(libc::PR_GET_NAME, name.as_mut_ptr());
        put(b"\n\x01thread ");
        put(&name[..name.iter().position(|b| *b == 0).unwrap_or(16)]);
        put(b"\n\x01facts\n");
        let mut facts = [0u8; 256];
        let len = FACTS_LEN.load(Ordering::Acquire);
        for part in FACTS[..len].chunks(facts.len()) {
            for (to, b) in facts.iter_mut().zip(part) {
                *to = b.load(Ordering::Relaxed);
            }
            put(&facts[..part.len()]);
        }
        put(b"\x01log\n");
        log_ring::read(put);
        put(b"\n\x01modules\n");
        libc::dl_iterate_phdr(Some(module), ptr::null_mut());
        put(b"\x01frames\n");
        let mut count = 0usize;
        _Unwind_Backtrace(frame, (&raw mut count).cast());
        libc::close(fd);
        // The same program again, to name the functions: this one's file,
        // even replaced by an upgrade since. A bare fork, as the library's
        // runs what other code asked to run there. Not waited for.
        if libc::syscall(libc::SYS_clone, libc::SIGCHLD, 0, 0, 0, 0) == 0 {
            // Its own session: whatever ends this program's group leaves it.
            libc::setsid();
            // The signals' dispositions go back to default by the exec, the
            // blocked mask does not.
            let mut none: libc::sigset_t = mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, ptr::null_mut());
            libc::execve(c"/proc/self/exe".as_ptr(), armed.pointers.as_ptr().cast(), environ);
            libc::_exit(127);
        }
    }
}

/// The raw files of runs that are gone.
pub(crate) fn left_behind(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "raw"))
        .filter(|p| {
            let pid = p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.rsplit('-').next()).unwrap_or("");
            pid.parse() == Ok(std::process::id()) || !Path::new("/proc").join(pid).exists()
        })
        .collect()
}

#[derive(Default)]
struct Raw {
    fields: Vec<(String, String)>,
    facts: Vec<(String, String)>,
    log: Vec<u8>,
    modules: Vec<(u64, u64, u64, String)>,
    frames: Vec<u64>,
}

impl Raw {
    fn read(bytes: &[u8]) -> Raw {
        let mut raw = Raw::default();
        let mut section = String::new();
        for line in bytes.split(|b| *b == b'\n') {
            if let Some(name) = line.strip_prefix(b"\x01") {
                let name = String::from_utf8_lossy(name).into_owned();
                match name.split_once(' ') {
                    Some((n, v)) => raw.fields.push((n.to_owned(), v.to_owned())),
                    None => section = name,
                }
                continue;
            }
            let text = String::from_utf8_lossy(line);
            let hex = |s: Option<&str>| s.and_then(|s| u64::from_str_radix(s, 16).ok());
            match section.as_str() {
                "facts" => raw.facts.extend(text.split_once('\t').map(|(n, v)| (n.to_owned(), v.to_owned()))),
                "log" => {
                    raw.log.extend_from_slice(line);
                    raw.log.push(b'\n');
                }
                "modules" => {
                    let mut words = text.splitn(4, ' ');
                    if let (Some(a), Some(b), Some(c)) = (hex(words.next()), hex(words.next()), hex(words.next())) {
                        raw.modules.push((a, b, c, words.next().unwrap_or("").to_owned()));
                    }
                }
                "frames" => {
                    if text.starts_with('!') {
                        raw.frames.clear();
                    }
                    raw.frames.extend(hex(Some(text.trim_start_matches('!'))));
                }
                _ => {}
            }
        }
        raw
    }

    fn field(&self, name: &str) -> &str {
        self.fields.iter().find(|(n, _)| n == name).map_or("", |(_, v)| v)
    }

    /// Each frame's function, and its file and line where they are known.
    /// `own`: the executable the program ran. A file put in place since is
    /// not what ran, and would name the wrong functions: the offsets alone.
    fn backtrace(&self, own: &Path) -> String {
        use std::os::unix::fs::MetadataExt;
        let since = |name: &str| self.field(name).parse::<i64>().unwrap_or(0);
        let (started, when) = (since("started"), since("when"));
        let same = |file: &Path, until: i64| fs::metadata(file).is_ok_and(|m| m.ctime() <= until);
        let mut loaded: Vec<(&str, Option<addr2line::Loader>)> = Vec::new();
        let mut out = String::new();
        for (n, &ip) in self.frames.iter().enumerate() {
            let Some((_, _, base, name)) = self.modules.iter().find(|m| (m.0..m.1).contains(&ip)) else {
                out.push_str(&format!("{n:4}: 0x{ip:x}\n"));
                continue;
            };
            let probe = ip - base;
            if !loaded.iter().any(|(l, _)| *l == name.as_str()) {
                let (file, until) = if name.is_empty() { (own, when) } else { (Path::new(name), started) };
                loaded.push((name, same(file, until).then(|| addr2line::Loader::new(file).ok()).flatten()));
            }
            let loader = loaded.iter().find(|(l, _)| *l == name.as_str()).and_then(|(_, l)| l.as_ref());
            let module = if name.is_empty() { "program" } else { name.rsplit('/').next().unwrap_or(name) };
            // The functions put inside another, innermost first, and the one
            // they are in last, whose symbol says its whole path.
            let mut calls: Vec<(String, String)> = Vec::new();
            if let Some(mut frames) = loader.and_then(|l| l.find_frames(probe).ok()) {
                while let Ok(Some(f)) = frames.next() {
                    let function = f.function.as_ref().and_then(|f| f.demangle().ok()).map_or("?".to_owned(), |f| f.into_owned());
                    let at = f.location.as_ref().and_then(|l| Some(format!("\n             at {}:{}", l.file?, l.line?)));
                    calls.push((function, at.unwrap_or_default()));
                }
            }
            if calls.is_empty() {
                calls.push(("?".to_owned(), String::new()));
            }
            let symbol = loader.and_then(|l| l.find_symbol(probe)).map(|s| addr2line::demangle_auto(s.into(), None).into_owned());
            if let (Some(symbol), Some(last)) = (symbol, calls.last_mut()) {
                last.0 = symbol;
            }
            let last = calls.len() - 1;
            for (i, (function, at)) in calls.into_iter().enumerate() {
                let head = if i == 0 { format!("{n:4}:") } else { "     ".to_owned() };
                let place = if i == last { format!(" ({module}+0x{probe:x})") } else { String::new() };
                out.push_str(&format!("{head} {function}{place}{at}\n"));
            }
        }
        out
    }
}

pub(crate) fn finish(path: &Path) -> Result<PathBuf, String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let raw = Raw::read(&bytes);
    let when: i64 = raw.field("when").parse().map_err(|_| format!("{}: not a raw report", path.display()))?;
    let signal = match raw.field("signal").parse::<c_int>() {
        Ok(libc::SIGSEGV) => "SIGSEGV, memory that is not there",
        Ok(libc::SIGBUS) => "SIGBUS, memory that cannot be reached",
        Ok(libc::SIGILL) => "SIGILL, an instruction the processor does not have",
        Ok(libc::SIGFPE) => "SIGFPE, arithmetic without a result",
        Ok(libc::SIGABRT) => "SIGABRT, it gave up",
        _ => "a signal",
    };
    let at = match raw.field("address") {
        "" => String::new(),
        a => format!(" at 0x{a}"),
    };
    let program = raw.field("program").to_owned();
    let report = report::Report {
        what: format!("thread '{}' was struck by {signal}{at}", raw.field("thread")),
        backtrace: raw.backtrace(Path::new("/proc/self/exe")),
        log: log_ring::whole_lines(&raw.log, raw.log.len() >= log_ring::SIZE),
        up: raw.field("started").parse().ok().map(|s: i64| (when - s).max(0) as u64),
        version: raw.field("version").to_owned(),
        facts: raw.facts,
        program: program.clone(),
        when,
    };
    let pid = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.rsplit('-').next()).unwrap_or("0");
    let dir = path.parent().unwrap_or(Path::new("."));
    // After a panic of the same run (one inside a C callback aborts), it
    // goes with that panic's report.
    let same = crate::kept(dir).into_iter().find(|p| {
        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&format!("{program}-")) && n.ends_with(&format!("-{pid}.txt")))
            && fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() < 60))
    });
    let to = match same {
        Some(to) => {
            crate::append(&to, &format!("\n== And then\n{}\n\n{}", report.what, report::homeless(&report.backtrace))).map_err(|e| e.to_string())?;
            to
        }
        None => {
            let to = dir.join(format!("{program}-{}-{pid}.txt", report::stamp(when)));
            crate::private(&to, &report.to_string()).map_err(|e| e.to_string())?;
            to
        }
    };
    let _ = fs::remove_file(path);
    Ok(to)
}

// The pointers are to `_argv`'s own strings, which never move or change.
const _: () = {
    const fn shared<T: Send + Sync>() {}
    shared::<Armed>();
};
