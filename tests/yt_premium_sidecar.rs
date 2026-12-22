//! Premium resolves run on their own sidecar process. These tests use a fake
//! Python sidecar; none reads a real browser or the user's cookie file.

use jukebox::yt::session::Session;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Fast resolves answer at once (after 0.3s with a browser). A premium one blocks until the `gate` file
/// exists, or kills the process if the video id is "die". Its URL reports the
/// auth env and pid of the process that served it. With a browser configured,
/// the fake writes the cookies file before serving, like yt.py, but slowly.
const FAKE: &str = r#"
import sys, json, time, os
gate = os.path.join(os.path.dirname(os.path.abspath(__file__)), "gate")
browser = os.environ["JUKEBOX_YT_BROWSER"]
cookies = os.environ["JUKEBOX_YT_COOKIES"].strip()
if browser:
    time.sleep(0.5)
    with open(os.environ["JUKEBOX_YT_COOKIES_FILE"], "w") as f:
        f.write("from-" + browser + "\n")
for line in sys.stdin:
    req = json.loads(line)
    if req["cmd"] != "resolve_url":
        print(json.dumps({"ok": True, "data": {"pong": True}}), flush=True); continue
    vid = req["video_id"]
    premium = req.get("quality") == "premium"
    if premium:
        if vid == "die": sys.exit(1)
        while not os.path.exists(gate): time.sleep(0.01)
        url = f"https://pre/{vid}|{browser}|{cookies}|{os.getpid()}"
    else:
        if browser: time.sleep(0.3)
        url = "https://fast/" + vid
    print(json.dumps({"ok": True, "data": {"resolve": {"url": url, "expires_at": None, "codec": "AAC", "abr": 256 if premium else 129, "sample_rate": 48000, "container": "m4a", "premium": premium}}}), flush=True)
"#;

fn fake() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let script = d.path().join("fake.py");
    std::fs::write(&script, FAKE).unwrap();
    (d, script)
}

fn open_gate(d: &tempfile::TempDir) {
    std::fs::write(d.path().join("gate"), "").unwrap();
}

/// Point the config dir (and so the cookies file) at a temp dir. The lock keeps
/// tests that set this process-wide variable apart.
fn isolate_xdg() -> (MutexGuard<'static, ()>, tempfile::TempDir, PathBuf) {
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    std::env::set_var("XDG_CONFIG_HOME", d.path());
    std::fs::create_dir_all(d.path().join("jukebox")).unwrap();
    let cookies = d.path().join("jukebox/yt-cookies.txt");
    (guard, d, cookies)
}

/// Drain until `cond` holds; false after 5s.
fn drain_until(s: &mut Session, cond: impl Fn(&Session) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        s.drain_paired();
        if cond(s) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// The `|`-separated fields of a premium URL: url, browser, cookies, pid.
fn premium_fields(s: &Session, vid: &str) -> Vec<String> {
    let url = s.url_for_premium(vid).expect("premium URL cached");
    url.split('|').map(String::from).collect()
}

fn process_exists(pid: &str) -> bool {
    std::process::Command::new("ps")
        .args(["-p", pid])
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn fast_resolve_completes_while_a_premium_one_is_outstanding() {
    let (d, script) = fake();
    let mut s = Session::spawn(Path::new("python3"), &script, None).unwrap();
    s.send_resolve_premium("next".into()).unwrap();
    s.send_resolve("picked".into()).unwrap();
    assert!(
        drain_until(&mut s, |s| s.url_for("picked").is_some()),
        "the fast resolve waited behind the premium one"
    );
    assert_eq!(s.url_for("picked").as_deref(), Some("https://fast/picked"));
    assert_eq!(s.premium_resolve_inflight_id(), Some("next"));

    open_gate(&d);
    assert!(drain_until(&mut s, |s| !s.premium_resolve_busy()));
    assert!(premium_fields(&s, "next")[0].ends_with("/next"));
    assert!(s.url_for_premium("picked").is_none());
}

#[test]
fn premium_process_death_leaves_the_main_sidecar_usable() {
    let (d, script) = fake();
    open_gate(&d);
    let mut s = Session::spawn(Path::new("python3"), &script, None).unwrap();
    s.send_resolve_premium("die".into()).unwrap();
    assert!(
        drain_until(&mut s, |s| !s.premium_resolve_busy()),
        "a dead premium process must clear the inflight guard"
    );
    assert!(s.pending_errors.is_empty(), "{:?}", s.pending_errors);
    assert!(
        s.send_resolve_premium("v".into()).is_err(),
        "no immediate respawn"
    );
    assert!(!s.premium_resolve_busy());
    // The blocking path reports the same condition instead of hanging.
    assert!(s.resolve_url("v", "premium").is_err());

    assert!(s.is_alive());
    assert_eq!(s.resolve_url("v", "fast").unwrap().url, "https://fast/v");
}

#[test]
fn premium_process_reuses_the_browser_cookies_and_follows_auth_changes() {
    let (_guard, _xdg, cookies_file) = isolate_xdg();
    let (d, script) = fake();
    open_gate(&d);
    let python = Path::new("python3");
    std::fs::write(&cookies_file, "from-another-account\n").unwrap();

    let mut s = Session::spawn_browser(python, &script, "chrome".into()).unwrap();
    // The fake hasn't written the file yet: the old one must not be used.
    assert!(s.send_resolve_premium("a".into()).is_err());
    assert!(!s.premium_resolve_busy());

    s.ping().unwrap(); // answered only after the cookies are written
    s.send_resolve_premium("a".into()).unwrap();
    assert!(drain_until(&mut s, |s| !s.premium_resolve_busy()));
    let a = premium_fields(&s, "a");
    // Cookies by value and no browser name, so it never reads the browser.
    assert_eq!(a[1..3], ["".to_string(), "from-chrome".to_string()]);

    // Leave a request unanswered on the main process across the switch.
    s.send_resolve("stale".into()).unwrap();
    s.set_browser("firefox".into(), python, &script).unwrap();
    assert!(!process_exists(&a[3]), "old premium process still running");
    assert!(s.send_resolve_premium("b".into()).is_err());
    assert_eq!(s.resolve_url("b", "fast").unwrap().url, "https://fast/b");
    assert!(s.url_for("stale").is_none(), "paired with a stale request");
    s.send_resolve_premium("b".into()).unwrap();
    assert!(drain_until(&mut s, |s| !s.premium_resolve_busy()));
    let b = premium_fields(&s, "b");
    assert_eq!(b[2], "from-firefox");

    drop(s);
    assert!(
        !process_exists(&b[3]),
        "premium process outlived the session"
    );
}

#[test]
fn first_pick_still_upgrades_when_cookies_were_not_ready() {
    use jukebox::tui::app::{App, View};
    let (_guard, _xdg, _) = isolate_xdg();
    let (d, script) = fake();
    open_gate(&d);
    let session = Session::spawn_browser(Path::new("python3"), &script, "chrome".into()).unwrap();
    let cat: jukebox::catalog::Catalog = serde_json::from_value(serde_json::json!({
        "version": 1, "built_at": "x", "source_root": d.path(), "tracks": []
    }))
    .unwrap();
    let player = Box::new(jukebox::player::StubPlayer::default());
    let mut app = App::new(cat, player, None, Some(session));
    app.view = View::Queue;
    app.source_mode = jukebox::mode::SourceMode::Youtube;
    app.play_in_context_ids(vec!["v".into(), "next".into()], "v");
    assert!(
        !app.yt_session.as_ref().unwrap().premium_resolve_busy(),
        "cookies can't be ready yet"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.playing_premium && Instant::now() < deadline {
        app.on_tick();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(app.playing_premium, "never upgraded to the premium stream");
}
