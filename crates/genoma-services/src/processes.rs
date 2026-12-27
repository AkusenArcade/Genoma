//! The machine's processes: what each uses of the processor, the memory, the
//! graphics card and the disk, read from /proc while something shows them.
//!
//! A reading opens a few files per process and one per graphics descriptor,
//! thousands in all: a thread of its own reads (`start`), and parks while
//! nobody watches. The loop only sets the list.
//!
//! What the kernel does not tell this user (another user's disk traffic,
//! descriptors and executable) is `None`, never zero.

use std::{
    collections::{HashMap, HashSet},
    fs,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    path::Path,
    rc::Rc,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

use calloop::channel::Sender;
use genoma_core::reactive::Signal;

pub const INTERVAL: Duration = Duration::from_secs(2);
/// No faster than this, whatever is asked.
const SHORTEST: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Process {
    pub pid: i32,
    pub parent: i32,
    pub uid: u32,
    /// The kernel's name for it, fifteen letters at most.
    pub name: String,
    /// The command line, its arguments apart; empty for a kernel thread.
    pub command: Vec<String>,
    pub exe: Option<String>,
    /// The kernel's letter: R, S, D, T, Z, I…
    pub state: char,
    pub kernel: bool,
    pub threads: u32,
    /// Ticks since the boot: with the pid, which process this is.
    pub started: u64,
    /// Processor time over the last interval, 1 being one whole core.
    pub cpu: f64,
    /// Bytes of its own: resident, less what it shares.
    pub memory: u64,
    /// Busy share of the graphics card, 0…1, its busiest engine's.
    pub gpu: Option<f64>,
    /// Bytes of video memory.
    pub vram: Option<u64>,
    /// Bytes a second, to and from the disks.
    pub read: Option<f64>,
    pub written: Option<f64>,
    /// Its place in the unified hierarchy.
    pub cgroup: String,
}

/// What a rate is measured against.
#[derive(Default)]
struct Before {
    started: u64,
    ticks: u64,
    io: Option<(u64, u64)>,
    /// Nanoseconds of each engine of each graphics client.
    engines: HashMap<Engine, u64>,
}

/// (device, client, engine)
type Engine = (String, u64, String);

/// Never changes while a process lives, except at an exec, which changes the
/// name too.
struct Kept {
    started: u64,
    name: String,
    command: Vec<String>,
    exe: Option<String>,
}

pub struct Sampler {
    before: HashMap<i32, Before>,
    kept: HashMap<i32, Kept>,
    at: Option<Instant>,
    page: u64,
    tick: f64,
}

struct Stat {
    name: String,
    state: char,
    parent: i32,
    flags: u64,
    ticks: u64,
    threads: u32,
    started: u64,
}

/// /proc/<pid>/stat. The name stands in parentheses and may hold any
/// character, parentheses and spaces too: it ends at the last one.
fn parse_stat(text: &str) -> Option<Stat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let name = text.get(open + 1..close)?.to_owned();
    let f: Vec<&str> = text.get(close + 1..)?.split_whitespace().collect();
    let n = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok());
    Some(Stat {
        name,
        state: f.first()?.chars().next()?,
        parent: f.get(1)?.parse().ok()?,
        flags: n(6)?,
        ticks: n(11)? + n(12)?,
        threads: n(17)? as u32,
        started: n(19)?,
    })
}

/// One descriptor's graphics client, from its fdinfo.
#[derive(Debug, Default, PartialEq)]
struct Client {
    device: String,
    id: u64,
    engines: Vec<(String, u64)>,
    vram: u64,
}

fn parse_fdinfo(text: &str) -> Option<Client> {
    let mut c = Client::default();
    let (mut id, mut memory, mut resident) = (None, None, None);
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let Some(key) = key.strip_prefix("drm-") else { continue };
        let value = value.trim();
        let mut words = value.split_whitespace();
        let number = words.next().and_then(|v| v.parse::<u64>().ok());
        let unit = match words.next() {
            Some("KiB") => 1 << 10,
            Some("MiB") => 1 << 20,
            _ => 1,
        };
        match key {
            "pdev" => c.device = value.to_owned(),
            "client-id" => id = number,
            _ if key.starts_with("engine-capacity-") => {}
            _ if key.starts_with("engine-") => {
                if let Some(ns) = number {
                    c.engines.push((key["engine-".len()..].to_owned(), ns));
                }
            }
            // amdgpu says "vram", i915 "local0", xe "vram0".
            _ => {
                let of = |prefix: &str| key.strip_prefix(prefix).is_some_and(|r| r.starts_with("vram") || r.starts_with("local"));
                let slot = if of("resident-") {
                    &mut resident
                } else if of("memory-") {
                    &mut memory
                } else {
                    continue;
                };
                if let Some(v) = number {
                    *slot = Some(slot.unwrap_or(0) + v * unit);
                }
            }
        }
    }
    c.id = id?;
    c.vram = resident.or(memory).unwrap_or(0);
    Some(c)
}

/// The graphics clients among a process's descriptors, each once; `None`
/// where the descriptors are not this user's to see.
fn clients(dir: &Path) -> Option<Vec<Client>> {
    let mut out: Vec<Client> = Vec::new();
    for fd in fs::read_dir(dir.join("fd")).ok()?.flatten() {
        let Ok(target) = fs::read_link(fd.path()) else { continue };
        if !target.starts_with("/dev/dri") {
            continue;
        }
        let Some(c) = fs::read_to_string(dir.join("fdinfo").join(fd.file_name())).ok().and_then(|t| parse_fdinfo(&t)) else { continue };
        if !out.iter().any(|o| o.id == c.id && o.device == c.device) {
            out.push(c);
        }
    }
    Some(out)
}

/// Bytes read from and written to storage, from /proc/<pid>/io.
fn parse_io(text: &str) -> Option<(u64, u64)> {
    let field = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)).and_then(|v| v.trim().parse().ok());
    Some((field("read_bytes:")?, field("write_bytes:")?))
}

const KERNEL_THREAD: u64 = 0x0020_0000; // PF_KTHREAD

impl Default for Sampler {
    fn default() -> Self {
        // SAFETY: plain questions to the C library.
        let ask = |name| unsafe { libc::sysconf(name) };
        Sampler {
            before: HashMap::new(),
            kept: HashMap::new(),
            at: None,
            page: ask(libc::_SC_PAGESIZE).max(1) as u64,
            tick: ask(libc::_SC_CLK_TCK).max(1) as f64,
        }
    }
}

impl Sampler {
    /// Every process, by pid. Rates are measured since the last reading: the
    /// first says none, rather than the average since each one's start.
    pub fn read(&mut self) -> Vec<Process> {
        let now = Instant::now();
        let seconds = self.at.map(|t| (now - t).as_secs_f64()).filter(|s| *s > 0.0);
        self.at = Some(now);
        let mut pids: Vec<i32> = fs::read_dir("/proc")
            .map(|d| d.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect())
            .unwrap_or_default();
        pids.sort_unstable();
        let mut before = HashMap::with_capacity(pids.len());
        // A descriptor passed from one process to another (the compositor's
        // clients do it) is one client in both: the first pid has it.
        let mut counted: HashSet<(String, u64)> = HashSet::new();
        let list = pids.iter().filter_map(|pid| self.one(*pid, seconds, &mut before, &mut counted)).collect();
        self.kept.retain(|pid, _| before.contains_key(pid));
        self.before = before;
        list
    }

    /// Forgets what rates are measured against: after a pause, the next
    /// reading starts afresh.
    pub fn rest(&mut self) {
        self.before.clear();
        self.at = None;
    }

    fn one(
        &mut self,
        pid: i32,
        seconds: Option<f64>,
        before: &mut HashMap<i32, Before>,
        counted: &mut HashSet<(String, u64)>,
    ) -> Option<Process> {
        let path = format!("/proc/{pid}");
        let dir = Path::new(&path);
        let stat = parse_stat(&String::from_utf8_lossy(&fs::read(dir.join("stat")).ok()?))?;
        let uid = fs::metadata(dir).ok()?.uid();
        let kernel = stat.flags & KERNEL_THREAD != 0;
        let last = self.before.get(&pid).filter(|b| b.started == stat.started);
        let since = seconds.filter(|_| last.is_some());

        let cpu = match (last, since) {
            (Some(b), Some(s)) => stat.ticks.saturating_sub(b.ticks) as f64 / self.tick / s,
            _ => 0.0,
        };
        let memory = fs::read_to_string(dir.join("statm"))
            .ok()
            .and_then(|t| {
                let mut f = t.split_whitespace().skip(1).map(|v| v.parse::<u64>().unwrap_or(0));
                Some(f.next()?.saturating_sub(f.next()?) * self.page)
            })
            .unwrap_or(0);

        let io = if kernel { None } else { fs::read_to_string(dir.join("io")).ok().and_then(|t| parse_io(&t)) };
        let rate = |now: u64, then: u64| since.map(|s| now.saturating_sub(then) as f64 / s).unwrap_or(0.0);
        let (read, written) = match (io, last.and_then(|b| b.io)) {
            (Some((r, w)), Some((r0, w0))) => (Some(rate(r, r0)), Some(rate(w, w0))),
            (Some(_), None) => (Some(0.0), Some(0.0)),
            _ => (None, None),
        };

        let mut engines = HashMap::new();
        let (mut gpu, mut vram) = (None, None);
        if !kernel && let Some(found) = clients(dir) {
            // Of each engine of each card, the clients' sum; the busiest is
            // the process's share.
            let mut busy: HashMap<(String, String), f64> = HashMap::new();
            let mut bytes = 0;
            for c in found {
                if !counted.insert((c.device.clone(), c.id)) {
                    continue;
                }
                bytes += c.vram;
                for (engine, ns) in c.engines {
                    let key = (c.device.clone(), c.id, engine);
                    if let (Some(s), Some(then)) = (since, last.and_then(|b| b.engines.get(&key))) {
                        *busy.entry((c.device.clone(), key.2.clone())).or_default() += ns.saturating_sub(*then) as f64 / 1e9 / s;
                    }
                    engines.insert(key, ns);
                }
            }
            gpu = Some(busy.into_values().fold(0.0, f64::max).min(1.0));
            vram = Some(bytes);
        }

        before.insert(pid, Before { started: stat.started, ticks: stat.ticks, io, engines });
        let kept = self.kept.entry(pid).and_modify(|k| {
            if k.started != stat.started || k.name != stat.name {
                *k = keep(dir, &stat, kernel);
            }
        });
        let kept = kept.or_insert_with(|| keep(dir, &stat, kernel));
        Some(Process {
            pid,
            parent: stat.parent,
            uid,
            name: stat.name,
            command: kept.command.clone(),
            exe: kept.exe.clone(),
            state: stat.state,
            kernel,
            threads: stat.threads,
            started: stat.started,
            cpu,
            memory,
            gpu,
            vram,
            read,
            written,
            // The unified hierarchy's line: "0::/user.slice/…". It moves: a
            // program is often put in its scope just after it starts.
            cgroup: fs::read_to_string(dir.join("cgroup"))
                .ok()
                .and_then(|t| t.lines().find_map(|l| l.strip_prefix("0::").map(str::to_owned)))
                .unwrap_or_default(),
        })
    }
}

fn keep(dir: &Path, stat: &Stat, kernel: bool) -> Kept {
    let command = if kernel {
        Vec::new()
    } else {
        let bytes = fs::read(dir.join("cmdline")).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim_end_matches('\0');
        if text.is_empty() { Vec::new() } else { text.split('\0').map(str::to_owned).collect() }
    };
    let exe = fs::read_link(dir.join("exe")).ok().map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_owned());
    Kept { started: stat.started, name: stat.name.clone(), command, exe }
}

/// Whether anything watches, and how often it wants a reading.
struct Asked {
    on: bool,
    interval: Duration,
}

pub struct Processes {
    /// Shared, not copied, by whoever reads it.
    pub list: Signal<Rc<Vec<Process>>>,
    asked: Arc<(Mutex<Asked>, Condvar)>,
}

impl Default for Processes {
    fn default() -> Self {
        Processes {
            list: Signal::new(Rc::default()),
            asked: Arc::new((Mutex::new(Asked { on: false, interval: INTERVAL }), Condvar::new())),
        }
    }
}

impl Processes {
    /// The thread that reads, parked until something watches; each list goes
    /// to `post`, for the loop to `apply`.
    pub fn start(&self, post: Sender<Vec<Process>>) {
        let asked = self.asked.clone();
        let run = move || {
            let mut sampler = Sampler::default();
            let (lock, changed) = &*asked;
            loop {
                let mut a = lock.lock().unwrap_or_else(|e| e.into_inner());
                if !a.on {
                    sampler.rest();
                    while !a.on {
                        a = changed.wait(a).unwrap_or_else(|e| e.into_inner());
                    }
                }
                let interval = a.interval;
                drop(a);
                // The first of a watch has no rates: a second follows soon.
                let first = sampler.at.is_none();
                if post.send(sampler.read()).is_err() {
                    break;
                }
                let wait = if first { SHORTEST } else { interval };
                let a = lock.lock().unwrap_or_else(|e| e.into_inner());
                if a.on {
                    let _ = changed.wait_timeout(a, wait);
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("processes".into()).spawn(run) {
            log::error!("processes: no thread to read with: {e}");
        }
    }

    pub fn apply(&self, list: Vec<Process>) {
        // One that was on its way when the watch ended.
        if self.asked.0.lock().unwrap_or_else(|e| e.into_inner()).on {
            self.list.set(Rc::new(list));
        }
    }

    /// Starts or stops the reading. Stopped, the list is let go.
    pub fn watch(&self, on: bool, interval: Option<Duration>) {
        let (lock, changed) = &*self.asked;
        {
            let mut a = lock.lock().unwrap_or_else(|e| e.into_inner());
            let interval = interval.unwrap_or(a.interval).max(SHORTEST);
            if a.on == on && a.interval == interval {
                return;
            }
            a.on = on;
            a.interval = interval;
        }
        changed.notify_all();
        if !on {
            self.list.set(Rc::default());
        }
    }

    /// Sends `signal` to the process `pid` that started at `started`. The
    /// kernel gives a pid again: the descriptor is taken first and the start
    /// checked after, so it is that process or none.
    pub fn signal(&self, pid: i32, started: u64, signal: i32) -> Result<(), String> {
        if pid <= 1 {
            return Err(format!("process {pid} is not to be signalled"));
        }
        // SAFETY: pidfd_open takes a pid and flags, and gives a descriptor
        // that is ours to close.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
        let now = fs::read(format!("/proc/{pid}/stat")).ok().and_then(|b| parse_stat(&String::from_utf8_lossy(&b)));
        if now.is_none_or(|s| s.started != started) {
            return Err("it has already ended".to_owned());
        }
        // SAFETY: the descriptor is open; no siginfo is given.
        let sent = unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), signal, std::ptr::null::<libc::siginfo_t>(), 0) };
        if sent < 0 { Err(std::io::Error::last_os_error().to_string()) } else { Ok(()) }
    }
}

/// Whose this process is.
pub fn uid() -> u32 {
    // SAFETY: getuid cannot fail.
    unsafe { libc::getuid() }
}

/// A signal by its name.
pub fn signal_number(name: &str) -> Option<i32> {
    Some(match name {
        "term" => libc::SIGTERM,
        "kill" => libc::SIGKILL,
        "stop" => libc::SIGSTOP,
        "continue" => libc::SIGCONT,
        "interrupt" => libc::SIGINT,
        "hangup" => libc::SIGHUP,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_with_parentheses_and_spaces() {
        let s = parse_stat("42 (a (b) c) S 7 42 42 0 -1 4194560 1 2 3 4 150 50 0 0 20 0 9 0 12345 1 2").unwrap();
        assert_eq!((s.name.as_str(), s.state, s.parent), ("a (b) c", 'S', 7));
        assert_eq!((s.flags, s.ticks, s.threads, s.started), (4194560, 200, 9, 12345));
    }

    #[test]
    fn a_graphics_client() {
        let c = parse_fdinfo(
            "pos:\t0\ndrm-driver:\tamdgpu\ndrm-client-id:\t122\ndrm-pdev:\t0000:03:00.0\ndrm-total-vram:\t9 KiB\n\
             drm-resident-vram:\t100 KiB\ndrm-memory-vram:\t90 KiB\ndrm-engine-gfx:\t43803043 ns\ndrm-engine-capacity-gfx:\t2\n",
        )
        .unwrap();
        assert_eq!(c, Client { device: "0000:03:00.0".into(), id: 122, engines: vec![("gfx".into(), 43803043)], vram: 100 << 10 });
        assert_eq!(parse_fdinfo("pos:\t0\nflags:\t02\n"), None);
    }

    #[test]
    fn this_process_at_work() {
        let mut s = Sampler::default();
        let me = std::process::id() as i32;
        let first = s.read();
        assert_eq!(first.iter().find(|p| p.pid == me).unwrap().cpu, 0.0);
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            std::hint::black_box(0);
        }
        let list = s.read();
        let p = list.iter().find(|p| p.pid == me).unwrap();
        assert!(p.cpu > 0.5, "a loop is most of a core: {}", p.cpu);
        assert!(p.memory > 0 && p.read.is_some() && !p.kernel && !p.command.is_empty() && p.exe.is_some());
    }

    #[test]
    fn a_signal_reaches_only_the_process_meant() {
        let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id() as i32;
        let started = parse_stat(&fs::read_to_string(format!("/proc/{pid}/stat")).unwrap()).unwrap().started;
        let p = Processes::default();
        assert!(p.signal(pid, started + 1, libc::SIGTERM).is_err());
        assert!(child.try_wait().unwrap().is_none());
        p.signal(pid, started, libc::SIGTERM).unwrap();
        assert!(!child.wait().unwrap().success());
        assert!(p.signal(1, 0, libc::SIGTERM).is_err());
    }
}
