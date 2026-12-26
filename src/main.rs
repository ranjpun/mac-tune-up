mod clean; mod disks; mod mac; mod recover; mod tools; mod update; mod util;
use serde_json::{json, Value};
use util::*;

pub const UI: &str = include_str!("ui.html");

/// Everything the window can ask for. Anything slow runs as a job.
pub fn call(op: &str, a: &Value) -> Value {
    let ids = || a["ids"].as_array().map(|v| v.iter().filter_map(|x| x.as_u64()).collect::<Vec<_>>()).unwrap_or_default();
    let i = a["i"].as_u64().unwrap_or(u64::MAX) as usize;
    let t = |k: &str| txt(&a[k]);
    let on = a["on"] == json!(true);
    let r: R<Value> = match op {
        "state" => { let (f, tot) = disk(&home()); let v = load(); Ok(json!({"free": f, "total": tot, "full": clean::full_access(), "watch": v["watch"], "autocare": v["autocare"], "autoupdate": v["noupdate"] != json!(true), "moved": v["moved"].as_array().map(|m| m.iter().map(|x| json!({"name": tilde(&txt(&x["from"])), "there": std::fs::metadata(txt(&x["to"])).is_ok(), "original": std::fs::symlink_metadata(txt(&x["aside"])).is_ok(), "bytes": x["bytes"]})).collect::<Vec<_>>()), "version": env!("CARGO_PKG_VERSION")})) }
        "job" => Ok(job_json()),
        "updatecheck" => { update::check(a["force"] == json!(true)); Ok(json!(true)) }
        "updateinfo" => Ok(update::info()),
        "updateauto" => util::update(|v| v["noupdate"] = json!(!on)).map(|_| json!(true)),
        "cancel" => { jl().cancel = true; Ok(json!(true)) }
        "space" => { let mut l = tools::space_log(); if let Some(o) = l.as_object_mut() { o.remove("base_tops"); } Ok(l) }
        "history" => Ok(json!(std::fs::read_to_string(state_dir() + "/history.txt").unwrap_or_default().lines().rev().take(300).collect::<Vec<_>>())),
        "memory" => start("memory", tools::apps),
        "health" => start("health", tools::health),
        "scan" => { let v = t("vol"); start("scan", move || clean::scan(if v.is_empty() { None } else { Some(disks::mount_of(&v)?) })) }
        "clean" => { let v = ids(); start("clean", move || clean::clean(v)) }
        "report" => { let v = t("vol"); start("report", move || if v.is_empty() { clean::report() } else { clean::report_drive(disks::mount_of(&v)?) }) }
        "snapshots" => start("snapshots", clean::delete_snapshots),
        "freemem" => { let v = ids(); let k = a["relaunch"] == json!(true); start("freemem", move || tools::free_memory(v, k)) }
        "helpers" => start("helpers", tools::helpers),
        "helper" => { let k = t("id"); start("helpers", move || tools::helper(k, on)) }
        "maintain" => { let v = strs(&a["ids"]); start("maintain", move || tools::maintain(v)) }
        "settings" => start("settings", tools::settings),
        "setting" => { let k = t("id"); start("settings", move || tools::setting(k, on)) }
        "disks" => start("disks", disks::list),
        "diskaction" => { let (w, d) = (t("what"), t("id")); start("diskaction", move || disks::action(w, d)) }
        "choose" => { let w = t("what"); start("choose", move || disks::choose(&w)) }
        "recover" => { let (d, k, im) = (t("id"), strs(&a["kinds"]), a["image"] == json!(true)); start("recover", move || disks::recover_start(d, k, im)) }
        "volumes" => Ok(json!(disks::external_volumes())),
        "move" => { let (p, d) = (t("path"), t("id")); start("move", move || tools::move_out(p, disks::mount_of(&d)?)) }
        "deloriginal" => start("deloriginal", move || tools::delete_original(i)),
        "back" => start("back", move || tools::bring_back(i)),
        "athome" => { let d = t("id"); start("athome", move || tools::show_at_home(disks::mount_of(&d)?)) }
        "installed" => start("installed", tools::installed),
        "unpreview" => tools::uninstall_preview(i),
        "uninstall" => start("uninstall", move || tools::uninstall(i)),
        "watch" => { let c = a["auto"] == json!(true); start("watch", move || tools::set_watch(on, c)) }
        "reveal" => { let p = t("path"); std::thread::spawn(move || disks::reveal(&p)); Ok(json!(true)) }
        "open" => { let p = match t("what").as_str() { "fda" => "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles", "login" => "x-apple.systempreferences:com.apple.LoginItems-Settings.extension", "diskutil" => "/System/Applications/Utilities/Disk Utility.app", "update" => update::PAGE, "tm" => "/System/Applications/Time Machine.app", "trash" => "TRASH", _ => "" };
            if p == "TRASH" { let h = home() + "/.Trash"; std::thread::spawn(move || disks::reveal(&h)); } else if !p.is_empty() { std::thread::spawn(move || disks::reveal(p)); } Ok(json!(true)) }
        _ => Err(s("Unknown request.")),
    };
    match r { Ok(v) => json!({"ok": v}), Err(e) => json!({"err": e}) }
}

#[cfg(target_os = "macos")]
fn ui() { mac::window() }
/// Test build only: the same screens in a browser.
#[cfg(not(target_os = "macos"))]
fn ui() {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:8123").unwrap();
    for c in l.incoming() {
        let mut c = c.unwrap();
        let mut b = vec![0u8; 1 << 16];
        let mut n = c.read(&mut b).unwrap_or(0);
        if b.starts_with(b"POST") && b[..n].ends_with(b"\r\n\r\n") { n += c.read(&mut b[n..]).unwrap_or(0); }
        let q = String::from_utf8_lossy(&b[..n]).into_owned();
        let body = if q.starts_with("POST") { let v: Value = serde_json::from_str(q.split("\r\n\r\n").nth(1).unwrap_or("")).unwrap_or_default(); call(&txt(&v["op"]), &v["a"]).to_string() } else { s(UI) };
        let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(|x| x.as_str()) {
        Some("--recover") | Some("--image") => std::process::exit(disks::privileged(&a)),
        Some("--watch") => tools::watch_once(),
        Some("--test-recover") if !MAC => { let n = std::fs::metadata(&a[2]).unwrap().len(); println!("{}", recover::recover(&a[2], n, &a[3], &recover::KINDS.map(s), None, &|_, _| {}, &|| false).unwrap()); }
        _ => ui(),
    }
}
