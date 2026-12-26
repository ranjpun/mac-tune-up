use crate::{mac, util::*};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Mutex;

#[derive(Clone)]
pub struct Item { pub label: String, pub path: String, pub note: &'static str, pub days: u64, pub safe: bool, pub trash: bool, pub bytes: u64, pub base: String, pub all: bool }
/// The window can only name things the last scan found, by number.
static FOUND: Mutex<Vec<Item>> = Mutex::new(vec![]);

const APPLE: [&str; 8] = ["GeoServices", "CloudKit", "FamilyCircle", "familycircled", "PassKit", "TemporaryItems", "Animoji", "Maps"];

/// Unsaved work that some apps keep inside their cache folders.
pub fn precious(rel: &str) -> bool {
    let l = rel.to_lowercase();
    ["recover", "autosave", "auto-save", "unsaved", "backup"].iter().any(|x| l.contains(x))
        || [".indd", ".idml", ".idlk", ".psd", ".psb", ".ai", ".prproj", ".aep", ".docx", ".xlsx", ".pptx", ".pages", ".numbers", ".key", ".logicx"].iter().any(|x| l.ends_with(x))
}
fn ok_to_clear(it: &Item, p: &Path, m: &fs::Metadata, floor: u64) -> bool {
    let days = it.days.max(floor);
    (it.all || !precious(&p.to_string_lossy()[it.path.len()..])) && (days == 0 || (m.mtime().max(0) as u64) < now() - days * 86400)
}

fn candidates(h: String) -> Vec<Item> {
    let base = h.clone();
    let mut v = vec![];
    let mut add = |label: String, path: String, note, days, safe| v.push(Item { label, path, note, days, safe, trash: false, bytes: 0, base: base.clone(), all: false });
    let c = h.clone() + "/Library/Caches";
    for n in subdirs(&c) {
        let l = n.to_lowercase();
        if n.starts_with("com.apple.") || APPLE.contains(&n.as_str()) || l.contains("claude") || l.contains("anthropic") { continue; }
        add(format!("{n} cache"), format!("{c}/{n}"), "The app rebuilds this when it needs it", 0, true);
    }
    add(s("Python package cache"), h.clone() + "/.cache/uv", "Downloaded again if needed", 0, true);
    add(s("npm package cache"), h.clone() + "/.npm/_cacache", "Downloaded again if needed", 0, true);
    add(s("Gradle cache"), h.clone() + "/.gradle/caches", "Downloaded again if needed", 0, true);
    add(s("Xcode build data"), h.clone() + "/Library/Developer/Xcode/DerivedData", "Rebuilt by Xcode", 0, true);
    add(s("Xcode device support"), h.clone() + "/Library/Developer/Xcode/iOS DeviceSupport", "Older than 90 days; returns when you connect that device", 90, false);
    for n in ["Media Cache", "Media Cache Files", "Peak Files"] {
        add(format!("Adobe video {}", n.to_lowercase()), format!("{h}/Library/Application Support/Adobe/Common/{n}"), "Older than 30 days; Premiere rebuilds it", 30, true);
    }
    add(s("Old app logs"), h + "/Library/Logs", "Older than 14 days", 14, true);
    v
}

/// User folders on an external drive that holds its own macOS or home folders.
fn homes_on(vol: &str) -> Vec<String> { subdirs(&format!("{vol}/Users")).into_iter().filter(|n| n != "Shared" && !n.starts_with('.')).map(|n| format!("{vol}/Users/{n}")).filter(|p| fs::metadata(format!("{p}/Library")).is_ok()).collect() }
fn not_backup(vol: &str) -> R<()> {
    let tm = fs::read_dir(vol).map(|d| d.flatten().any(|e| { let n = e.file_name().to_string_lossy().into_owned(); n == "Backups.backupdb" || n.ends_with(".backup") || n.ends_with(".previous") || n.ends_with(".inprogress") || n.ends_with(".sparsebundle") })).unwrap_or(false);
    if tm { Err(s("That drive holds Time Machine backups, so it's left alone. Manage its space in Time Machine settings.")) } else { Ok(()) }
}

pub fn scan(vol: Option<String>) -> R<Value> {
    let all = match &vol {
        None => candidates(home()),
        Some(v) => {
            not_backup(v)?;
            let mut a: Vec<Item> = homes_on(v).into_iter().flat_map(|h| { let who = h.rsplit('/').next().unwrap().to_string(); candidates(h).into_iter().map(move |mut i| { i.label = format!("{} ({who})", i.label); i }) }).collect();
            a.push(Item { label: s("This drive's Trash"), path: format!("{v}/.Trashes/{}", unsafe { libc::getuid() }), note: "Files you already put in the Trash. Clearing deletes them for good", days: 0, safe: false, trash: false, bytes: 0, base: v.clone(), all: true });
            a
        }
    };
    let (n, mut out) = (all.len(), vec![]);
    for (i, mut it) in all.into_iter().enumerate() {
        check()?;
        stat(i as f64 / n as f64, format!("Measuring {}", it.label));
        let mut b = 0;
        walk(&it.path, &mut |p, m| if ok_to_clear(&it, p, m, 0) { b += m.blocks() * 512 });
        it.bytes = b;
        if b >= 10_000_000 { out.push(it); }
    }
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    if let Some(rd) = vol.is_none().then(|| fs::read_dir(home() + "/Downloads").ok()).flatten() {
        for e in rd.flatten() {
            let (Ok(m), Ok(n)) = (e.metadata(), e.file_name().into_string()) else { continue };
            let l = n.to_lowercase();
            if m.is_file() && (l.ends_with(".dmg") || l.ends_with(".pkg")) && m.len() > 50_000_000 && (m.mtime() as u64) < now() - 60 * 86400 {
                out.push(Item { label: n.clone(), path: format!("{}/Downloads/{n}", home()), note: "Old installer in Downloads; goes to the Trash", days: 0, safe: false, trash: true, bytes: m.blocks() * 512, base: home(), all: false });
            }
        }
    }
    let r = out.iter().enumerate().map(|(i, x)| json!({"id": i, "label": x.label, "note": x.note, "bytes": x.bytes, "safe": x.safe})).collect();
    *FOUND.lock().unwrap() = out;
    Ok(r)
}

/// Which program has each file open.
fn open_files() -> R<HashMap<String, String>> {
    let (_, out) = run(120, "/usr/sbin/lsof", &["-n", "-P", "-w", "-Fcn"]);
    if MAC && !out.contains("\nn/") { return Err(s("macOS didn't say which files are in use, so nothing was cleared.")); }
    let (mut m, mut c) = (HashMap::new(), "");
    for l in out.lines() {
        if let Some(x) = l.strip_prefix('c') { c = x } else if l.starts_with("n/") { m.insert(s(&l[1..]), s(c)); }
    }
    Ok(m)
}
fn user_of(m: &HashMap<String, String>, p: &str) -> Option<String> {
    let q = s(p) + "/";
    m.iter().find(|(f, c)| (f.as_str() == p || f.starts_with(&q)) && c.as_str() != "Finder" && !c.starts_with("md")).map(|x| x.1.clone())
}
pub fn anyone_using(p: &str) -> R<Option<String>> { Ok(user_of(&open_files()?, p)) }

fn wipe(it: &Item, floor: u64) -> R<u64> {
    let h = it.base.clone();
    let odd = || s("it points somewhere unexpected");
    let real = fs::canonicalize(&it.path).map_err(|_| odd())?;
    let rh = fs::canonicalize(&h).map_err(|_| odd())?;
    let rel = it.path.strip_prefix(&h).ok_or_else(odd)?;
    if real != rh.join(rel.trim_start_matches('/')) || rel.matches('/').count() < 2 { return Err(odd()); }
    let mut freed = 0;
    walk(&it.path, &mut |p, m| if ok_to_clear(it, p, m, floor) && fs::remove_file(p).is_ok() && m.nlink() == 1 { freed += m.blocks() * 512 });
    fn prune(p: &Path) {
        if let Ok(rd) = fs::read_dir(p) {
            for e in rd.flatten() {
                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) { prune(&e.path()); let _ = fs::remove_dir(e.path()); }
            }
        }
    }
    prune(Path::new(&it.path)); // remove_dir only succeeds on empty folders
    Ok(freed)
}

pub fn clean(ids: Vec<u64>) -> R<Value> {
    let items: Vec<Item> = { let f = FOUND.lock().unwrap(); ids.iter().filter_map(|i| f.get(*i as usize).cloned()).collect() };
    FOUND.lock().unwrap().clear();
    let on = items.first().map(|x| x.base.clone()).unwrap_or(home());
    let before = disk(&on).0;
    stat(0.0, s("Checking which files are in use"));
    let open = open_files()?;
    let mut total = 0;
    for (i, it) in items.iter().enumerate() {
        if cancelled() { break; }
        stat(i as f64 / items.len() as f64, format!("Clearing {}", it.label));
        if let Some(w) = user_of(&open, &it.path) { say(format!("Skipped {}: {w} is using it. Quit it, then scan again.", it.label)); continue; }
        if it.trash {
            match mac::trash(&it.path) {
                Ok(_) => { say(format!("Moved {} to the Trash ({}; freed when you empty it)", it.label, human(it.bytes))); logf(&format!("Moved to Trash: {}", it.path)); }
                Err(e) => say(format!("Skipped {}: {e}", it.label)),
            }
            continue;
        }
        match wipe(it, 0) {
            Ok(n) => { total += n; say(format!("Cleared {}: {}", it.label, human(n))); logf(&format!("Cleared {} from {}", human(n), it.label)); }
            Err(e) => say(format!("Skipped {}: {e}", it.label)),
        }
    }
    if MAC { std::thread::sleep(std::time::Duration::from_secs(3)); }
    Ok(json!({"cleared": total, "before": before, "after": disk(&on).0}))
}

/// Automatic care: only the always-safe list, only files untouched for 30 days, only when space is low.
pub fn auto_clean() -> u64 {
    let Ok(open) = open_files() else { return 0 };
    candidates(home()).iter().filter(|i| i.safe && user_of(&open, &i.path).is_none()).filter_map(|i| wipe(i, 30).ok()).sum()
}

// ---- what fills the disk ----
pub fn full_access() -> bool { !MAC || fs::File::open(home() + "/Library/Application Support/com.apple.TCC/TCC.db").is_ok() }

pub fn old_versions() -> Vec<String> {
    let mut g: HashMap<String, Vec<String>> = HashMap::new();
    for n in subdirs(&(root() + "/Applications")) {
        if let Some((a, y)) = n.rsplit_once(' ') {
            if y.len() == 4 && y.starts_with("20") && y.chars().all(|c| c.is_ascii_digit()) { g.entry(s(a)).or_default().push(n.clone()); }
        }
    }
    let mut o: Vec<String> = g.into_values().flat_map(|mut v| { v.sort(); v.pop(); v }).collect();
    o.sort();
    o
}

pub fn report_drive(v: String) -> R<Value> {
    let mut bases = vec![v.clone(), format!("{v}/Users/Shared")];
    let hs = homes_on(&v);
    for h in &hs { bases.push(h.clone()); bases.push(format!("{h}/Library")); }
    let skip: Vec<String> = [format!("{v}/Users"), format!("{v}/Volumes"), format!("{v}/dev")].into_iter().chain(hs.iter().map(|h| format!("{h}/Library"))).collect();
    let mut big = vec![];
    for (i, b) in bases.iter().enumerate() {
        check()?;
        stat(i as f64 / bases.len() as f64, format!("Measuring {b}"));
        big.extend(measure(subdirs(b).iter().map(|n| format!("{b}/{n}")).filter(|p| !skip.contains(p) && !hs.contains(p)).collect()).into_iter().filter(|x| x.1 >= 200_000_000));
    }
    big.sort_by(|a, b| b.1.cmp(&a.1));
    big.truncate(40);
    let n = v.len() + 1;
    Ok(json!({"big": big.iter().map(|(p, b)| json!({"path": p, "name": &p[n..], "bytes": b})).collect::<Vec<_>>(), "hints": [], "full": true, "snapshots": []}))
}

pub fn report() -> R<Value> {
    let (h, r, full) = (home(), root(), full_access());
    let lib = h.clone() + "/Library";
    let skip: Vec<String> = ["", "/Application Support", "/CloudStorage", "/Mobile Documents", "/Containers", "/Group Containers"].iter().map(|x| lib.clone() + x)
        .chain([h.clone() + "/.local", r.clone() + "/Library/Application Support", r.clone() + "/Library/Audio"]).collect();
    let mut bases = vec![h.clone(), lib.clone(), lib.clone() + "/Application Support", h.clone() + "/.local/share",
        r.clone() + "/Library", r.clone() + "/Library/Application Support", r.clone() + "/Library/Audio", r.clone() + "/Applications"];
    if full { bases.push(lib.clone() + "/Containers"); bases.push(lib.clone() + "/Group Containers"); }
    let mut big = vec![];
    for (i, b) in bases.iter().enumerate() {
        check()?;
        stat(i as f64 / bases.len() as f64, format!("Measuring {}", tilde(b)));
        big.extend(measure(subdirs(b).iter().map(|n| format!("{b}/{n}")).filter(|p| !skip.contains(p)).collect()).into_iter().filter(|x| x.1 >= 500_000_000));
    }
    big.sort_by(|a, b| b.1.cmp(&a.1));
    big.truncate(40);
    let mut hints = vec![];
    let mut hint = |p: String, name: &str, note: &str| { let n = used(&p); if n > 200_000_000 { hints.push(json!({"name": name, "note": note, "bytes": n})) } };
    for n in old_versions() { hint(format!("{r}/Applications/{n}"), &n, "A newer version is installed. Remove this one with its own uninstaller or Creative Cloud."); }
    hint(lib.clone() + "/Application Support/MobileSync/Backup", "iPhone and iPad backups", "Manage them in Finder with the device connected.");
    hint(h.clone() + "/.local/share/containers/podman", "Podman virtual machine", "If you don't use Podman, run: podman machine rm");
    hint(lib.clone() + "/Containers/com.docker.docker", "Docker", "In Docker Desktop, use Troubleshoot > Clean / Purge data.");
    hint(lib + "/Developer/CoreSimulator", "Xcode simulators", "In Xcode, open Settings > Components.");
    for n in subdirs(&(r.clone() + "/Applications")).iter().filter(|n| n.starts_with("Install macOS")) { hint(format!("{r}/Applications/{n}"), n, "Leftover macOS installer. You can move it to the Trash."); }
    Ok(json!({"big": big.iter().map(|(p, n)| json!({"path": p, "name": tilde(p), "bytes": n})).collect::<Vec<_>>(), "hints": hints, "full": full, "snapshots": snapshots()}))
}

pub fn snapshots() -> Vec<String> {
    let (_, out) = run(60, "/usr/bin/tmutil", &["listlocalsnapshots", "/"]);
    out.lines().filter_map(|l| l.trim().strip_prefix("com.apple.TimeMachine.")).filter_map(|x| x.get(..17))
        .filter(|x| x.chars().all(|c| c.is_ascii_digit() || c == '-')).map(s).collect()
}
pub fn delete_snapshots() -> R<Value> {
    let before = disk(&home()).0;
    for d in snapshots() { stat(0.3, format!("Deleting snapshot {d}")); run(600, "/usr/bin/tmutil", &["deletelocalsnapshots", &d]); }
    for d in snapshots() { admin("Mac Tune-up wants to delete a Time Machine snapshot stored on this Mac.", &["/usr/bin/tmutil", "deletelocalsnapshots", &d])?; }
    logf("Deleted Time Machine snapshots stored on this Mac");
    std::thread::sleep(std::time::Duration::from_secs(2));
    let after = disk(&home()).0;
    Ok(json!({"cleared": after.saturating_sub(before), "before": before, "after": after}))
}
