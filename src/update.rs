// Looks for a newer release on GitHub. It only tells you; it never downloads or installs anything itself.
use crate::util::*;
use serde_json::{json, Value};
use std::sync::Mutex;

const API: &str = "https://api.github.com/repos/ranjpun/mac-tune-up/releases/latest";
/// Fixed address, never taken from the reply.
pub const PAGE: &str = "https://github.com/ranjpun/mac-tune-up/releases/latest";
static INFO: Mutex<Value> = Mutex::new(Value::Null);

fn parts(v: &str) -> Option<Vec<u32>> {
    let p: Option<Vec<u32>> = v.trim().trim_start_matches('v').split('.').map(|x| x.parse().ok()).collect();
    p.filter(|p| p.len() == 3)
}
fn newer(tag: &str, mine: &str) -> R<bool> { Ok(parts(tag).ok_or("GitHub's answer wasn't understood.")? > parts(mine).unwrap_or_default()) }

fn look() -> Value {
    let (ok, o) = run(25, "/usr/bin/curl", &["-fsS", "--proto", "=https", "-m", "20", API]);
    if !ok { return json!({"err": "Couldn't reach GitHub. Check your internet connection and try again."}); }
    let tag = serde_json::from_str::<Value>(&o).map(|v| txt(&v["tag_name"])).unwrap_or_default();
    match newer(&tag, env!("CARGO_PKG_VERSION")) { Ok(n) => json!({"newer": n, "latest": tag.trim_start_matches('v')}), Err(e) => json!({"err": e}) }
}
/// Starts a check in the background. Automatic checks run at most once a day and can be turned off.
pub fn check(force: bool) {
    let s_ = load();
    if !force && (s_["noupdate"] == json!(true) || s_["checked"].as_u64().unwrap_or(0) + 86400 > now()) { return; }
    let mut i = INFO.lock().unwrap();
    if (*i)["busy"] == json!(true) { return; }
    *i = json!({"busy": true});
    drop(i);
    std::thread::spawn(move || {
        let r = look();
        if r["err"].is_null() { let _ = update(|v| { v["checked"] = json!(now()); v["latest"] = r["latest"].clone(); }); }
        *INFO.lock().unwrap() = r;
    });
}
pub fn info() -> Value {
    let i = INFO.lock().unwrap().clone();
    if !i.is_null() { return i; }
    // Remember a newer version between daily checks.
    let l = txt(&load()["latest"]);
    if newer(&l, env!("CARGO_PKG_VERSION")).unwrap_or(false) { json!({"newer": true, "latest": l}) } else { json!({}) }
}

#[cfg(test)]
mod t {
    use super::newer;
    #[test]
    fn order() {
        assert!(newer("v2.10.0", "2.9.9").unwrap() && newer("3.0.0", "2.9.9").unwrap());
        assert!(!newer("v2.1.0", "2.1.0").unwrap() && !newer("2.0.9", "2.1.0").unwrap());
        for b in ["", "latest", "2.1", "v2.1.x", "2.1.0; rm"] { assert!(newer(b, "2.1.0").is_err()); }
    }
}
