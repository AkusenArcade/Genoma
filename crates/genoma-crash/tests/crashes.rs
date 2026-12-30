//! Each way of ending badly, in a child that is this same test program.

use std::{path::PathBuf, process::Command, time::{Duration, Instant}};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--finish", raw] => {
            genoma_crash::finish(raw.as_ref()).expect("finished");
        }
        ["--crash", how] => crash(how),
        ["--list"] => {}
        _ => all(),
    }
}

struct Plain;
impl log::Log for Plain {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, _: &log::Record) {}
    fn flush(&self) {}
}

#[inline(never)]
fn the_guilty_function() {
    // SAFETY: none: that is the point.
    unsafe { std::hint::black_box(8 as *mut u32).write_volatile(1) }
}

#[inline(never)]
fn deeper(n: u64) -> u64 {
    let held = std::hint::black_box([n; 128]);
    if n == u64::MAX { 0 } else { deeper(n + 1) + held[3] }
}

extern "C" fn from_c() {
    panic!("inside a C callback");
}

fn crash(how: &str) {
    log::set_logger(Box::leak(Box::new(genoma_crash::Tee(Plain)))).unwrap();
    // No core dump in the machine's journal for a crash made on purpose.
    // SAFETY: a flag of this process.
    unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0) };
    log::set_max_level(log::LevelFilter::Info);
    if let Some(p) = genoma_crash::install("tester", "9.9", &["--finish"], |_| {}) {
        println!("told {}", p.display());
    }
    genoma_crash::fact("gpu", "a card");
    let home = std::env::var("HOME").unwrap();
    log::info!("reading {home}/a-file");
    let thread = |f: fn()| std::thread::Builder::new().name("side".into()).spawn(f).unwrap().join();
    match how {
        "panic" => panic!("it broke"),
        "side" => {
            assert!(thread(|| panic!("only this thread")).is_err());
            genoma_crash::attach("Nodes", "box\n  text");
        }
        "expected" => {
            let r = genoma_crash::expecting_panics(|| std::panic::catch_unwind(|| panic!("known")));
            assert!(r.is_err());
        }
        "segv" => the_guilty_function(),
        "side-segv" => {
            let _ = thread(the_guilty_function);
        }
        "roomy-segv" => {
            let _ = thread(|| {
                genoma_crash::roomy_stack();
                the_guilty_function()
            });
        }
        "overflow" => println!("{}", deeper(0)),
        "abort" => std::process::abort(),
        // Sent from outside, there is no fault to happen again.
        "sent" => {
            // SAFETY: a signal to this process.
            unsafe { libc::kill(libc::getpid(), libc::SIGSEGV) };
            std::thread::sleep(Duration::from_secs(3));
        }
        "c" => from_c(),
        "protocol" => genoma_crash::failed("the compositor refused it"),
        "fine" => {}
        other => panic!("{other}?"),
    }
}

/// The report of a child that ended by `how`, its exit and what it printed.
fn run(how: &str, home: &PathBuf) -> (Option<String>, std::process::ExitStatus, String) {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--crash", how])
        .env("HOME", home)
        .env("XDG_STATE_HOME", home.join("state"))
        .output()
        .unwrap();
    let dir = home.join("state/genoma/crashes");
    // The signal's report is finished by a process of its own.
    let until = Instant::now() + Duration::from_secs(20);
    let (mut text, mut raw) = (None, true);
    while raw && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
        let files: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
        raw = files.iter().any(|p| p.extension().is_some_and(|x| x == "raw"));
        text = files.iter().find(|p| p.extension().is_some_and(|x| x == "txt")).map(|p| std::fs::read_to_string(p).unwrap());
    }
    assert!(!raw, "{how}: the raw file was never finished");
    (text, out.status, String::from_utf8_lossy(&out.stdout).into_owned())
}

fn all() {
    use std::os::unix::process::ExitStatusExt;
    let base = std::env::temp_dir().join(format!("genoma-crash-{}", std::process::id()));
    let home = |how: &str| {
        let h = base.join(how);
        std::fs::create_dir_all(&h).unwrap();
        h
    };
    // Each: what its report has in it, and the signal it still ends by.
    let cases: &[(&str, &[&str], Option<i32>)] = &[
        ("panic", &["thread 'main' panicked at", "it broke", "crashes::crash", "gpu         a card", "reading ~/a-file"], None),
        ("side", &["thread 'side' panicked", "only this thread", "== Nodes\nbox\n  text"], None),
        ("segv", &["thread 'crashes", "SIGSEGV", "at 0x8", "the_guilty_function", "crashes::crash", "gpu         a card", "reading ~/a-file"], Some(libc_signal::SEGV)),
        ("side-segv", &["thread 'side'", "SIGSEGV"], Some(libc_signal::SEGV)),
        ("roomy-segv", &["thread 'side'", "SIGSEGV", "the_guilty_function"], Some(libc_signal::SEGV)),
        ("overflow", &["SIGSEGV", "deeper"], Some(libc_signal::ABRT)),
        ("abort", &["SIGABRT", "crashes::crash"], Some(libc_signal::ABRT)),
        ("sent", &["SIGSEGV", "crashes::crash"], Some(libc_signal::SEGV)),
        ("c", &["inside a C callback", "== And then", "SIGABRT"], Some(libc_signal::ABRT)),
        ("protocol", &["the compositor refused it"], None),
    ];
    std::thread::scope(|s| {
        for (how, wanted, signal) in cases {
            let h = home(how);
            s.spawn(move || {
                let (text, status, _) = run(how, &h);
                let text = text.unwrap_or_else(|| panic!("{how}: no report, {status}"));
                for w in *wanted {
                    assert!(text.contains(w), "{how}: no {w:?} in\n{text}");
                }
                assert!(!text.contains(h.to_str().unwrap()), "{how}: the home directory is in it\n{text}");
                assert_eq!(status.signal(), *signal, "{how}: {status}");
                println!("ok {how}");
            });
        }
    });
    for how in ["expected", "fine"] {
        let (text, status, _) = run(how, &home(how));
        assert!(text.is_none() && status.success(), "{how}: {status} {text:?}");
        println!("ok {how}");
    }
    // The next run is told once.
    let h = home("panic");
    assert!(run("fine", &h).2.contains("told "));
    assert!(!run("fine", &h).2.contains("told "));
    println!("ok told");
    let _ = std::fs::remove_dir_all(base);
}

mod libc_signal {
    pub const SEGV: i32 = 11;
    pub const ABRT: i32 = 6;
}
