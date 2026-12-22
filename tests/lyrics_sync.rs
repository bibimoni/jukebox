//! Deterministic regression tests for playback/lyrics synchronization with
//! backends that report no position (afplay) and for hi-res tracks where the
//! wall-clock estimate is preferred over mpv's raw position.
//!
//! No real audio device, process, or network is touched: a fake `Player`
//! returns `position() == None` (afplay-like) or a fake raw position (hi-res
//! mpv-like), and sample-rate switching is disabled.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jukebox::catalog::Catalog;
use jukebox::lyrics::LyricsSource;
use jukebox::player::Player;
use jukebox::tui::app::{App, LyricsState, Overlay};
use jukebox::tui::input::handle_key;
use jukebox::tui::view::layout::draw;
use jukebox::tui::view::{now_playing_panel, player_bar, player_bar_big};
use ratatui::layout::Rect;
use ratatui::{backend::TestBackend, Terminal};

/// Fake player with configurable reported position/duration. Records every
/// relative seek delta it receives.
struct FakePlayer {
    pos: Option<f64>,
    dur: Option<f64>,
    playing: bool,
    seeks: Rc<RefCell<Vec<f64>>>,
}

impl FakePlayer {
    fn afplay_like(seeks: Rc<RefCell<Vec<f64>>>) -> Self {
        Self {
            pos: None,
            dur: None,
            playing: false,
            seeks,
        }
    }

    fn hires_like(pos: f64, dur: f64, seeks: Rc<RefCell<Vec<f64>>>) -> Self {
        Self {
            pos: Some(pos),
            dur: Some(dur),
            playing: false,
            seeks,
        }
    }
}

impl Player for FakePlayer {
    fn load(&mut self, _path: &Path) -> anyhow::Result<()> {
        self.playing = true;
        Ok(())
    }
    fn play_pause(&mut self) -> anyhow::Result<()> {
        self.playing = !self.playing;
        Ok(())
    }
    fn seek(&mut self, secs: f64) -> anyhow::Result<()> {
        self.seeks.borrow_mut().push(secs);
        if let Some(p) = self.pos {
            self.pos = Some((p + secs).max(0.0).min(self.dur.unwrap_or(f64::INFINITY)));
        }
        Ok(())
    }
    fn stop(&mut self) -> anyhow::Result<()> {
        self.playing = false;
        Ok(())
    }
    fn position(&self) -> Option<f64> {
        self.pos
    }
    fn duration(&self) -> Option<f64> {
        self.dur
    }
    fn is_playing(&self) -> bool {
        self.playing
    }
}

/// Build a one-track catalog + audio file + `.lrc` sidecar with 60 synced
/// lines (`line-00` at 0s … `line-59` at 59s).
fn synced_fixture(sample_rate_hz: u32) -> (tempfile::TempDir, Catalog, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let lossless = d.path().join("lossless");
    std::fs::create_dir_all(lossless.join("A")).unwrap();
    let audio = lossless.join("A").join("01.flac");
    std::fs::write(&audio, b"x").unwrap();

    let lrc: String = (0..60)
        .map(|i| format!("[00:{i:02}.00] line-{i:02}\n"))
        .collect();
    std::fs::write(audio.with_extension("lrc"), lrc).unwrap();

    let json = serde_json::json!({
        "version":1,"built_at":"x","source_root":lossless.to_str().unwrap(),
        "tracks":[{
            "id":"t1","artists":["A"],"primary_artist":"A","title":"Song",
            "album":"Album","bit_depth":24,"sample_rate_hz":sample_rate_hz,
            "source_path":"lossless/A/01.flac","symlinked_into_artists":["A"]
        }]
    })
    .to_string();
    let p = d.path().join("catalog.json");
    std::fs::write(&p, json).unwrap();
    (d, Catalog::load(&p).unwrap(), audio)
}

/// Start playback of the fixture track with sample-rate switching disabled
/// (so no CoreAudio calls), then load the sidecar synced lyrics into the
/// Lyrics overlay.
fn start_with_sidecar_lyrics(app: &mut App, audio: &Path) {
    app.switch_sample_rate = false;
    app.play_in_context_ids(vec!["t1".into()], "t1");
    assert!(app.now_playing.is_some(), "track should be playing");

    let lyrics = jukebox::lyrics::read_sidecar_file(audio).expect("sidecar .lrc");
    assert!(lyrics.synced, "sidecar lyrics should be synced");
    assert_eq!(lyrics.source, LyricsSource::SidecarFile);
    assert_eq!(lyrics.lines.len(), 60);

    app.lyrics_manual_scroll = false;
    app.overlay = Some(Overlay::Lyrics {
        content: Some(lyrics),
        state: LyricsState::Available(true),
        scroll: 0,
        track_id: "t1".into(),
        gen: app.lyrics_gen,
    });
}

fn set_position(app: &mut App, pos: f64) {
    app.play_started_at = Some(Instant::now() - Duration::from_secs_f64(pos));
    app.pause_started_at = None;
    app.accumulated_paused = Duration::ZERO;
    app.play_start_offset = 0.0;
}

fn rendered_draw(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| draw(f, app)).unwrap();
    buffer_text(terminal.backend().buffer(), width, height)
}

fn rendered_in(width: u16, height: u16, render: impl FnOnce(&mut ratatui::Frame, Rect)) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let area = Rect::new(0, 0, width, height);
            render(f, area);
        })
        .unwrap();
    buffer_text(terminal.backend().buffer(), width, height)
}

fn buffer_text(buf: &ratatui::buffer::Buffer, width: u16, height: u16) -> String {
    let mut out = String::new();
    for y in 0..height {
        for x in 0..width {
            out.push(buf[(x, y)].symbol().chars().next().unwrap_or(' '));
        }
        out.push('\n');
    }
    out
}

#[test]
fn synced_line_advances_on_wall_clock_when_player_position_is_none() {
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let (_d, cat, audio) = synced_fixture(96_000);
    let mut app = App::new(cat, Box::new(FakePlayer::afplay_like(seeks)), None, None);
    start_with_sidecar_lyrics(&mut app, &audio);

    set_position(&mut app, 12.0);
    let pos = app.effective_position().expect("wall-clock position");
    assert!(
        (pos - 12.0).abs() < 0.5,
        "afplay-like player should use wall-clock estimate, got {pos}"
    );

    let frame = rendered_draw(&mut app, 80, 24);
    assert!(
        frame.contains("▸ [0:12] line-12"),
        "expected active line 12 on screen:\n{frame}"
    );
    assert!(
        !frame.contains("▸ [0:00]"),
        "line 0 must no longer be active:\n{frame}"
    );
}

#[test]
fn pause_holds_line_and_resume_keeps_wall_clock_sync() {
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let (_d, cat, audio) = synced_fixture(96_000);
    let mut app = App::new(cat, Box::new(FakePlayer::afplay_like(seeks)), None, None);
    start_with_sidecar_lyrics(&mut app, &audio);

    // Played 42s total, paused 30s ago → effective position stays ~12s.
    app.play_started_at = Some(Instant::now() - Duration::from_secs(42));
    app.pause_started_at = Some(Instant::now() - Duration::from_secs(30));
    app.accumulated_paused = Duration::ZERO;
    app.play_start_offset = 0.0;

    let pos = app.effective_position().unwrap();
    assert!(
        (pos - 12.0).abs() < 0.5,
        "paused time must be subtracted, got {pos}"
    );
    let frame = rendered_draw(&mut app, 80, 24);
    assert!(
        frame.contains("▸ [0:12] line-12"),
        "paused playback should stay on line 12:\n{frame}"
    );

    // Two more wall-clock seconds pass while still paused → line must not move.
    app.play_started_at = Some(Instant::now() - Duration::from_secs(44));
    app.pause_started_at = Some(Instant::now() - Duration::from_secs(32));
    let pos = app.effective_position().unwrap();
    assert!(
        (pos - 12.0).abs() < 0.5,
        "paused line should not advance, got {pos}"
    );
    let frame = rendered_draw(&mut app, 80, 24);
    assert!(frame.contains("▸ [0:12] line-12"), "{frame}");
    assert!(!frame.contains("▸ [0:14]"), "{frame}");

    // Resume: the paused interval is accumulated so position stays ~12s.
    app.toggle_pause();
    assert!(app.pause_started_at.is_none(), "resume clears pause clock");
    assert!(
        app.accumulated_paused >= Duration::from_secs(31),
        "paused interval should be accumulated, got {:?}",
        app.accumulated_paused
    );
    let pos = app.effective_position().unwrap();
    assert!(
        (pos - 12.0).abs() < 1.0,
        "resume should continue from ~12s, got {pos}"
    );

    // Ten seconds of real playback after resume → active line advances to 22.
    app.play_started_at = Some(app.play_started_at.unwrap() - Duration::from_secs(10));
    let pos = app.effective_position().unwrap();
    assert!((pos - 22.0).abs() < 1.0, "expected ~22s, got {pos}");
    let frame = rendered_draw(&mut app, 80, 24);
    assert!(
        frame.contains("▸ [0:22] line-22"),
        "expected active line 22 after resume:\n{frame}"
    );
}

#[test]
fn lyrics_auto_follow_manual_scroll_and_f_resume() {
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let (_d, cat, audio) = synced_fixture(96_000);
    let mut app = App::new(cat, Box::new(FakePlayer::afplay_like(seeks)), None, None);
    start_with_sidecar_lyrics(&mut app, &audio);

    set_position(&mut app, 40.0);

    // Follow mode scrolls so the active line (beyond the initial viewport) is
    // visible.
    let frame = rendered_draw(&mut app, 80, 24);
    assert!(
        frame.contains("▸ [0:40] line-40"),
        "auto-follow should bring active line 40 into view:\n{frame}"
    );
    assert!(
        !frame.contains("line-00"),
        "top lines should have scrolled away:\n{frame}"
    );

    // Manual scroll holds the stored offset even though the song advances.
    app.lyrics_manual_scroll = true;
    if let Some(Overlay::Lyrics { scroll, .. }) = &mut app.overlay {
        *scroll = 0;
    }
    let frame = rendered_draw(&mut app, 80, 24);
    assert!(
        frame.contains("line-00"),
        "manual scroll should hold at the top:\n{frame}"
    );
    assert!(
        !frame.contains("line-40"),
        "manual scroll must not jump to the active line:\n{frame}"
    );

    // `f` resumes follow and jumps back to the active line.
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE),
    );
    assert!(!app.lyrics_manual_scroll, "'f' clears manual scroll");
    let frame = rendered_draw(&mut app, 80, 24);
    assert!(
        frame.contains("▸ [0:40] line-40"),
        "'f' should resume follow on line 40:\n{frame}"
    );

    // Follow keeps working as playback advances.
    set_position(&mut app, 50.0);
    let frame = rendered_draw(&mut app, 80, 24);
    assert!(
        frame.contains("▸ [0:50] line-50"),
        "auto-follow should keep up with line 50:\n{frame}"
    );
}

#[test]
fn progress_shows_moving_elapsed_time_when_duration_unknown() {
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let (_d, cat, audio) = synced_fixture(96_000);
    let mut app = App::new(cat, Box::new(FakePlayer::afplay_like(seeks)), None, None);

    // Stopped: truly no position and no duration.
    let bar = rendered_in(100, 2, |f, area| player_bar::render(f, area, &app));
    assert!(
        bar.contains("0% --:-- / --:--"),
        "stopped bar should show 0% --:-- / --:--:\n{bar}"
    );

    app.switch_sample_rate = false;
    app.play_in_context_ids(vec!["t1".into()], "t1");

    set_position(&mut app, 12.0);
    let bar = rendered_in(100, 2, |f, area| player_bar::render(f, area, &app));
    assert!(
        bar.contains("0:12 / --:--"),
        "mini bar should show elapsed time with unknown total:\n{bar}"
    );
    assert!(
        !bar.contains("--:-- / --:--"),
        "mini bar must not freeze at --:-- / --:--:\n{bar}"
    );
    assert!(
        bar.contains("0%"),
        "unknown duration has no percentage fill:\n{bar}"
    );

    // Time moves on: the label follows.
    set_position(&mut app, 15.0);
    let bar = rendered_in(100, 2, |f, area| player_bar::render(f, area, &app));
    assert!(
        bar.contains("0:15 / --:--"),
        "mini bar should advance elapsed time:\n{bar}"
    );

    let panel = rendered_in(42, 20, |f, area| now_playing_panel::render(f, area, &app));
    assert!(
        panel.contains("0:15 / --:--"),
        "now-playing panel should show elapsed time with unknown total:\n{panel}"
    );

    let big = rendered_in(100, 10, |f, area| player_bar_big::render_big(f, area, &app));
    assert!(
        big.contains("0:15 / --:--"),
        "big bar should show elapsed time with unknown total:\n{big}"
    );

    // Silence unused doc test marker.
    let _ = &audio;
}

#[test]
fn seek_updates_effective_position_for_hires_track() {
    let seeks = Rc::new(RefCell::new(Vec::new()));
    let (_d, cat, audio) = synced_fixture(192_000);
    let mut app = App::new(
        cat,
        Box::new(FakePlayer::hires_like(100.0, 180.0, seeks.clone())),
        None,
        None,
    );
    app.switch_sample_rate = false;
    app.play_in_context_ids(vec!["t1".into()], "t1");
    let _ = &audio;
    set_position(&mut app, 10.0);

    // Hi-res: raw mpv position (100s) is ignored in favour of wall-clock (10s).
    let pos = app.effective_position().unwrap();
    assert!(
        (pos - 10.0).abs() < 0.5,
        "hi-res effective position should use wall clock, got {pos}"
    );

    // `.` seeks +5s relative to the effective position; the estimate moves too.
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::Char('.'), KeyModifiers::NONE),
    );
    assert_eq!(seeks.borrow().as_slice(), &[5.0]);
    let pos = app.effective_position().unwrap();
    assert!(
        (pos - 15.0).abs() < 0.5,
        "seek forward should move effective position to ~15s, got {pos}"
    );

    // `,` seeks -5s.
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::Char(','), KeyModifiers::NONE),
    );
    assert_eq!(seeks.borrow().as_slice(), &[5.0, -5.0]);
    let pos = app.effective_position().unwrap();
    assert!(
        (pos - 10.0).abs() < 0.5,
        "seek back should move effective position to ~10s, got {pos}"
    );

    // Absolute seek (used by progress-bar clicks) also re-anchors the clock.
    app.seek_to(90.0);
    let pos = app.effective_position().unwrap();
    assert!(
        (pos - 90.0).abs() < 1.0,
        "absolute seek should set effective position to ~90s, got {pos}"
    );
    assert_eq!(seeks.borrow().len(), 3);

    // Seeking while paused keeps the track paused at the new position.
    app.toggle_pause();
    assert!(app.pause_started_at.is_some());
    app.seek_by(10.0);
    let pos = app.effective_position().unwrap();
    assert!(
        (pos - 100.0).abs() < 1.0,
        "seek while paused should land at ~100s, got {pos}"
    );
    app.pause_started_at = Some(Instant::now() - Duration::from_secs(20));
    let pos = app.effective_position().unwrap();
    assert!(
        (pos - 100.0).abs() < 1.0,
        "time passing while paused after seek must not advance position, got {pos}"
    );
}
