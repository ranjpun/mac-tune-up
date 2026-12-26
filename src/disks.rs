use crate::{mac, recover, util::*};
use serde_json::{json, Value};
use std::fs;
use std::sync::Mutex;

static DISKS: Mutex<Vec<Value>> = Mutex::new(vec![]);
static SOURCE: Mutex<(String, String)> = Mutex::new((String::new(), String::new())); // (disk image, save folder) chosen in macOS dialogs

fn info(id: &str) -> Value {
    if !MAC { return serde_json::from_str(&run(1, "diskutil", &["json", id]).1).unwrap_or(Value::Null); }
    let t = format!("{}/di-{id}.plist", state_dir());
    let _ = fs::create_dir_all(state_dir());
    let (ok, o) = run(30, "/usr/sbin/diskutil", &["info", "-plist", id]);
    if !ok || fs::write(&t, o).is_err() { return Value::Null; }
    let (_, j) = run(10, "/usr/bin/plutil", &["-convert", "json", "-o", "-", &t]);
    let _ = fs::remove_file(&t);
    serde_json::from_str(&j).unwrap_or(Value::Null)
}
pub fn list() -> R<Value> {
    let (_, l) = run(30, "/usr/sbin/diskutil", &["list"]);
    let mut ids: Vec<String> = l.lines().filter_map(|x| x.split_whitespace().last()).filter(|x| x.starts_with("disk") && x[4..].chars().all(|c| c.is_ascii_digit() || c == 's')).map(s).collect();
    let mut seen = std::collections::HashSet::new();
    // "disk3s1s1" is the sealed snapshot of a volume that's already listed.
    ids.retain(|x| x[4..].matches('s').count() < 2 && seen.insert(x.clone()));
    stat(0.4, s("Reading drives"));
    let mut infos: Vec<Value> = vec![];
    for c in ids.chunks(8) { infos.extend(std::thread::scope(|sc| c.iter().map(|id| sc.spawn(move || info(id))).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap_or(Value::Null)).collect::<Vec<_>>())); }
    let mut v = vec![];
    for (id, d) in ids.iter().zip(infos) {
        if d.is_null() { continue; }
        let kind = txt(&d["Content"]);
        let small = d["TotalSize"].as_u64().or(d["Size"].as_u64()).unwrap_or(0);
        if kind == "EFI" || kind == "Apple_APFS" || txt(&d["BusProtocol"]) == "Disk Image" || kind.contains("Apple_APFS_Recovery") || kind.contains("Apple_APFS_ISC") { continue; }
        let name = txt(&d["VolumeName"]);
        if ["Preboot", "Recovery", "VM", "Update", "xART", "Hardware", "iSCPreboot"].contains(&name.as_str()) { continue; }
        let whole = d["WholeDisk"] == json!(true);
        v.push(json!({"id": id, "name": if name.is_empty() { txt(&d["MediaName"]) } else { name }, "whole": whole, "fs": txt(&d["FilesystemUserVisibleName"]), "kind": kind,
            "size": small, "free": d["APFSContainerFree"].as_u64().or(d["FreeSpace"].as_u64()).unwrap_or(0), "mount": txt(&d["MountPoint"]),
            "internal": d["Internal"] == json!(true) || d["RemovableMediaOrExternalDevice"] == json!(false), "virtual": d["VirtualOrPhysical"] == json!("Virtual"), "smart": txt(&d["SMARTStatus"]),
            "encrypted": d["Encryption"] == json!(true) || d["FileVault"] == json!(true), "ssd": d["SolidState"] == json!(true), "bus": txt(&d["BusProtocol"]),
            "parent": txt(&d["ParentWholeDisk"]), "stores": d["APFSPhysicalStores"].as_array().map(|a| a.iter().map(|x| txt(&x["APFSPhysicalStore"])).collect::<Vec<_>>()).unwrap_or_default()}));
    }
    *DISKS.lock().unwrap() = v.clone();
    Ok(json!(v))
}
fn find(id: &str) -> R<Value> { DISKS.lock().unwrap().iter().find(|d| d["id"] == id).cloned().ok_or(s("That disk isn't in the list. Refresh and try again.")) }
fn external(id: &str) -> R<Value> { let d = find(id)?; if d["internal"] != json!(false) { Err(s("This works only on external drives.")) } else { Ok(d) } }
pub fn external_volumes() -> Vec<Value> { DISKS.lock().unwrap().iter().filter(|d| d["internal"] == json!(false) && txt(&d["mount"]).starts_with("/Volumes/")).cloned().collect() }
pub fn mount_of(id: &str) -> R<String> { let d = external(id)?; let m = txt(&d["mount"]); if m.starts_with("/Volumes/") { Ok(m) } else { Err(s("Mount that drive first.")) } }

pub fn action(what: String, id: String) -> R<Value> {
    let d = if what == "verify" { find(&id)? } else { external(&id)? };
    let whole = d["whole"] == json!(true);
    let verb = match (what.as_str(), whole) { ("verify", true) => "verifyDisk", ("verify", false) => "verifyVolume", ("repair", false) => "repairVolume", ("mount", false) => "mount", ("mount", true) => "mountDisk", ("unmount", false) => "unmount", ("eject", _) => "eject", _ => return Err(s("Choose one of the volumes on that disk.")) };
    stat(0.3, format!("{} {}. This can take several minutes.", match what.as_str() { "verify" => "Checking", "repair" => "Repairing", "mount" => "Mounting", "eject" => "Ejecting", _ => "Unmounting" }, txt(&d["name"])));
    let (mut ok, mut out) = run(6 * 3600, "/usr/sbin/diskutil", &[verb, &id]);
    if !ok && ["verify", "repair"].contains(&what.as_str()) && (out.contains("root") || out.contains("-69877") || out.contains("privileges") || out.contains("not permitted")) {
        match admin("Mac Tune-up wants to check a disk.", &["/usr/sbin/diskutil", verb, &id]) { Ok(o) => { ok = true; out = o } Err(e) => out = e }
    }
    for l in out.lines().filter(|l| !l.trim().is_empty()).rev().take(8).collect::<Vec<_>>().into_iter().rev() { say(s(l.trim())); }
    logf(&format!("Disk {what} {}: {}", txt(&d["name"]), if ok { "finished" } else { "reported a problem" }));
    if ok { Ok(json!({"ok": true})) } else { Err(match what.as_str() { "verify" => s("The check reported a problem. Back up this disk before repairing it."), "eject" | "unmount" => s("The drive is in use. Close its files and try again."), _ => s("That didn't work. The details are below.") }) }
}

// ---------- recovery ----------
fn physical(d: &Value) -> Vec<String> {
    let base = |x: &str| x[..4].to_string() + &x[4..].split('s').next().unwrap().to_string();
    let st = strs(&d["stores"]);
    if st.is_empty() { vec![base(&txt(&d["id"]))] } else { st.iter().map(|x| base(x)).collect() }
}
pub fn choose(what: &str) -> R<Value> {
    let script = if what == "image" { "POSIX path of (choose file with prompt \"Choose a raw disk image (.img, .dd, .raw or an uncompressed .dmg)\")" } else if what == "move" { "POSIX path of (choose folder with prompt \"Choose a folder to move to the external drive\")" } else { "POSIX path of (choose folder with prompt \"Save recovered files on a different drive from the one being scanned\")" };
    let (ok, o) = run(3600, "/usr/bin/osascript", &["-e", script]);
    if !ok { return Ok(Value::Null); }
    let p = s(o.trim());
    let mut g = SOURCE.lock().unwrap();
    if what == "image" { g.0 = p.clone() } else if what == "save" { g.1 = p.clone() }
    Ok(json!(p))
}
pub fn recover_start(id: String, kinds: Vec<String>, image_only: bool) -> R<Value> {
    let (img, save) = SOURCE.lock().unwrap().clone();
    if save.is_empty() { return Err(s("Choose where to save first.")); }
    if disk(&save).0 < 6_000_000_000 && MAC { return Err(s("The place you chose needs at least 6 GB free.")); }
    let kinds: Vec<String> = kinds.into_iter().filter(|k| recover::KINDS.contains(&k.as_str())).collect();
    if kinds.is_empty() && !image_only { return Err(s("Choose at least one kind of file.")); }
    let mk = |dev: &str| -> R<String> {
        let o = format!("{}/{} {}", save.trim_end_matches('/'), if image_only { "Drive copy" } else { "Recovered" }, stamp("%Y-%m-%d %H%M%S"));
        fs::create_dir(&o).map_err(|e| format!("Couldn't create a folder there: {e}"))?;
        logf(&format!("{} {dev} into {o}", if image_only { "Copying" } else { "Recovering from" }));
        Ok(o)
    };
    if id == "image" {
        if img.is_empty() || image_only { return Err(s("Choose a disk image first.")); }
        let head = { use std::io::Read; let mut b = [0u8; 8]; let _ = fs::File::open(&img).and_then(|mut f| f.read(&mut b)); b };
        let size = fs::metadata(&img).map_err(|e| e.to_string())?.len();
        if &head[..4] == b"koly" || &head[..8] == b"encrcdsa" { return Err(s("That image is encrypted or compressed. Use a raw image.")); }
        let out = mk(&img)?;
        return recover::recover(&img, size, &out, &kinds, None, &|p, m| stat(p, m), &cancelled);
    }
    let d = external(&id)?;
    if d["encrypted"] == json!(true) { return Err(s("That drive is encrypted, so deleted files can't be read from it. Try a backup instead.")); }
    // Save location must be on different hardware.
    let (_, df) = run(20, "/bin/df", &["-P", &save]);
    let dev = df.lines().last().and_then(|l| l.split_whitespace().next()).unwrap_or("").trim_start_matches("/dev/").to_string();
    if !dev.starts_with("disk") { return Err(s("Choose a folder on this Mac or on another drive.")); }
    let sd = info(&dev);
    let stores = sd["APFSPhysicalStores"].as_array().map(|a| a.iter().map(|x| txt(&x["APFSPhysicalStore"])).collect::<Vec<_>>()).unwrap_or_default();
    let (a, b) = (physical(&json!({"id": dev, "stores": stores})), physical(&d));
    if a.iter().any(|x| b.contains(x)) { return Err(s("Save to a different drive. Writing to the drive you're recovering from can destroy the files you want back.")); }
    let stores = strs(&d["stores"]);
    let raw = stores.first().cloned().unwrap_or(id.clone());
    let size = if stores.is_empty() { d["size"].as_u64().unwrap_or(0) } else { info(&raw)["TotalSize"].as_u64().unwrap_or(0) };
    if size == 0 { return Err(s("macOS can't tell how big that drive is, so it can't be scanned.")); }
    if image_only && disk(&save).0 < size + 2_000_000_000 { return Err(format!("A full copy needs {} free there.", human(size))); }
    let out = mk(&id)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?.to_string_lossy().into_owned();
    let (prog, stop) = (out.clone() + "/progress.json", out.clone() + "/stop");
    let fin = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (f2, p2, s2) = (fin.clone(), prog.clone(), stop.clone());
    let th = std::thread::spawn(move || while !f2.load(std::sync::atomic::Ordering::Relaxed) {
        if let Some(v) = fs::read_to_string(&p2).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) { stat(v[0].as_f64().unwrap_or(0.0), txt(&v[1])); }
        if cancelled() { let _ = fs::write(&s2, ""); }
        std::thread::sleep(std::time::Duration::from_millis(700));
    });
    stat(0.0, s("Waiting for your password"));
    let r = admin("Mac Tune-up wants to read the drive to recover files. It won't write to it.",
        &[&exe, if image_only { "--image" } else { "--recover" }, &format!("/dev/r{raw}"), &size.to_string(), &out, &kinds.join(","), &unsafe { libc::getuid() }.to_string()]);
    fin.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = th.join();
    for f in [&prog, &stop] { let _ = fs::remove_file(f); }
    match r {
        Ok(o) => serde_json::from_str(o.trim()).map_err(|_| s("The scan ended without a result.")),
        Err(e) => { let _ = fs::remove_dir(&out); Err(if e.contains("ermitted") { s("macOS blocked access to the drive. Turn on Full Disk Access for Mac Tune-up in System Settings > Privacy & Security, then try again.") } else { e }) }
    }
}
/// Runs with administrator rights: reads the drive, writes only into the new folder.
pub fn privileged(a: &[String]) -> i32 {
    let (Some(uid), Ok(size)) = (a.get(6).and_then(|x| x.parse::<u32>().ok()), a.get(3).map(|x| x.as_str()).unwrap_or("").parse::<u64>()) else { return 2 };
    let (dev, out) = (&a[2], &a[4]);
    if !dev.starts_with("/dev/rdisk") || !(out.contains("/Recovered ") || out.contains("/Drive copy ")) || fs::symlink_metadata(out).map(|m| !m.is_dir()).unwrap_or(true) { return 2; }
    let (prog, stop) = (out.clone() + "/progress.json", out.clone() + "/stop");
    let p = |x: f64, m: String| { let t = prog.clone() + ".t"; let _ = fs::write(&t, json!([x, m]).to_string()).and_then(|_| fs::rename(&t, &prog)); };
    let c = || fs::metadata(&stop).is_ok();
    let r = if a[1] == "--image" { recover::image(dev, size, out, uid, &p, &c) } else { recover::recover(dev, size, out, &a[5].split(',').map(s).collect::<Vec<_>>(), Some(uid), &p, &c) };
    match r { Ok(v) => { println!("{v}"); 0 } Err(e) => { eprintln!("{e}"); 1 } }
}
pub fn reveal(p: &str) { let _ = mac::open(p); }
