//! Generated audit tests for core player/button/state/UI transitions.
//! Run in the safe audit copy: `cargo test --test audit_core_matrix`.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use jukebox::catalog::Catalog;
use jukebox::player::Player;
use jukebox::tui::app::{App, Overlay, View, YtTab};
use jukebox::tui::input::{handle_key, handle_mouse_in_area};
use jukebox::tui::queue::{ContinueMode, RepeatMode, ShuffleMode};
use jukebox::tui::view::layout::draw;
use jukebox::tui::view::layout::player_bar_area;
use jukebox::tui::view::player_bar::geometry;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct State {
    loaded: Option<PathBuf>,
    playing: bool,
    stopped: u32,
    loads: u32,
    fail_paths: HashSet<PathBuf>,
    pos: Option<f64>,
    dur: Option<f64>,
    volume: Option<u8>,
    muted: Option<bool>,
}

struct AuditPlayer(Rc<RefCell<State>>);

impl Player for AuditPlayer {
    fn load(&mut self, path: &Path) -> anyhow::Result<()> {
        let mut s = self.0.borrow_mut();
        s.loads += 1;
        if s.fail_paths.contains(path) {
            s.loaded = None;
            s.playing = false;
            return Err(anyhow::anyhow!("simulated load failure"));
        }
        s.loaded = Some(path.to_path_buf());
        s.playing = true;
        if s.pos.is_some() {
            s.pos = Some(0.0);
        }
        Ok(())
    }
    fn play_pause(&mut self) -> anyhow::Result<()> {
        let mut s = self.0.borrow_mut();
        s.playing = !s.playing;
        Ok(())
    }
    fn seek(&mut self, secs: f64) -> anyhow::Result<()> {
        let mut s = self.0.borrow_mut();
        if let Some(p) = s.pos.as_mut() {
            *p = (*p + secs).max(0.0);
        }
        Ok(())
    }
    fn stop(&mut self) -> anyhow::Result<()> {
        let mut s = self.0.borrow_mut();
        s.playing = false;
        s.stopped += 1;
        Ok(())
    }
    fn position(&self) -> Option<f64> {
        self.0.borrow().pos
    }
    fn duration(&self) -> Option<f64> {
        self.0.borrow().dur
    }
    fn is_playing(&self) -> bool {
        self.0.borrow().playing
    }
    fn set_volume(&mut self, v: u8) -> anyhow::Result<()> {
        self.0.borrow_mut().volume = Some(v);
        Ok(())
    }
    fn set_muted(&mut self, m: bool) -> anyhow::Result<()> {
        self.0.borrow_mut().muted = Some(m);
        Ok(())
    }
}

fn player_state() -> (Box<dyn Player>, Rc<RefCell<State>>) {
    let rc = Rc::new(RefCell::new(State {
        pos: Some(0.0),
        dur: Some(180.0),
        ..Default::default()
    }));
    (Box::new(AuditPlayer(rc.clone())), rc)
}

fn make_catalog(missing: &[&str]) -> (tempfile::TempDir, Catalog) {
    let d = tempfile::tempdir().unwrap();
    let lossless = d.path().join("lossless");
    std::fs::create_dir_all(lossless.join("40mP")).unwrap();
    let mut specs: Vec<(&str, &str, &str, u32)> = vec![
        ("t1", "Song1", "Cosmic", 1),
        ("t2", "Song2", "Cosmic", 2),
        ("t3", "Song3", "Cosmic", 3),
        ("t4", "NextSong", "NextAlbum", 1),
    ];
    if !missing.is_empty() {
        specs.push(("m1", "Missing1", "MissingAlbum", 1));
        specs.push(("m2", "Missing2", "MissingAlbum", 2));
    }
    let mut tracks = Vec::new();
    for (id, title, album, n) in specs {
        let file = format!("{id}.flac");
        let rel = format!("lossless/40mP/{file}");
        if !missing.contains(&id) {
            std::fs::write(lossless.join("40mP").join(&file), b"x").unwrap();
        }
        tracks.push(serde_json::json!({
            "id": id,
            "artists": ["40mP"],
            "primary_artist": "40mP",
            "title": title,
            "album": album,
            "track_number": n,
            "bit_depth": 24,
            "sample_rate_hz": 96000,
            "source_path": rel,
            "symlinked_into_artists": ["40mP"],
        }));
    }
    let json = serde_json::json!({
        "version": 1,
        "built_at": "x",
        "source_root": lossless.to_str().unwrap(),
        "tracks": tracks,
    })
    .to_string();
    let p = d.path().join("catalog.json");
    std::fs::write(&p, json).unwrap();
    (d, Catalog::load(&p).unwrap())
}

fn path_for(cat: &Catalog, id: &str) -> PathBuf {
    cat.tracks
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .resolve_source(&cat.source_root)
}

fn key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}
fn key_code(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}
fn click(col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    }
}
fn rendered(app: &mut App, w: u16, h: u16) -> (String, Terminal<TestBackend>) {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| draw(f, app)).unwrap();
    let mut s = String::new();
    for y in 0..h {
        for x in 0..w {
            s.push(
                term.backend().buffer()[(x, y)]
                    .symbol()
                    .chars()
                    .next()
                    .unwrap_or(' '),
            );
        }
        s.push('\n');
    }
    (s, term)
}

// ---------------------------------------------------------------------------
// Contract tests (expected correct behavior)
// ---------------------------------------------------------------------------

#[test]
fn app_play_pause_state_and_bar_labels_transition() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into(), "t2".into()], "t1");
    assert_eq!(app.now_playing.as_ref().map(|n| n.id()), Some("t1"));
    assert!(app.player.is_playing());

    let (text, _) = rendered(&mut app, 100, 30);
    assert!(text.contains("PLAYING"), "playing label missing: {text}");
    handle_key(&mut app, key(' '));
    assert!(!app.player.is_playing(), "space should pause");
    assert!(app.pause_started_at.is_some());
    let (text, _) = rendered(&mut app, 100, 30);
    assert!(text.contains("PAUSED"), "paused label missing: {text}");
    handle_key(&mut app, key(' '));
    assert!(app.player.is_playing(), "space should resume");
    assert!(app.pause_started_at.is_none());
    let (text, _) = rendered(&mut app, 100, 30);
    assert!(
        text.contains("PLAYING"),
        "playing label after resume: {text}"
    );
}

#[test]
fn current_track_is_preserved_by_shuffle_and_uses_mode_cycles() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(
        vec!["t1".into(), "t2".into(), "t3".into(), "t4".into()],
        "t3",
    );
    assert_eq!(app.now_playing.as_ref().map(|n| n.id()), Some("t3"));
    app.cycle_shuffle();
    assert_eq!(app.transport.shuffle, ShuffleMode::Smart);
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t3"),
        "changing shuffle must keep the current track playing"
    );
    assert_eq!(
        app.transport.current(&app, &app.catalog).as_deref(),
        Some("t3")
    );
    app.cycle_repeat();
    assert_eq!(app.transport.repeat, RepeatMode::All);
    app.cycle_repeat();
    assert_eq!(app.transport.repeat, RepeatMode::One);
    app.cycle_repeat();
    assert_eq!(app.transport.repeat, RepeatMode::Off);

    app.source_mode = jukebox::mode::SourceMode::Local;
    app.cycle_continue();
    assert_eq!(app.transport.continue_mode, ContinueMode::NextAlbum);
    app.cycle_continue();
    assert_eq!(app.transport.continue_mode, ContinueMode::Radio);
    app.cycle_continue();
    assert_eq!(app.transport.continue_mode, ContinueMode::Off);
    app.source_mode = jukebox::mode::SourceMode::Youtube;
    app.cycle_continue();
    assert_eq!(app.transport.continue_mode, ContinueMode::YouTube);
    app.cycle_continue();
    assert_eq!(app.transport.continue_mode, ContinueMode::Off);
    app.source_mode = jukebox::mode::SourceMode::Mixed;
    for want in [
        ContinueMode::NextAlbum,
        ContinueMode::Radio,
        ContinueMode::YouTube,
        ContinueMode::Off,
    ] {
        app.cycle_continue();
        assert_eq!(app.transport.continue_mode, want);
    }
}

#[test]
fn repeat_one_replays_on_end_but_user_next_advances() {
    let (_d, cat) = make_catalog(&[]);
    let (p, s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into(), "t2".into()], "t1");
    app.cycle_repeat();
    app.cycle_repeat();
    assert_eq!(app.transport.repeat, RepeatMode::One);
    let loads_before = s.borrow().loads;
    app.on_track_ended();
    assert_eq!(app.now_playing.as_ref().map(|n| n.id()), Some("t1"));
    assert_eq!(s.borrow().loads, loads_before + 1, "repeat-one reloads");
    handle_key(&mut app, key('>'));
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t2"),
        "explicit next with repeat-one must advance"
    );
}

#[test]
fn continue_next_album_plays_next_album() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    // Focus album Cosmic (t1..t3)
    app.view = View::Artists;
    app.cursors.artist = 0;
    app.cursors.album = 0;
    app.cursors.track = 0;
    app.play_selected();
    assert_eq!(app.now_playing.as_ref().map(|n| n.id()), Some("t1"));
    app.cycle_continue(); // NextAlbum
    app.next(); // t2
    app.next(); // t3
    assert_eq!(app.now_playing.as_ref().map(|n| n.id()), Some("t3"));
    app.next(); // end of album -> next album
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t4"),
        "CONT=next should start the next album"
    );
}

#[test]
fn manual_queue_flow_and_prev_return_to_context() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into(), "t2".into()], "t1");
    handle_key(&mut app, key('>'));
    assert_eq!(app.now_playing.as_ref().map(|n| n.id()), Some("t2"));
    app.transport.enqueue("t3".into());
    handle_key(&mut app, key('>'));
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t3"),
        "manual queue plays after context end"
    );
    handle_key(&mut app, key('<'));
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t2"),
        "prev after manual queue returns to context track"
    );
}

#[test]
fn source_mode_cycle_never_stops_current_playback() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into()], "t1");
    handle_key(&mut app, key('M'));
    handle_key(&mut app, key('M'));
    handle_key(&mut app, key('M'));
    assert_eq!(app.now_playing.as_ref().map(|n| n.id()), Some("t1"));
    assert!(app.player.is_playing());
}

#[test]
fn search_and_filter_navigation_contract() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.view = View::Artists;
    app.focus_col = 0;
    handle_key(&mut app, key('f'));
    assert!(app.filter.is_some());
    assert!(app.filter.as_ref().unwrap().col == 0);
    // typing narrows
    handle_key(&mut app, key('4')); // '4' is text while filter active
    assert_eq!(app.filter.as_ref().unwrap().text, "4");
    handle_key(&mut app, key_code(KeyCode::Esc));
    assert!(app.filter.is_none());
}

// ---------------------------------------------------------------------------
// Bug repro tests (expected correct behavior; failures are audit findings)
// ---------------------------------------------------------------------------

#[test]
fn repro_single_dead_track_replaces_old_song_with_stopped_state() {
    let (_d, cat) = make_catalog(&["m1"]);
    let (p, s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into()], "t1");
    assert_eq!(app.now_playing.as_ref().map(|n| n.id()), Some("t1"));
    app.play_in_context_ids(vec!["m1".into()], "m1");
    assert!(
        app.now_playing.is_none(),
        "playing a dead single-track context must clear the old now_playing, got {:?}",
        app.now_playing.as_ref().map(|n| n.id())
    );
    assert!(
        !s.borrow().playing,
        "old song must not keep playing after a dead single-track pick"
    );
}

#[test]
fn repro_all_dead_context_stops_old_playback() {
    let (_d, cat) = make_catalog(&["m1", "m2"]);
    let (p, s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into()], "t1");
    app.play_in_context_ids(vec!["m1".into(), "m2".into()], "m1");
    assert!(
        app.now_playing.is_none(),
        "all-dead context must clear the old now_playing, got {:?}",
        app.now_playing.as_ref().map(|n| n.id())
    );
    assert!(!s.borrow().playing, "all-dead context must stop the player");
}

#[test]
fn repro_initial_load_failure_skips_to_next_track() {
    let (_d, cat) = make_catalog(&[]);
    let t1_path = path_for(&cat, "t1");
    let (p, s) = player_state();
    s.borrow_mut().fail_paths.insert(t1_path);
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into(), "t2".into()], "t1");
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t2"),
        "load failure on first track should skip to next"
    );
}

#[test]
fn repro_dead_track_skip_then_prev_stays_in_sync() {
    let (_d, cat) = make_catalog(&["m1"]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["m1".into(), "t2".into()], "m1");
    assert_eq!(app.now_playing.as_ref().map(|n| n.id()), Some("t2"));
    app.prev();
    let cur = app.transport.current(&app, &app.catalog);
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t2"),
        "prev on a dead skipped track should not corrupt now_playing"
    );
    assert_eq!(
        cur.as_deref(),
        Some("t2"),
        "transport cursor must stay in sync with now_playing after prev, got {cur:?}"
    );
}

#[test]
fn repro_prev_when_stopped_does_not_mutate_transport() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into(), "t2".into()], "t1");
    app.next();
    assert_eq!(app.now_playing.as_ref().map(|n| n.id()), Some("t2"));
    // Simulate stopped state (e.g. track ended with no continuation).
    app.player.stop().unwrap();
    app.now_playing = None;
    let before = app.transport.current(&app, &app.catalog);
    handle_key(&mut app, key('<'));
    assert!(
        app.now_playing.is_none(),
        "prev while stopped must not start playback"
    );
    assert_eq!(
        app.transport.current(&app, &app.catalog),
        before,
        "prev while stopped must not mutate the hidden transport cursor"
    );
}

#[test]
fn repro_prev_preserves_shuffle_play_order() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(
        vec!["t1".into(), "t2".into(), "t3".into(), "t4".into()],
        "t1",
    );
    app.cycle_shuffle(); // Smart
    app.cycle_shuffle(); // Random
    let order_before = app.transport.order.clone();
    app.next();
    app.prev();
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t1"),
        "prev should return to the first track"
    );
    assert_eq!(
        app.transport.order, order_before,
        "prev must keep the shuffled play order, not reset to sequential"
    );
}

#[test]
fn repro_backtab_cycles_view_backward() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.view = View::Artists;
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
    );
    assert!(
        app.view != View::Artists,
        "Shift+Tab sends KeyCode::BackTab on real terminals; expected view change, got {:?}",
        app.view
    );
}

#[test]
fn repro_backtab_prevents_home_section_in_home_overlay() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.view = View::Youtube;
    app.yt_view.tab = YtTab::Home;
    app.yt_view.home.sections = vec![
        (
            jukebox::tui::view::home::HomeSection::QuickPicks,
            vec![jukebox::tui::view::home::HomeItem::track(
                "t1".into(),
                "Song1".into(),
                "40mP".into(),
                true,
            )],
        ),
        (jukebox::tui::view::home::HomeSection::MadeForYou, vec![]),
    ];
    app.yt_view.home.focused_section = 1;
    app.overlay = Some(Overlay::Home {
        state: app.yt_view.home.clone(),
    });
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
    );
    let section = match app.overlay {
        Some(Overlay::Home { state }) => state.focused_section,
        _ => panic!("Home overlay should remain open"),
    };
    assert_eq!(section, 0, "BackTab should move to previous Home section");
}

#[test]
fn repro_home_help_escape_returns_to_home_overlay() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    handle_key(&mut app, key('H'));
    assert!(matches!(app.overlay, Some(Overlay::Home { .. })));
    handle_key(&mut app, key('?'));
    assert!(matches!(app.overlay, Some(Overlay::Help)));
    handle_key(&mut app, key_code(KeyCode::Esc));
    assert!(
        matches!(app.overlay, Some(Overlay::Home { .. })),
        "closing Help from Home should return to Home, got {:?}",
        app.overlay
    );
}

#[test]
fn repro_overlay_blocks_player_bar_mouse_clicks() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into(), "t2".into()], "t1");
    handle_key(&mut app, key('?'));
    assert!(matches!(app.overlay, Some(Overlay::Help)));
    let area = Rect::new(0, 0, 120, 25);
    let bar = player_bar_area(area).unwrap();
    let geo = geometry(bar);
    handle_mouse_in_area(&mut app, click(geo.next.x, geo.next.y), area);
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t1"),
        "mouse clicks should be swallowed while a modal overlay is open"
    );
}

#[test]
fn repro_sidebar_click_switches_view() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.view = View::Artists;
    app.sidebar_visible = true;
    let (text, _) = rendered(&mut app, 120, 40);
    assert!(text.contains("Queue"), "sidebar Queue entry rendered");
    // Sidebar starts below the tab bar (y=1); VIEWS header row 0, entries:
    // Artists 1, Playlists 2, Queue 3 -> screen row = 1 + 3 = 4.
    handle_mouse_in_area(&mut app, click(5, 4), Rect::new(0, 0, 120, 40));
    assert_eq!(
        app.view,
        View::Queue,
        "clicking the sidebar Queue entry should switch to Queue view"
    );
}

#[test]
fn repro_big_player_bar_mouse_click_next_works() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into(), "t2".into()], "t1");
    app.player_bar_state.big_pref = true;
    let area = Rect::new(0, 0, 120, 40);
    // Render once so the responsive deck picks its Wide breakpoint, then
    // click the rendered Next control through the shared deck geometry.
    let _ = rendered(&mut app, 120, 40);
    let bar = jukebox::tui::view::layout::player_bar_area_for(&app, area).expect("deck area");
    let geo = jukebox::tui::view::now_playing_deck::geometry(bar, &app);
    handle_mouse_in_area(&mut app, click(geo.next.x, geo.next.y), area);
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t2"),
        "clicking next in the now-playing deck should advance the track"
    );
}

#[test]
fn repro_queue_view_enter_plays_fallback_context_track() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into(), "t2".into()], "t1");
    app.view = View::Queue;
    app.focus_col = 0;
    app.cursors.queue = 1;
    app.cursors.track = 1;
    app.clamp_cursors();
    handle_key(&mut app, key_code(KeyCode::Enter));
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t2"),
        "Queue view shows the current context when the manual queue is empty; Enter must play it"
    );
}

#[test]
fn repro_queue_cursor_clamped_after_manual_queue_empties() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into(), "t2".into()], "t1");
    app.transport.enqueue("t3".into());
    app.transport.enqueue("t4".into());
    app.transport.enqueue("t1".into());
    app.view = View::Queue;
    app.cursors.queue = 2;
    app.transport.clear_queue();
    app.clamp_cursors();
    assert!(
        app.cursors.queue < 2,
        "cursor must be clamped to the 2 fallback context tracks, got {}",
        app.cursors.queue
    );
}

#[test]
fn repro_afplay_threshold_uses_wall_clock_estimate() {
    let (_d, cat) = make_catalog(&[]);
    let (p, s) = player_state();
    s.borrow_mut().pos = None; // afplay reports no position
    s.borrow_mut().dur = Some(60.0);
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into()], "t1");
    app.play_started_at = Some(Instant::now() - Duration::from_secs(31));
    app.on_tick();
    assert_eq!(
        app.threshold_fired_for.as_deref(),
        Some("t1"),
        "meaningful threshold should fire from the wall-clock estimate when position is None"
    );
}

#[test]
fn repro_filter_on_track_column_does_not_filter_wrong_column() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.view = View::Artists;
    app.focus_col = 2; // Tracks column
    handle_key(&mut app, key('f'));
    // toggle_filter should either refuse track columns or filter tracks.
    let active = app.filter.is_some();
    if active {
        for c in "Song1".chars() {
            handle_key(&mut app, key(c));
        }
        let (text, _) = rendered(&mut app, 120, 40);
        assert!(
            text.contains("40mP") && !text.contains("no matches for ''"),
            "filter on Tracks must not filter the Artists column: {text}"
        );
    }
}

#[test]
fn repro_filter_narrow_layout_still_filters_list() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.view = View::Artists;
    app.focus_col = 0;
    handle_key(&mut app, key('f'));
    handle_key(&mut app, key('z')); // no artist contains 'z'
    let (text, _) = rendered(&mut app, 80, 24);
    assert!(
        text.contains("no matches") || !text.contains("40mP"),
        "narrow layout must apply the active filter to the Artists list: {text}"
    );
}

#[test]
fn repro_resume_restores_album_context_for_continue_next_album() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    // Simulate restored state from an album that finished at t3.
    app.last_played_track_id = Some("t3".into());
    app.last_played_position = 0.0;
    app.last_played_context_ids = vec!["t1".into(), "t2".into(), "t3".into()];
    app.last_played_context_json =
        Some(r#"{"kind":"album","album":"Cosmic","artist":"40mP"}"#.into());
    app.transport.continue_mode = ContinueMode::NextAlbum;
    app.resume_last();
    assert_eq!(app.now_playing.as_ref().map(|n| n.id()), Some("t3"));
    app.next(); // end -> next album (t4)
    assert_eq!(
        app.now_playing.as_ref().map(|n| n.id()),
        Some("t4"),
        "resumed album context should still honour CONT=next album"
    );
}

#[test]
fn repro_lyrics_overlay_retry_r_while_paused() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into()], "t1");
    handle_key(&mut app, key(' '));
    assert!(!app.player.is_playing());
    // `L` should still open lyrics while paused.
    handle_key(&mut app, key('L'));
    assert!(matches!(app.overlay, Some(Overlay::Lyrics { .. })));
}

#[test]
fn repro_paused_track_is_not_mislabeled_buffering_by_next_preload() {
    use jukebox::yt::session::Session;
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    // A fake sidecar that accepts stdin but never answers -> a resolve stays in flight.
    let script = std::env::temp_dir().join(format!("jk-audit-hang-{}.py", std::process::id()));
    std::fs::write(&script, "import sys\nfor line in sys.stdin: pass\n").unwrap();
    let session = Session::spawn(Path::new("python3"), &script, None).unwrap();
    let mut app = App::new(cat, p, None, Some(session));
    // Arm a background resolve (like preload_next_url does for the next track).
    app.yt_session
        .as_mut()
        .unwrap()
        .send_resolve("nextvid".into())
        .unwrap();
    app.play_in_context_ids(vec!["t1".into()], "t1");
    handle_key(&mut app, key(' '));
    assert!(!app.player.is_playing());
    let (text, _) = rendered(&mut app, 100, 30);
    assert!(
        text.contains("PAUSED") && !text.contains("BUFFERING"),
        "paused track with a background preload must show PAUSED, not BUFFERING: {text}"
    );
    let _ = std::fs::remove_file(&script);
}

#[test]
fn repro_narrow_queue_shows_context_fallback() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.play_in_context_ids(vec!["t1".into(), "t2".into()], "t1");
    app.view = View::Queue;
    app.focus_col = 0;
    let (text, _) = rendered(&mut app, 80, 24);
    assert!(
        text.contains("Song2"),
        "80x24 Queue view should show the current context when the manual queue is empty: {text}"
    );
}

#[test]
fn repro_narrow_youtube_shows_tab_system() {
    let (_d, cat) = make_catalog(&[]);
    let (p, _s) = player_state();
    let mut app = App::new(cat, p, None, None);
    app.view = View::Youtube;
    app.yt_view.tab = YtTab::Home;
    let (text, _) = rendered(&mut app, 80, 24);
    assert!(
        text.contains("Home") && text.contains("Library"),
        "80x24 YouTube view should show the tab bar (Home/Library/...): {text}"
    );
}
