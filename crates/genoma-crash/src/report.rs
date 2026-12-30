//! The report as it is read.

use std::fmt;

#[derive(Default)]
pub(crate) struct Report {
    pub program: String,
    pub version: String,
    /// Seconds since 1970.
    pub when: i64,
    pub up: Option<u64>,
    pub what: String,
    pub facts: Vec<(String, String)>,
    pub backtrace: String,
    pub log: String,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut head = String::new();
        let mut line = |name: &str, value: &str| head.push_str(&format!("{name:<12}{value}\n"));
        line("program", &format!("{} {}", self.program, self.version));
        line("when", &local(self.when, "%Y-%m-%d %H:%M:%S %z"));
        if let Some(up) = self.up {
            line("after", &format!("{} h {} min {} s", up / 3600, up / 60 % 60, up % 60));
        }
        line("system", &system());
        for (name, value) in &self.facts {
            line(name, value);
        }
        let text = format!(
            "Crash report\n\
             Read it before you send it to anyone: the log lines are as the program\n\
             wrote them. It was sent nowhere.\n\n\
             {head}\n== What happened\n{}\n\n== Backtrace\n{}\n\n== Last log lines\n{}\n",
            self.what,
            self.backtrace.trim_end(),
            self.log.trim_end(),
        );
        f.write_str(&homeless(&text))
    }
}

/// The home directory as `~`: it has the person's name in it.
pub(crate) fn homeless(text: &str) -> String {
    match std::env::home_dir().and_then(|h| h.to_str().map(str::to_owned)) {
        Some(home) if home.len() > 1 => text.replace(&home, "~"),
        _ => text.to_owned(),
    }
}

/// When, as a file's name says it.
pub(crate) fn stamp(when: i64) -> String {
    local(when, "%Y%m%d-%H%M%S")
}

fn local(when: i64, format: &str) -> String {
    let format = std::ffi::CString::new(format).expect("no NUL");
    let mut out = [0u8; 64];
    // SAFETY: tm is plain data localtime_r fills; strftime writes at most
    // the length given and says how much.
    let n = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let when = when as libc::time_t;
        if libc::localtime_r(&when, &mut tm).is_null() {
            return when.to_string();
        }
        libc::strftime(out.as_mut_ptr().cast(), out.len(), format.as_ptr(), &tm)
    };
    String::from_utf8_lossy(&out[..n]).into_owned()
}

fn system() -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = release.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).unwrap_or("Linux").trim_matches('"').to_owned();
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    format!("{name}, Linux {}, {}", kernel.trim(), std::env::consts::ARCH)
}
