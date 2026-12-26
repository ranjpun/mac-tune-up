// The Mac window, Trash and app control, through Apple's own frameworks loaded at run time.
use crate::util::*;

pub fn notify(m: &str) { run(20, "/usr/bin/osascript", &["-e", "on run a", "-e", "display notification (item 1 of a) with title \"Mac Tune-up\"", "-e", "end run", m]); }
pub fn open(p: &str) -> R<()> { let (ok, o) = run(30, "/usr/bin/open", &[p]); if ok { Ok(()) } else { Err(o) } }

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::*;
    pub fn trash(p: &str) -> R<()> { let t = home() + "/.Trash/"; std::fs::create_dir_all(&t).unwrap(); std::fs::rename(p, t + p.rsplit('/').next().unwrap()).map_err(|e| e.to_string()) }
    pub fn terminate(_: i32) -> bool { true }
}
#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::sync::OnceLock;
    type Id = *mut c_void;
    #[repr(C)] #[derive(Clone, Copy)] struct Rect { x: f64, y: f64, w: f64, h: f64 }
    #[repr(C)] #[derive(Clone, Copy)] struct Size { w: f64, h: f64 }
    struct Rt { send: usize, class: extern "C" fn(*const c_char) -> Id, sel: extern "C" fn(*const c_char) -> Id,
        alloc: extern "C" fn(Id, *const c_char, usize) -> Id, add: extern "C" fn(Id, Id, *const c_void, *const c_char) -> bool, reg: extern "C" fn(Id),
        proto: extern "C" fn(*const c_char) -> Id, addp: extern "C" fn(Id, Id) -> bool, push: extern "C" fn() -> Id, pop: extern "C" fn(Id) }
    static RT: OnceLock<Rt> = OnceLock::new();
    fn rt() -> &'static Rt {
        RT.get_or_init(|| unsafe {
            let lib = |p: &str| { let c = CString::new(p).unwrap(); let h = libc::dlopen(c.as_ptr(), libc::RTLD_LAZY | libc::RTLD_GLOBAL); if h.is_null() { eprintln!("missing {p}"); std::process::exit(3) } h };
            let o = lib("/usr/lib/libobjc.A.dylib");
            lib("/System/Library/Frameworks/AppKit.framework/AppKit");
            lib("/System/Library/Frameworks/WebKit.framework/WebKit");
            macro_rules! f { ($n:literal) => {{ let c = CString::new($n).unwrap(); let p = libc::dlsym(o, c.as_ptr()); if p.is_null() { eprintln!("missing symbol"); std::process::exit(3) } std::mem::transmute(p) }} }
            let send: *const c_void = f!("objc_msgSend");
            Rt { send: send as usize, class: f!("objc_getClass"), sel: f!("sel_registerName"), alloc: f!("objc_allocateClassPair"), add: f!("class_addMethod"), reg: f!("objc_registerClassPair"),
                proto: f!("objc_getProtocol"), addp: f!("class_addProtocol"), push: f!("objc_autoreleasePoolPush"), pop: f!("objc_autoreleasePoolPop") }
        })
    }
    fn sel(n: &str) -> Id { let c = CString::new(n).unwrap(); (rt().sel)(c.as_ptr()) }
    fn cls(n: &str) -> Id { let c = CString::new(n).unwrap(); (rt().class)(c.as_ptr()) }
    // msg!(object, "selector:", (argument types) -> return type, arguments)
    macro_rules! msg {
        ($o:expr, $s:expr) => {{ let f: extern "C" fn(Id, Id) -> Id = unsafe { std::mem::transmute(rt().send) }; f($o, sel($s)) }};
        ($o:expr, $s:expr, ($($t:ty),*) -> $r:ty, $($a:expr),*) => {{ let f: extern "C" fn(Id, Id, $($t),*) -> $r = unsafe { std::mem::transmute(rt().send) }; f($o, sel($s), $($a),*) }};
    }
    const NIL: Id = std::ptr::null_mut();
    fn ns(t: &str) -> Id { let c = CString::new(t.replace('\0', "")).unwrap(); msg!(cls("NSString"), "stringWithUTF8String:", (*const c_char) -> Id, c.as_ptr()) }
    fn st(o: Id) -> String { if o.is_null() { return String::new() } let p = msg!(o, "UTF8String") as *const c_char; if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() } } }
    fn pool<T>(f: impl FnOnce() -> T) -> T { let p = (rt().push)(); let r = f(); (rt().pop)(p); r }

    pub fn trash(p: &str) -> R<()> {
        pool(|| {
            let u = msg!(cls("NSURL"), "fileURLWithPath:", (Id) -> Id, ns(p));
            let mut e: Id = NIL;
            let ok = msg!(msg!(cls("NSFileManager"), "defaultManager"), "trashItemAtURL:resultingItemURL:error:", (Id, Id, *mut Id) -> bool, u, NIL, &mut e);
            if ok { Ok(()) } else { Err(if e.is_null() { s("macOS refused") } else { st(msg!(e, "localizedDescription")) }) }
        })
    }
    /// A normal quit: the app can still ask to save.
    pub fn terminate(pid: i32) -> bool {
        pool(|| { let a = msg!(cls("NSRunningApplication"), "runningApplicationWithProcessIdentifier:", (i32) -> Id, pid); !a.is_null() && msg!(a, "terminate", () -> bool,) })
    }

    /// A short start-up log, replaced at each launch: ~/Library/Logs/Mac Tune-up.log
    fn note(m: &str, fresh: bool) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).write(true).append(!fresh).truncate(fresh).open(home() + "/Library/Logs/Mac Tune-up.log") { let _ = writeln!(f, "{} {m}", stamp("%H:%M:%S")); }
    }
    extern "C" fn nav_ok(_: Id, _: Id, _: Id, _: Id) { note("page loaded", false) }
    extern "C" fn nav_err(_: Id, _: Id, _: Id, _: Id, e: Id) { note(&format!("page failed: {}", st(msg!(e, "localizedDescription"))), false) }
    extern "C" fn nav_gone(_: Id, _: Id, w: Id) { note("page process ended; reloading", false); load(w) }
    fn load(w: Id) { msg!(w, "loadHTMLString:baseURL:", (Id, Id) -> Id, ns(crate::UI), NIL); }

    static mut WEB: Id = NIL;
    extern "C" fn on_message(_: Id, _: Id, _: Id, m: Id) {
        let v: serde_json::Value = serde_json::from_str(&st(msg!(m, "body"))).unwrap_or_default();
        if v["op"] == "state" { note("window connected", false) }
        let r = crate::call(v["op"].as_str().unwrap_or(""), &v["a"]);
        let js = format!("reply({},{})", v["n"].as_u64().unwrap_or(0), r.to_string().replace('\u{2028}', "").replace('\u{2029}', ""));
        let w = unsafe { WEB }; msg!(w, "evaluateJavaScript:completionHandler:", (Id, Id) -> Id, ns(&js), NIL);
    }
    extern "C" fn yes(_: Id, _: Id, _: Id) -> bool { true }

    pub fn window() {
        let r = rt();
        let _p = (r.push)();
        let add = |c: Id, n: &str, f: *const c_void, t: &str| { let t = CString::new(t).unwrap(); (r.add)(c, sel(n), f, t.as_ptr()); };
        let nm = CString::new("MacTuneupDelegate").unwrap();
        let c = (r.alloc)(cls("NSObject"), nm.as_ptr(), 0);
        add(c, "userContentController:didReceiveScriptMessage:", on_message as *const c_void, "v@:@@");
        add(c, "applicationShouldTerminateAfterLastWindowClosed:", yes as *const c_void, "B@:@");
        add(c, "webView:didFinishNavigation:", nav_ok as *const c_void, "v@:@@");
        add(c, "webView:didFailNavigation:withError:", nav_err as *const c_void, "v@:@@@");
        add(c, "webView:didFailProvisionalNavigation:withError:", nav_err as *const c_void, "v@:@@@");
        add(c, "webViewWebContentProcessDidTerminate:", nav_gone as *const c_void, "v@:@");
        note("started", true);
        let pn = CString::new("WKScriptMessageHandler").unwrap();
        let pr = (r.proto)(pn.as_ptr());
        if !pr.is_null() { (r.addp)(c, pr); }
        (r.reg)(c);
        let del = msg!(c, "new");
        let app = msg!(cls("NSApplication"), "sharedApplication");
        msg!(app, "setActivationPolicy:", (isize) -> bool, 0);
        msg!(app, "setDelegate:", (Id) -> Id, del);
        // Menus: Quit, and the usual copy and paste shortcuts.
        let bar = msg!(cls("NSMenu"), "new");
        for (title, items) in [("Mac Tune-up", vec![("Hide Mac Tune-up", "hide:", "h"), ("Quit Mac Tune-up", "terminate:", "q")]), ("Edit", vec![("Copy", "copy:", "c"), ("Paste", "paste:", "v"), ("Select All", "selectAll:", "a")]), ("Window", vec![("Close", "performClose:", "w"), ("Minimize", "performMiniaturize:", "m")])] {
            let mi = msg!(cls("NSMenuItem"), "new");
            let m = msg!(msg!(cls("NSMenu"), "alloc"), "initWithTitle:", (Id) -> Id, ns(title));
            for (t, a, k) in items { msg!(m, "addItemWithTitle:action:keyEquivalent:", (Id, Id, Id) -> Id, ns(t), sel(a), ns(k)); }
            msg!(mi, "setSubmenu:", (Id) -> Id, m);
            msg!(bar, "addItem:", (Id) -> Id, mi);
        }
        msg!(app, "setMainMenu:", (Id) -> Id, bar);
        let frame = Rect { x: 0.0, y: 0.0, w: 1080.0, h: 720.0 };
        let win = msg!(msg!(cls("NSWindow"), "alloc"), "initWithContentRect:styleMask:backing:defer:", (Rect, usize, usize, bool) -> Id, frame, 15, 2, false);
        msg!(win, "setTitle:", (Id) -> Id, ns("Mac Tune-up"));
        msg!(win, "setReleasedWhenClosed:", (bool) -> Id, false);
        msg!(win, "setContentMinSize:", (Size) -> Id, Size { w: 860.0, h: 560.0 });
        let conf = msg!(cls("WKWebViewConfiguration"), "new");
        msg!(msg!(conf, "userContentController"), "addScriptMessageHandler:name:", (Id, Id) -> Id, del, ns("app"));
        let web = msg!(msg!(cls("WKWebView"), "alloc"), "initWithFrame:configuration:", (Rect, Id) -> Id, frame, conf);
        unsafe { WEB = web; }
        note(if web.is_null() { "no web view" } else { "web view ready" }, false);
        msg!(web, "setNavigationDelegate:", (Id) -> Id, del);
        load(web);
        msg!(win, "setContentView:", (Id) -> Id, web);
        msg!(win, "center");
        msg!(win, "makeKeyAndOrderFront:", (Id) -> Id, NIL);
        msg!(app, "activateIgnoringOtherApps:", (bool) -> Id, true);
        msg!(app, "run");
    }
}
pub use imp::*;
