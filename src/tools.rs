use crate::{clean, mac, util::*};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::sync::Mutex;

fn num(t: &str) -> f64 { t.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit() || *c == '.').collect::<String>().parse().unwrap_or(0.0) }

// ---------- memory ----------
pub fn memory() -> Value {
    let (_, a) = run(10, "/usr/sbin/sysctl", &["-n", "hw.memsize", "kern.memorystatus_vm_pressure_level", "vm.swapusage"]);
    let l: Vec<&str> = a.lines().collect();
    let (_, q) = run(10, "/usr/bin/memory_pressure", &["-Q"]);
    let free = q.lines().find(|l| l.contains("free percentage")).and_then(|l| l.rsplit_once(':')).map(|x| num(x.1)).unwrap_or(-1.0);
    let swap = l.get(2).and_then(|x| x.split("used = ").nth(1)).map(|x| num(x) * 1048576.0).unwrap_or(0.0);
    json!({"total": l.first().map(|x| num(x)).unwrap_or(0.0), "level": l.get(1).map(|x| num(x)).unwrap_or(1.0), "free": free, "swap": swap})
}

#[derive(Clone, Default)]
struct App { name: String, path: String, pid: i32, bytes: u64, cpu: f64 }
static APPS: Mutex<Vec<App>> = Mutex::new(vec![]);
const KEEP: [&str; 9] = ["Claude", "Mac Tune-up", "Terminal", "iTerm", "Finder", "F-Secure", "Microsoft Defender", "Backup and Sync", "Time Machine"];

fn list_apps() -> Vec<App> {
    let (_, out) = run(20, "/bin/ps", &["-axo", "pid=,rss=,pcpu=,comm="]);
    let mut m: BTreeMap<String, App> = BTreeMap::new();
    for l in out.lines() {
        let mut it = l.split_whitespace();
        let (Some(pid), Some(rss), Some(cpu)) = (it.next(), it.next(), it.next()) else { continue };
        let Some(i) = l.find('/') else { continue };
        let comm = &l[i..];
        let Some(e) = comm.find(".app/") else { continue };
        let path = &comm[..e + 4];
        if path.starts_with("/System/") || path.starts_with("/usr/") || path.starts_with("/Library/") { continue; }
        let a = m.entry(s(path)).or_default();
        a.path = s(path);
        a.name = path.rsplit('/').next().unwrap().trim_end_matches(".app").to_string();
        a.bytes += num(rss) as u64 * 1024;
        a.cpu += num(cpu);
        let rest = &comm[e + 5..];
        if rest.starts_with("Contents/MacOS/") && !rest.contains(".app/") && (a.pid == 0) { a.pid = pid.parse().unwrap_or(0); }
    }
    let mut v: Vec<App> = m.into_values().filter(|a| a.pid > 0).collect();
    v.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    v
}
pub fn apps() -> R<Value> {
    let v = list_apps();
    let r: Vec<Value> = v.iter().enumerate().filter(|x| x.1.bytes > 60_000_000).map(|(i, a)| {
        let keep = KEEP.iter().any(|k| a.name.starts_with(k));
        json!({"id": i, "name": a.name, "bytes": a.bytes, "cpu": a.cpu, "keep": keep, "suggest": !keep && a.cpu < 1.0 && a.bytes > 300_000_000})
    }).collect();
    *APPS.lock().unwrap() = v;
    Ok(json!({"apps": r, "mem": memory()}))
}
pub fn free_memory(ids: Vec<u64>, relaunch: bool) -> R<Value> {
    let v: Vec<App> = { let a = APPS.lock().unwrap(); ids.iter().filter_map(|i| a.get(*i as usize).cloned()).collect() };
    let before = memory();
    let current = list_apps();
    for (i, a) in v.iter().enumerate() {
        check()?;
        stat(i as f64 / v.len() as f64, format!("Closing {}", a.name));
        if KEEP.iter().any(|k| a.name.starts_with(k)) || !current.iter().any(|c| c.pid == a.pid && c.path == a.path) { continue; }
        if !mac::terminate(a.pid) { say(format!("{} didn't accept the request to quit.", a.name)); continue; }
        let mut gone = false;
        for _ in 0..40 {
            if unsafe { libc::kill(a.pid, 0) } != 0 { gone = true; break; }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        if !gone { say(format!("{} is still open. It may be asking you to save something.", a.name)); continue; }
        if relaunch { run(30, "/usr/bin/open", &["-g", &a.path]); }
        say(format!("{} {} (was using about {})", if relaunch { "Restarted" } else { "Closed" }, a.name, human(a.bytes)));
        logf(&format!("{} {} to free memory", if relaunch { "Restarted" } else { "Closed" }, a.name));
    }
    if MAC { std::thread::sleep(std::time::Duration::from_secs(4)); }
    Ok(json!({"before": before, "after": memory()}))
}

// ---------- background helpers ----------
const HELPERS: [(&str, &str); 12] = [
    ("com.adobe.AdobeCreativeCloud", "Adobe Creative Cloud at login. Open it yourself when needed."),
    ("com.adobe.ccxprocess", "Adobe start-screen content and plug-in panels."),
    ("com.avid.avidlink", "Avid Link. Needed only when managing Avid products."),
    ("com.citrix.ReceiverHelper", "Citrix helper. Keep it if you use Citrix for work."),
    ("com.citrix.ServiceRecords", "Citrix service records. Keep it if you use Citrix for work."),
    ("com.citrix.safariadapter", "Citrix in Safari. Keep it if you use Citrix for work."),
    ("com.logi.ghub", "Logitech G HUB. Keep it if you have a Logitech gaming device."),
    ("com.philandro.anydesk.Frontend", "AnyDesk at login. Keep it if you connect to this Mac remotely."),
    ("com.spotify.webhelper", "Spotify web helper."),
    ("com.valvesoftware.steamclean", "Steam clean-up helper."),
    ("com.valvesoftware.steam.ipctool", "Steam helper."),
    ("com.epicgames.launcher", "Epic Games launcher at login."),
];
pub fn helpers() -> R<Value> {
    let mut have = vec![];
    for b in [root() + "/Library/LaunchAgents", home() + "/Library/LaunchAgents"] {
        have.extend(fs::read_dir(b).map(|r| r.flatten().filter_map(|e| e.file_name().into_string().ok()).filter_map(|n| n.strip_suffix(".plist").map(s)).collect::<Vec<_>>()).unwrap_or_default());
    }
    have.sort();
    have.dedup();
    let off = strs(&load()["disabled"]);
    let opt: Vec<Value> = HELPERS.iter().filter(|h| have.iter().any(|x| x == h.0)).map(|h| json!({"id": h.0, "note": h.1, "on": !off.iter().any(|o| o == h.0)})).collect();
    let rest: Vec<&String> = have.iter().filter(|x| !x.starts_with("com.apple.") && !x.starts_with("local.mactuneup") && !HELPERS.iter().any(|h| h.0 == x.as_str())).collect();
    Ok(json!({"optional": opt, "others": rest}))
}
pub fn helper(id: String, on: bool) -> R<Value> {
    if !HELPERS.iter().any(|h| h.0 == id) { return Err(s("That helper can't be changed here.")); }
    let t = format!("gui/{}/{id}", unsafe { libc::getuid() });
    let (ok, out) = run(20, "/bin/launchctl", &[if on { "enable" } else { "disable" }, &t]);
    if !ok { return Err(format!("macOS refused: {}", out.trim())); }
    if !on { run(20, "/bin/launchctl", &["bootout", &t]); }
    update(|v| { let mut d = strs(&v["disabled"]); d.retain(|x| *x != id); if !on { d.push(id.clone()) } v["disabled"] = json!(d); })?;
    logf(&format!("Turned {} background helper {id}", if on { "on" } else { "off" }));
    helpers()
}

// ---------- maintenance ----------
const LSREG: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
pub fn maintain(ids: Vec<String>) -> R<Value> {
    for (i, id) in ids.iter().enumerate() {
        check()?;
        let p = i as f64 / ids.len() as f64;
        let (name, r): (&str, R<String>) = match id.as_str() {
            "verify" => { stat(p, s("Checking the startup disk. The Mac may pause for a moment.")); let (ok, o) = run(3600, "/usr/sbin/diskutil", &["verifyVolume", "/"]);
                ("Startup disk check", if ok { Ok(s("no problems found")) } else { Err(o.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it reported a problem").to_string()) }) }
            "openwith" => { stat(p, s("Rebuilding the Open With menu")); let (ok, o) = run(900, LSREG, &["-gc", "-r", "-domain", "local", "-domain", "user", "-domain", "system"]);
                ("Open With menu", if ok { Ok(s("rebuilt")) } else { Err(o) }) }
            "quicklook" => { stat(p, s("Resetting Quick Look previews")); run(60, "/usr/bin/qlmanage", &["-r"]); let (ok, o) = run(60, "/usr/bin/qlmanage", &["-r", "cache"]);
                ("Quick Look previews", if ok { Ok(s("reset")) } else { Err(o) }) }
            "finder" => { stat(p, s("Restarting Finder and the Dock")); for a in ["Finder", "Dock", "SystemUIServer"] { run(20, "/usr/bin/killall", &[a]); }
                ("Finder, Dock and menu bar", Ok(s("restarted"))) }
            "dns" => { stat(p, s("Clearing saved network addresses")); run(20, "/usr/bin/dscacheutil", &["-flushcache"]);
                ("Network address cache", admin("Mac Tune-up wants to clear saved network addresses.", &["/usr/bin/killall", "-HUP", "mDNSResponder"]).map(|_| s("cleared"))) }
            "spotlight" => { stat(p, s("Rebuilding the Spotlight index")); ("Spotlight", admin("Mac Tune-up wants to rebuild the Spotlight search index.", &["/usr/bin/mdutil", "-E", "/"]).map(|_| s("rebuilding in the background; search may be incomplete for a few hours"))) }
            _ => continue,
        };
        match r { Ok(x) => { say(format!("{name}: {x}.")); logf(&format!("Maintenance: {name}, {x}")); } Err(e) => say(format!("{name}: couldn't finish. {}", e.trim())) }
    }
    Ok(json!(true))
}

// ---------- hidden settings ----------
// (id, label, note, domain, key, type, value when on, app to restart)
const G: &str = "NSGlobalDomain";
const F: &str = "com.apple.finder";
const D: &str = "com.apple.dock";
const SETTINGS: [(&str, &str, &str, &str, &str, &str, &str, &str); 14] = [
    ("anim", "Skip window-opening animations", "Speed", G, "NSAutomaticWindowAnimationsEnabled", "-bool", "false", ""),
    ("dockdelay", "Show a hidden Dock without delay", "Speed", D, "autohide-delay", "-float", "0", "Dock"),
    ("docktime", "Faster Dock sliding", "Speed", D, "autohide-time-modifier", "-float", "0.25", "Dock"),
    ("scale", "Simple minimise effect", "Speed", D, "mineffect", "-string", "scale", "Dock"),
    ("recents", "Hide recent apps in the Dock", "Speed", D, "show-recents", "-bool", "false", "Dock"),
    ("hidden", "Show hidden files", "Finder", F, "AppleShowAllFiles", "-bool", "true", "Finder"),
    ("ext", "Show all filename extensions", "Finder", G, "AppleShowAllExtensions", "-bool", "true", "Finder"),
    ("path", "Show the path bar", "Finder", F, "ShowPathbar", "-bool", "true", "Finder"),
    ("status", "Show the status bar (with free space)", "Finder", F, "ShowStatusBar", "-bool", "true", "Finder"),
    ("extdisk", "Show external drives on the Desktop", "Finder", F, "ShowExternalHardDrivesOnDesktop", "-bool", "true", "Finder"),
    ("dsnet", "Don't leave .DS_Store files on network drives", "Finder", "com.apple.desktopservices", "DSDontWriteNetworkStores", "-bool", "true", ""),
    ("shadow", "Window screenshots without a shadow", "Screenshots", "com.apple.screencapture", "disable-shadow", "-bool", "true", ""),
    ("jpg", "Save screenshots as smaller JPEG files", "Screenshots", "com.apple.screencapture", "type", "-string", "jpg", ""),
    ("savepanel", "Open the full Save window every time", "Finder", G, "NSNavPanelExpandedStateForSaveMode", "-bool", "true", ""),
];
fn read_default(d: &str, k: &str) -> Option<String> { let (ok, o) = run(10, "/usr/bin/defaults", &["read", d, k]); ok.then(|| s(o.trim())) }
fn same(a: &str, want: &str) -> bool { match want { "true" => a == "1", "false" => a == "0", w => a == w || (a.parse::<f64>().is_ok() && a.parse::<f64>() == w.parse::<f64>()) } }
pub fn settings() -> R<Value> {
    let saved = load();
    Ok(SETTINGS.iter().map(|x| json!({"id": x.0, "label": x.1, "group": x.2, "on": read_default(x.3, x.4).map(|v| same(&v, x.6)).unwrap_or(false), "ours": saved["settings"].get(x.0).is_some()})).collect())
}
pub fn setting(id: String, on: bool) -> R<Value> {
    let x = SETTINGS.iter().find(|x| x.0 == id).ok_or("Unknown setting.")?;
    let cur = read_default(x.3, x.4);
    let old = load()["settings"].get(&id).cloned();
    let (ok, o) = if on {
        if old.is_none() { update(|v| v["settings"][&id] = json!(cur))?; }
        run(10, "/usr/bin/defaults", &["write", x.3, x.4, x.5, x.6])
    } else {
        // Put back exactly what was there before this program changed it; otherwise macOS's default.
        let r = match old.as_ref().and_then(|v| v.as_str()) {
            Some(v) if !same(v, x.6) => run(10, "/usr/bin/defaults", &["write", x.3, x.4, x.5, match (x.5, v) { ("-bool", "1") => "true", ("-bool", "0") => "false", _ => v }]),
            _ => run(10, "/usr/bin/defaults", &["delete", x.3, x.4]),
        };
        update(|v| { v["settings"].as_object_mut().map(|m| m.remove(&id)); })?;
        r
    };
    if !ok { return Err(format!("macOS refused: {}", o.trim())); }
    if !x.7.is_empty() { run(10, "/usr/bin/killall", &[x.7]); }
    logf(&format!("Setting {}: {}", if on { "on" } else { "off" }, x.1));
    settings()
}

// ---------- moving big folders to an external drive ----------
fn movable(p: &str) -> R<()> {
    let h = home() + "/";
    let no = |m: &str| Err(format!("That folder can't be moved: {m}."));
    let Some(rel) = p.strip_prefix(&h) else { return no("it isn't inside your home folder") };
    if rel.is_empty() || rel.split('/').any(|x| x == ".." || x.is_empty()) { return no("it isn't inside your home folder"); }
    let m = fs::symlink_metadata(p).map_err(|e| e.to_string())?;
    if m.file_type().is_symlink() { return no("it has already been moved"); }
    if !m.is_dir() { return no("it isn't a folder"); }
    let top = rel.split('/').next().unwrap();
    if ["Library", "Applications", ".ssh", ".Trash"].contains(&top) { return no("macOS and apps need it on the internal disk"); }
    if ["Desktop", "Documents"].contains(&top) { return no("iCloud can manage it, and needs it on the internal disk"); }
    if ["Movies", "Music", "Pictures", "Downloads", "Public", ".config", ".local", ".cache"].contains(&rel) { return no("macOS needs that folder itself. Choose a folder inside it"); }
    let lib = |x: &str| [".photoslibrary", ".musiclibrary", ".tvlibrary"].iter().any(|e| x.contains(e));
    if lib(rel) || subdirs(p).iter().any(|x| lib(x)) { return no("it holds a media library. Move the library in Finder, then open its app while holding Option"); }
    Ok(())
}
fn manifest(b: &str) -> R<BTreeMap<String, String>> {
    let (mut o, mut err) = (BTreeMap::new(), None);
    let mut buf = vec![0u8; 1 << 20];
    walk(b, &mut |p, m| {
        let rel = p.strip_prefix(b).unwrap().to_string_lossy().into_owned();
        let v = if m.file_type().is_symlink() { fs::read_link(p).map(|t| format!("link {}", t.display())) } else if m.is_file() {
            fs::File::open(p).and_then(|mut f| { let mut h = Sha256::new(); loop { let n = f.read(&mut buf)?; if n == 0 { break } h.update(&buf[..n]); }
                let fork = fs::metadata(p.join("..namedfork/rsrc")).map(|m| m.len()).unwrap_or(0);
                Ok(format!("{} {fork} {:x}", m.len(), h.finalize())) })
        } else { Err(std::io::Error::other("it contains a special file that can't be moved")) };
        match v { Ok(v) => { o.insert(rel, v); } Err(e) => err = Some(format!("{}: {e}", p.display())) }
    });
    err.map_or(Ok(o), Err)
}
fn copy_verified(a: &str, b: &str) -> R<()> {
    fs::create_dir_all(std::path::Path::new(b).parent().unwrap()).map_err(|e| format!("Couldn't write to the drive: {e}"))?;
    stat(0.2, s("Copying"));
    let ok = if MAC { run(7 * 86400, "/usr/bin/ditto", &[a, b]) } else { let o = std::process::Command::new("cp").args(["-a", a, b]).output().unwrap(); (o.status.success(), String::new()) };
    if std::env::var("TU_CORRUPT").is_ok() && !MAC { fs::write(s(b) + "/extra", "x").unwrap(); }
    if !ok.0 { return Err(format!("Copying failed: {}", ok.1.trim())); }
    stat(0.7, s("Comparing every file"));
    if manifest(a)? != manifest(b)? { return Err(format!("The copy doesn't match, so nothing was changed. The unfinished copy is at {b}")); }
    Ok(())
}
pub fn move_out(src: String, vol: String) -> R<Value> {
    let src = src.trim_end_matches('/').to_string();
    if MAC && !run(20, "/usr/sbin/diskutil", &["info", &vol]).1.contains("APFS") { return Err(s("Moving folders needs a drive in APFS format, so nothing is lost in the copy.")); }
    movable(&src)?;
    let (n, free) = (used(&src), disk(&vol).0);
    if (free as f64) < n as f64 * 1.1 + 5e9 && MAC { return Err(s("The drive doesn't have enough free space.")); }
    if let Some(w) = clean::anyone_using(&src)? { return Err(format!("{w} is using that folder. Quit it and try again.")); }
    let shared = format!("{vol}/Users/Shared");
    let base = if fs::metadata(&shared).is_ok() { shared } else { vol.clone() } + "/Moved from this Mac/";
    let dst = base + &src[home().len() + 1..];
    let aside = src.clone() + ".original";
    for p in [&dst, &aside] { if fs::symlink_metadata(p).is_ok() { return Err(format!("{p} already exists. Rename it first.")); } }
    copy_verified(&src, &dst)?;
    fs::rename(&src, &aside).map_err(|e| e.to_string())?;
    if let Err(e) = std::os::unix::fs::symlink(&dst, &src) { let _ = fs::rename(&aside, &src); return Err(e.to_string()); }
    update(|v| v["moved"].as_array_mut().unwrap().push(json!({"from": src, "to": dst, "aside": aside, "bytes": n})))?;
    logf(&format!("Moved {src} to {dst}"));
    Ok(json!({"moved": tilde(&src), "bytes": n}))
}
fn moved(i: usize) -> R<Value> { load()["moved"].get(i).cloned().ok_or(s("That folder isn't in the list any more.")) }
pub fn delete_original(i: usize) -> R<Value> {
    let m = moved(i)?;
    let (from, to, aside) = (txt(&m["from"]), txt(&m["to"]), txt(&m["aside"]));
    if !aside.ends_with(".original") || fs::read_link(&from).map(|x| x.to_string_lossy() != to.as_str()).unwrap_or(true) { return Err(s("The link has changed, so the original was kept.")); }
    stat(0.3, s("Checking the drive's copy once more"));
    let (a, b) = (manifest(&aside)?, manifest(&to)?);
    if a.is_empty() || a.keys().any(|k| !b.contains_key(k)) { return Err(s("The drive's copy is missing files, so the original was kept.")); }
    fs::remove_dir_all(&aside).map_err(|e| e.to_string())?;
    logf(&format!("Deleted original {aside}"));
    Ok(json!(true))
}
pub fn bring_back(i: usize) -> R<Value> {
    let m = moved(i)?;
    let (from, to) = (txt(&m["from"]), txt(&m["to"]));
    if fs::metadata(&to).is_err() { return Err(s("Connect the drive first.")); }
    if fs::read_link(&from).map(|x| x.to_string_lossy() != to.as_str()).unwrap_or(true) { return Err(s("The link has changed, so nothing was touched.")); }
    if MAC && disk(&home()).0 < used(&to) + 10_000_000_000 { return Err(s("The Mac doesn't have enough free space to bring it back.")); }
    let tmp = from.clone() + ".returning";
    if fs::symlink_metadata(&tmp).is_ok() { return Err(format!("{tmp} is left from an earlier attempt. Remove it first.")); }
    copy_verified(&to, &tmp)?;
    fs::remove_file(&from).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &from).map_err(|e| e.to_string())?;
    update(|v| { v["moved"].as_array_mut().unwrap().retain(|x| x["from"] != m["from"]); })?;
    logf(&format!("Brought back {from}"));
    Ok(json!(true))
}
pub fn show_at_home(vol: String) -> R<Value> {
    let l = format!("{}/{}", home(), vol.rsplit('/').next().unwrap());
    if fs::symlink_metadata(&l).is_err() { std::os::unix::fs::symlink(&vol, &l).map_err(|e| e.to_string())?; }
    setting(s("extdisk"), true)?;
    Ok(json!(true))
}

// ---------- uninstall ----------
static INST: Mutex<Vec<(String, String)>> = Mutex::new(vec![]);
const OWN: [&str; 16] = ["com.adobe.", "com.f-secure", "com.withsecure", "com.citrix", "com.parallels", "com.avid", "com.waves", "com.izotope", "com.native-instruments", "com.microsoft.wdav", "com.microsoft.dlp", "com.paceap", "com.logi", "com.symantec", "com.mcafee", "com.crowdstrike"];
pub fn installed() -> R<Value> {
    let (mut v, mut out) = (vec![], vec![]);
    for b in [root() + "/Applications", home() + "/Applications"] {
        let l: Vec<String> = subdirs(&b).into_iter().filter(|n| n.ends_with(".app")).collect();
        for (i, n) in l.iter().enumerate() {
            check()?;
            stat(i as f64 / l.len() as f64, format!("Reading {n}"));
            let p = format!("{b}/{n}");
            let (ok, id) = run(10, "/usr/bin/plutil", &["-extract", "CFBundleIdentifier", "raw", "-o", "-", &format!("{p}/Contents/Info.plist")]);
            let id = s(id.trim());
            if !ok || id.starts_with("com.apple.") || id == "local.mactuneup" || !id.contains('.') || id.contains('/') { continue; }
            out.push(json!({"id": v.len(), "name": n.trim_end_matches(".app"), "own": OWN.iter().any(|o| id.starts_with(o)), "last": fs::metadata(&p).map(|m| m.atime()).unwrap_or(0)}));
            v.push((p, id));
        }
    }
    *INST.lock().unwrap() = v;
    Ok(json!(out))
}
fn leftovers(id: &str) -> Vec<String> {
    let l = home() + "/Library/";
    [format!("Caches/{id}"), format!("Preferences/{id}.plist"), format!("Application Support/{id}"), format!("Saved Application State/{id}.savedState"),
     format!("HTTPStorages/{id}"), format!("WebKit/{id}"), format!("Logs/{id}")].iter().map(|x| l.clone() + x).filter(|p| fs::symlink_metadata(p).is_ok()).collect()
}
pub fn uninstall_preview(i: usize) -> R<Value> {
    let (p, id) = INST.lock().unwrap().get(i).cloned().ok_or("Scan again first.")?;
    let mut v = vec![p]; v.extend(leftovers(&id));
    Ok(json!(v.iter().map(|x| tilde(x)).collect::<Vec<_>>()))
}
pub fn uninstall(i: usize) -> R<Value> {
    let (p, id) = INST.lock().unwrap().get(i).cloned().ok_or("Scan again first.")?;
    if OWN.iter().any(|o| id.starts_with(o)) { return Err(s("Use this app's own uninstaller.")); }
    if list_apps().iter().any(|a| a.path == p) { return Err(s("That app is open. Quit it first.")); }
    mac::trash(&p).map_err(|e| format!("macOS wouldn't move the app to the Trash ({e}). Drag it there in Finder."))?;
    for x in leftovers(&id) { match mac::trash(&x) { Ok(_) => say(format!("Moved to Trash: {}", tilde(&x))), Err(e) => say(format!("Left in place: {} ({e})", tilde(&x))) } }
    logf(&format!("Uninstalled to Trash: {p}"));
    Ok(json!(true))
}

// ---------- health ----------
pub fn health() -> R<Value> {
    let mut v = vec![];
    let mut add = |name: &str, ok: Option<bool>, t: String| v.push(json!({"name": name, "ok": ok, "text": t}));
    let (f, t) = disk(&home());
    add("Disk space", Some(f > 25_000_000_000 && f * 10 > t), format!("{} free of {}", human(f), human(t)));
    let m = memory();
    let l = m["level"].as_f64().unwrap_or(1.0);
    add("Memory", Some(l < 2.0), format!("{}, {} on disk as overflow", if l < 2.0 { "Comfortable" } else if l < 4.0 { "Under pressure" } else { "Critical" }, human(m["swap"].as_f64().unwrap_or(0.0) as u64)));
    stat(0.3, s("Checking the internal disk"));
    let (_, d) = run(30, "/usr/sbin/diskutil", &["info", "disk0"]);
    if let Some(x) = d.lines().find_map(|l| l.trim().strip_prefix("SMART Status:")) { let x = x.trim(); add("Disk hardware", (x == "Verified").then_some(true).or((x == "Failing").then_some(false)), s(if x == "Verified" { "No failure reported" } else { x })); }
    stat(0.5, s("Checking the battery"));
    let (_, b) = run(60, "/usr/sbin/system_profiler", &["SPPowerDataType"]);
    let g = |k: &str| b.lines().find_map(|l| l.trim().strip_prefix(k)).map(|x| s(x.trim()));
    if let Some(c) = g("Condition:") { add("Battery", Some(c == "Normal"), format!("{c}{}", g("Cycle Count:").map(|x| format!(", {x} charge cycles")).unwrap_or_default())); }
    for (n, cmd, a, good) in [("System protection", "/usr/bin/csrutil", vec!["status"], "enabled"), ("App checking (Gatekeeper)", "/usr/sbin/spctl", vec!["--status"], "assessments enabled"), ("Disk encryption (FileVault)", "/usr/bin/fdesetup", vec!["status"], "FileVault is On")] {
        let (_, o) = run(20, cmd, &a);
        if !o.trim().is_empty() { let k = o.contains(good); add(n, Some(k), s(if k { "On" } else { "Off" })); }
    }
    Ok(json!(v))
}

// ---------- watching free space ----------
const LABEL: &str = "local.mactuneup.watch";
fn tops() -> Value {
    let (l, r) = (home() + "/Library", root() + "/Library");
    let mut ps = vec![];
    for b in [l.clone() + "/Caches", l.clone() + "/Application Support", l + "/Developer", r.clone() + "/Application Support", r.clone() + "/Caches", r + "/Updates", home() + "/.cache", home() + "/.local/share"] {
        ps.extend(subdirs(&b).iter().map(|n| format!("{b}/{n}")));
    }
    Value::Object(measure(ps).into_iter().filter(|x| x.1 > 50_000_000).map(|(p, n)| (p, json!(n))).collect())
}
pub fn space_log() -> Value { fs::read_to_string(state_dir() + "/space.json").ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({"points": [], "events": []})) }
pub fn watch_once() {
    let mut s_ = space_log();
    let (free, _) = disk(&home());
    let swap = memory()["swap"].as_f64().unwrap_or(0.0) as u64;
    let base = s_["base_free"].as_u64().unwrap_or(0);
    let old = s_["base_tops"].clone();
    let dropped = base > free + 5_000_000_000;
    if dropped || base == 0 || now() > s_["base_time"].as_u64().unwrap_or(0) + 7 * 86400 || free > base + 5_000_000_000 {
        let t = tops();
        if dropped {
            let mut why: Vec<(u64, String)> = t.as_object().unwrap().iter().filter_map(|(k, v)| { let d = v.as_u64()?.saturating_sub(old[k].as_u64().unwrap_or(0)); (d > 300_000_000).then(|| (d, format!("{} grew by {}", tilde(k), human(d)))) }).collect();
            let sw = s_["base_swap"].as_u64().unwrap_or(0);
            if swap > sw + 500_000_000 { why.push((swap - sw, format!("Memory overflow (swap) grew by {}", human(swap - sw)))); }
            let n = clean::snapshots().len();
            if n > 0 { why.push((0, format!("{n} Time Machine snapshots are stored on this Mac"))); }
            why.sort_by(|a, b| b.0.cmp(&a.0));
            let why: Vec<String> = why.into_iter().take(6).map(|x| x.1).collect();
            s_["events"].as_array_mut().unwrap().push(json!({"t": now(), "from": base, "to": free, "why": why}));
            mac::notify(&format!("Free space fell from {} to {}. {}", human(base), human(free), why.first().cloned().unwrap_or(s("Open Mac Tune-up for details."))));
        }
        s_["base_free"] = json!(free); s_["base_swap"] = json!(swap); s_["base_time"] = json!(now()); s_["base_tops"] = t;
    }
    if load()["autocare"] == json!(true) && free < 20_000_000_000 {
        let n = clean::auto_clean();
        if n > 100_000_000 { logf(&format!("Automatic care cleared {} of old caches", human(n))); mac::notify(&format!("Space was low, so {} of old caches was cleared.", human(n))); }
    }
    let p = s_["points"].as_array_mut().unwrap();
    p.push(json!([now(), free, swap]));
    let cut = p.len().saturating_sub(1500);
    p.drain(..cut);
    let _ = fs::create_dir_all(state_dir());
    let _ = fs::write(state_dir() + "/space.tmp", s_.to_string()).and_then(|_| fs::rename(state_dir() + "/space.tmp", state_dir() + "/space.json"));
}
pub fn set_watch(on: bool, auto: bool) -> R<Value> {
    let p = format!("{}/Library/LaunchAgents/{LABEL}.plist", home());
    let uid = format!("gui/{}", unsafe { libc::getuid() });
    run(20, "/bin/launchctl", &["bootout", &format!("{uid}/{LABEL}")]);
    if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?.to_string_lossy().into_owned();
        if exe.contains("/AppTranslocation/") { return Err(s("Move Mac Tune-up to your Applications folder first, then turn this on.")); }
        let esc = exe.replace('&', "&amp;").replace('<', "&lt;");
        fs::create_dir_all(home() + "/Library/LaunchAgents").map_err(|e| e.to_string())?;
        fs::write(&p, format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>Label</key><string>{LABEL}</string><key>ProgramArguments</key><array><string>{esc}</string><string>--watch</string></array><key>RunAtLoad</key><true/><key>StartInterval</key><integer>3600</integer><key>ProcessType</key><string>Background</string><key>LowPriorityIO</key><true/><key>AssociatedBundleIdentifiers</key><string>local.mactuneup</string></dict></plist>\n")).map_err(|e| e.to_string())?;
        let (ok, o) = run(20, "/bin/launchctl", &["bootstrap", &uid, &p]);
        if !ok { return Err(format!("macOS refused: {}", o.trim())); }
    } else { let _ = fs::remove_file(&p); }
    update(|v| { v["watch"] = json!(on); v["autocare"] = json!(on && auto); })?;
    logf(if on { "Space watch turned on" } else { "Space watch turned off" });
    Ok(json!(true))
}
