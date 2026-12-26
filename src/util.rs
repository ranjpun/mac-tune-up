use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, SystemTime};

pub type R<T> = Result<T, String>;
pub const MAC: bool = cfg!(target_os = "macos");

pub fn env(k: &str, d: String) -> String {
    // Test overrides exist only in the Linux test build.
    if MAC { d } else { std::env::var(k).unwrap_or(d) }
}
pub fn home() -> String { env("TU_HOME", std::env::var("HOME").unwrap_or_default()) }
pub fn root() -> String { env("TU_ROOT", String::new()) }
pub fn state_dir() -> String { env("TU_STATE", home() + "/Library/Application Support/MacTuneup") }
pub fn s(x: &str) -> String { x.to_string() }
pub fn tilde(p: &str) -> String { p.replacen(&home(), "~", 1) }

/// Runs a fixed macOS tool directly, never through a shell. Returns (succeeded, output).
pub fn run(secs: u64, cmd: &str, args: &[&str]) -> (bool, String) {
    if !MAC {
        let name = format!("{} {}", cmd.rsplit('/').next().unwrap(), args.join(" ")).replace('/', "_");
        let t = fs::read_to_string(env("TU_FAKE", s("/nonexistent")) + "/" + &name);
        return (t.is_ok(), t.unwrap_or_default());
    }
    let child = Command::new(cmd).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let child = match child { Ok(c) => c, Err(e) => return (false, e.to_string()) };
    let pid = child.id() as i32;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(child.wait_with_output()); });
    match rx.recv_timeout(Duration::from_secs(secs)) {
        Ok(Ok(o)) => (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))),
        Ok(Err(e)) => (false, e.to_string()),
        Err(_) => { unsafe { libc::kill(pid, libc::SIGKILL); } (false, s("It took too long.")) }
    }
}

/// macOS shows its own password window; this program never sees the password.
pub fn admin(why: &str, args: &[&str]) -> R<String> {
    let mut a = vec!["-e", "on run argv", "-e", "set c to \"\"", "-e", "repeat with x in (items 2 thru -1 of argv)",
        "-e", "set c to c & quoted form of (x as text) & \" \"", "-e", "end repeat",
        "-e", "do shell script c with prompt (item 1 of argv) with administrator privileges", "-e", "end run", why];
    a.extend_from_slice(args);
    let (ok, out) = run(7 * 86400, "/usr/bin/osascript", &a);
    if ok { Ok(out) } else if out.contains("-128") { Err(s("Cancelled at the password window.")) } else { Err(out.trim().to_string()) }
}

pub fn human(n: u64) -> String {
    let f = n as f64;
    if f >= 1e12 { format!("{:.2} TB", f / 1e12) } else if f >= 1e9 { format!("{:.1} GB", f / 1e9) }
    else if f >= 1e6 { format!("{:.0} MB", f / 1e6) } else { format!("{:.0} KB", f / 1e3) }
}

pub fn disk(p: &str) -> (u64, u64) {
    let c = std::ffi::CString::new(p).unwrap_or_default();
    unsafe {
        let mut v: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut v) != 0 { return (0, 0); }
        (v.f_bavail as u64 * v.f_frsize as u64, v.f_blocks as u64 * v.f_frsize as u64)
    }
}

// ---- saved state ----
static ST: Mutex<()> = Mutex::new(());
pub fn load() -> Value {
    let d = state_dir();
    let mut v = json!({"disabled": [], "moved": [], "settings": {}, "watch": false, "autocare": false});
    for f in ["/state.json", "/state2.json"] {
        if let Some(Value::Object(o)) = fs::read_to_string(d.clone() + f).ok().and_then(|t| serde_json::from_str(&t).ok()) {
            for (k, x) in o { v[k] = x; }
        }
    }
    v
}
pub fn update(f: impl FnOnce(&mut Value)) -> R<()> {
    let _g = ST.lock().unwrap_or_else(|e| e.into_inner());
    let mut v = load();
    f(&mut v);
    let d = state_dir();
    let e = |e: std::io::Error| format!("Couldn't save settings: {e}");
    fs::create_dir_all(&d).map_err(e)?;
    fs::write(d.clone() + "/state2.tmp", v.to_string()).map_err(e)?;
    fs::rename(d.clone() + "/state2.tmp", d + "/state2.json").map_err(e)
}

pub fn now() -> u64 { SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() }
pub fn stamp(fmt: &str) -> String {
    unsafe {
        let t = now() as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        let mut b = [0u8; 64];
        let f = std::ffi::CString::new(fmt).unwrap();
        let n = libc::strftime(b.as_mut_ptr() as *mut _, 64, f.as_ptr(), &tm);
        String::from_utf8_lossy(&b[..n]).into_owned()
    }
}
pub fn logf(m: &str) {
    let d = state_dir();
    let _ = fs::create_dir_all(&d);
    if let Ok(mut f) = fs::OpenOptions::new().append(true).create(true).open(d + "/history.txt") {
        let _ = writeln!(f, "{}\t{}", stamp("%Y-%m-%d %H:%M"), m);
    }
}

// ---- walking folders ----
#[cfg(target_os = "macos")]
pub fn dataless(m: &Metadata) -> bool { use std::os::macos::fs::MetadataExt as M; M::st_flags(m) & 0x4000_0000 != 0 }
#[cfg(not(target_os = "macos"))]
pub fn dataless(_: &Metadata) -> bool { false }

/// Visits everything below `p` that isn't a folder. Never follows links, never leaves the
/// disk it started on, never enters cloud-only folders (that would download them).
pub fn walk(p: &str, f: &mut dyn FnMut(&Path, &Metadata)) {
    let m = match fs::symlink_metadata(p) { Ok(m) if m.is_dir() => m, _ => return };
    let dev = m.dev();
    let mut todo = vec![std::path::PathBuf::from(p)];
    while let Some(d) = todo.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                if m.dev() == dev && !dataless(&m) { todo.push(e.path()); }
            } else { f(&e.path(), &m); }
        }
    }
}
pub fn used(p: &str) -> u64 {
    let (mut t, mut seen) = (0, HashSet::new());
    walk(p, &mut |_, m| if m.nlink() == 1 || seen.insert(m.ino()) { t += m.blocks() * 512 });
    t
}
pub fn subdirs(p: &str) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(p).map(|r| r.flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default();
    v.sort();
    v
}
/// Sizes of several folders at once, biggest first.
pub fn measure(ps: Vec<String>) -> Vec<(String, u64)> {
    let q = Mutex::new(ps);
    let out = Mutex::new(vec![]);
    std::thread::scope(|sc| for _ in 0..6 {
        sc.spawn(|| loop {
            let Some(p) = q.lock().unwrap().pop() else { break };
            let n = used(&p);
            out.lock().unwrap().push((p, n));
        });
    });
    let mut v = out.into_inner().unwrap();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v
}

// ---- one job at a time ----
#[derive(Default)]
pub struct JobState { pub name: String, pub status: String, pub pct: f64, pub lines: Vec<String>, pub done: bool, pub err: String, pub result: Value, pub cancel: bool, pub live: bool }
pub static JOB: Mutex<JobState> = Mutex::new(JobState { name: String::new(), status: String::new(), pct: 0.0, lines: vec![], done: true, err: String::new(), result: Value::Null, cancel: false, live: false });
pub fn jl() -> std::sync::MutexGuard<'static, JobState> { JOB.lock().unwrap_or_else(|e| e.into_inner()) }
pub fn say(m: String) { jl().lines.push(m) }
pub fn stat(p: f64, m: String) { let mut j = jl(); j.pct = p; j.status = m; }
pub fn cancelled() -> bool { jl().cancel }
pub fn check() -> R<()> { if cancelled() { Err(s("Stopped.")) } else { Ok(()) } }

pub fn start(name: &str, f: impl FnOnce() -> R<Value> + Send + 'static) -> R<Value> {
    let mut j = jl();
    if !j.done { return Err(s("Something is already running. Wait for it to finish.")); }
    *j = JobState { name: s(name), status: s("Working…"), live: true, ..Default::default() };
    drop(j);
    std::thread::spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
            .unwrap_or_else(|_| Err(s("Something unexpected happened, so this stopped.")));
        let mut j = jl();
        match r { Ok(v) => j.result = v, Err(e) => j.err = e }
        j.done = true;
    });
    Ok(json!(true))
}
pub fn job_json() -> Value {
    let j = jl();
    json!({"name": j.name, "status": j.status, "pct": j.pct, "lines": j.lines, "done": j.done, "err": j.err, "result": j.result, "live": j.live})
}
pub fn strs(v: &Value) -> Vec<String> { v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(s)).collect()).unwrap_or_default() }
pub fn txt(v: &Value) -> String { v.as_str().unwrap_or("").to_string() }
