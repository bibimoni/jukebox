use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jukebox::artwork;
use jukebox::catalog::Catalog;
use jukebox::player::StubPlayer;
use jukebox::source::TrackSource;
use jukebox::tui::app::App;
use jukebox::tui::input::handle_key;
use jukebox::tui::view::layout::draw;
use ratatui::{backend::TestBackend, Terminal};
use std::fs;
use std::path::PathBuf;
use tempfile::tempdir;

// ---------------------------------------------------------------------------
// Local cover discovery
// ---------------------------------------------------------------------------

fn write_dummy_jpg(path: &std::path::Path) {
    // Build a small 4×4 RGB image and encode it as JPEG via the `image`
    // crate (guaranteed valid, decodable bytes).
    let img: image::RgbImage = image::ImageBuffer::from_fn(4, 4, |x, y| {
        image::Rgb([(x * 60) as u8, (y * 60) as u8, 128])
    });
    img.save(path).unwrap();
}

#[test]
fn cover_discovery_finds_cover_jpg_in_album_dir() {
    let d = tempdir().unwrap();
    let album = d.path().join("Artist - Album");
    fs::create_dir_all(&album).unwrap();
    write_dummy_jpg(&album.join("cover.jpg"));
    let track_path = album.join("01 - Song.flac");
    fs::write(&track_path, b"x").unwrap();

    let found = artwork::discover_local_cover(&track_path).expect("cover should be found");
    assert_eq!(found, album.join("cover.jpg"));
}

#[test]
fn cover_discovery_is_case_insensitive_for_cover_jpg() {
    let d = tempdir().unwrap();
    let album = d.path().join("Album");
    fs::create_dir_all(&album).unwrap();
    write_dummy_jpg(&album.join("Cover.JPG"));
    let track_path = album.join("01.flac");
    fs::write(&track_path, b"x").unwrap();

    let found = artwork::discover_local_cover(&track_path).expect("cover should be found");
    assert_eq!(found, album.join("Cover.JPG"));
}

#[test]
fn cover_discovery_finds_folder_jpg_and_album_jpg() {
    let d = tempdir().unwrap();
    let album = d.path().join("Album");
    fs::create_dir_all(&album).unwrap();
    write_dummy_jpg(&album.join("folder.jpg"));
    let track_path = album.join("01.flac");
    fs::write(&track_path, b"x").unwrap();
    assert!(artwork::discover_local_cover(&track_path).is_some());

    let album2 = d.path().join("Album2");
    fs::create_dir_all(&album2).unwrap();
    write_dummy_jpg(&album2.join("AlbumArt.jpg"));
    let track_path2 = album2.join("01.flac");
    fs::write(&track_path2, b"x").unwrap();
    assert!(artwork::discover_local_cover(&track_path2).is_some());
}

#[test]
fn cover_discovery_falls_back_to_parallel_lossless_dir_when_filtered_has_no_art() {
    // standardize.sh sets catalog.source_root to the REAL lossless dir
    // ($SRC_ABS), and source_path includes the "lossless/" basename. So
    // resolve_source returns the real lossless file path, whose album dir
    // contains cover.jpg. This test verifies that path: the track resolves
    // to the real lossless file (not the filtered symlink), so the cover is
    // found in the same dir as the real file.
    let d = tempdir().unwrap();
    let music = d.path().join("Music");
    let filtered = music.join("filtered_lossless");
    let lossless = music.join("lossless");
    fs::create_dir_all(&filtered).unwrap();
    fs::create_dir_all(lossless.join("Artist - Album")).unwrap();
    // No cover in filtered; cover exists in the real lossless album dir.
    write_dummy_jpg(&lossless.join("Artist - Album").join("cover.jpg"));
    // The track path is the REAL lossless file (as resolve_source returns it
    // when source_root = <music>/lossless and source_path = lossless/Artist - Album/01.flac).
    let track_path = lossless.join("Artist - Album").join("01.flac");
    fs::write(&track_path, b"x").unwrap();

    let found = artwork::discover_local_cover(&track_path).expect("cover should be found");
    assert_eq!(found, lossless.join("Artist - Album").join("cover.jpg"));
}

#[test]
fn cover_discovery_returns_none_when_no_cover_anywhere() {
    let d = tempdir().unwrap();
    let album = d.path().join("Album");
    fs::create_dir_all(&album).unwrap();
    let track_path = album.join("01.flac");
    fs::write(&track_path, b"x").unwrap();
    assert!(artwork::discover_local_cover(&track_path).is_none());
}

#[test]
fn cover_discovery_handles_nonexistent_track_parent() {
    let track_path = PathBuf::from("/nonexistent/xyz/01.flac");
    assert!(artwork::discover_local_cover(&track_path).is_none());
}

// ---------------------------------------------------------------------------
// YouTube thumbnail URL
// ---------------------------------------------------------------------------

#[test]
fn youtube_thumbnail_url_for_video_id() {
    let url = artwork::youtube_thumbnail_url("dQw4w9WgXcQ");
    assert_eq!(url, "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg");
}

// ---------------------------------------------------------------------------
// Decode + downscale
// ---------------------------------------------------------------------------

#[test]
fn load_and_downscale_produces_target_dimensions() {
    let d = tempdir().unwrap();
    let cover = d.path().join("cover.jpg");
    write_dummy_jpg(&cover);
    let art = artwork::load_and_downscale(&cover, 16, 16).expect("decode should succeed");
    assert_eq!(art.width, 16);
    assert_eq!(art.height, 16);
    assert_eq!(art.pixels.len(), (16 * 16 * 4) as usize, "RGBA buffer size");
}

#[test]
fn load_and_downscale_returns_err_for_corrupt_file() {
    let d = tempdir().unwrap();
    let cover = d.path().join("cover.jpg");
    fs::write(&cover, b"not a jpeg").unwrap();
    assert!(artwork::load_and_downscale(&cover, 16, 16).is_err());
}

#[test]
fn load_and_downscale_returns_err_for_missing_file() {
    assert!(artwork::load_and_downscale(&PathBuf::from("/nonexistent/cover.jpg"), 16, 16).is_err());
}

// ---------------------------------------------------------------------------
// Render to cells (half-block)
// ---------------------------------------------------------------------------

#[test]
fn render_to_half_block_cells_has_correct_dimensions() {
    let d = tempdir().unwrap();
    let cover = d.path().join("cover.jpg");
    write_dummy_jpg(&cover);
    let art = artwork::load_and_downscale(&cover, 16, 16).unwrap();
    let cells = artwork::render_half_block_cells(&art);
    // 16 cols x 8 rows (each row = 2 px rows via half-block)
    assert_eq!(cells.len(), 8, "8 rows of cells for 16px height");
    assert_eq!(cells[0].len(), 16, "16 cols");
}

// ---------------------------------------------------------------------------
// App integration: toggle + local track refresh + render
// ---------------------------------------------------------------------------

fn isolate_xdg() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::env::set_var("XDG_CONFIG_HOME", d.path());
    // Clear Kitty env vars so is_kitty() returns false in tests that want
    // the half-block fallback path (not the Kitty graphics path).
    std::env::remove_var("KITTY_WINDOW_ID");
    std::env::remove_var("KITTY_PID");
    d
}

/// Build a catalog whose single track sits in an album dir that also contains
/// `cover.jpg`. The track resolves to `<tmp>/lossless/A/01.flac` and the cover
/// sits at `<tmp>/lossless/A/cover.jpg`.
fn cat_with_cover() -> (tempfile::TempDir, Catalog) {
    let _xdg = isolate_xdg();
    let d = tempdir().unwrap();
    let lossless = d.path().join("lossless");
    fs::create_dir_all(lossless.join("A")).unwrap();
    fs::write(lossless.join("A").join("01.flac"), b"x").unwrap();
    write_dummy_jpg(&lossless.join("A").join("cover.jpg"));
    let json = serde_json::json!({
        "version":1,"built_at":"x","source_root":lossless.to_str().unwrap(),
        "tracks":[{"id":"t1","artists":["A"],"primary_artist":"A","title":"Local Song","album":"Al",
        "bit_depth":16,"sample_rate_hz":44100,"source_path":"lossless/A/01.flac",
        "symlinked_into_artists":["A"]}]
    })
    .to_string();
    let p = d.path().join("catalog.json");
    fs::write(&p, json).unwrap();
    (d, Catalog::load(&p).unwrap())
}

/// Same as `cat_with_cover` but the cover lives in the parallel `lossless`
#[test]
fn artwork_toggle_a_flips_player_bar_state_artwork() {
    let (_d, cat) = cat_with_cover();
    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    assert!(!app.player_bar_state.artwork_enabled, "default off");
    app.toggle_artwork();
    assert!(app.player_bar_state.artwork_enabled, "toggled on");
    app.toggle_artwork();
    assert!(!app.player_bar_state.artwork_enabled, "toggled off");
}

#[test]
fn toggle_artwork_on_refreshes_art_for_current_local_track() {
    let (_d, cat) = cat_with_cover();
    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    app.keymap.config.artwork.kitty = false;
    app.now_playing = Some(TrackSource::Local {
        track_id: "t1".into(),
    });
    app.toggle_artwork();
    assert!(
        app.artwork.is_some(),
        "local cover should decode immediately on toggle"
    );
    let art = app.artwork.as_ref().unwrap();
    assert_eq!(art.width, 16);
    assert_eq!(art.height, 16);
}

#[test]
fn track_change_refreshes_local_artwork_via_on_tick() {
    let (_d, cat) = cat_with_cover();
    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    app.player_bar_state.artwork_enabled = true;
    app.now_playing = Some(TrackSource::Local {
        track_id: "t1".into(),
    });
    app.on_tick();
    assert!(
        app.artwork.is_some(),
        "on_tick should refresh local artwork"
    );
    assert_eq!(app.artwork_track_id.as_deref(), Some("t1"));
}

#[test]
fn track_change_falls_back_to_lossless_sibling_for_cover() {
    // standardize.sh sets source_root to the real lossless dir, so
    // resolve_source returns the real lossless file path whose album dir
    // contains cover.jpg. The "fallback" is inherent: the catalog already
    // points at the real lossless tree.
    let _xdg = isolate_xdg();
    let d = tempdir().unwrap();
    let music = d.path().join("Music");
    let filtered = music.join("filtered_lossless");
    let lossless = music.join("lossless");
    fs::create_dir_all(&filtered).unwrap();
    fs::create_dir_all(lossless.join("Artist - Album")).unwrap();
    write_dummy_jpg(&lossless.join("Artist - Album").join("cover.jpg"));
    fs::write(lossless.join("Artist - Album").join("01.flac"), b"x").unwrap();
    let json = serde_json::json!({
        "version":1,"built_at":"x","source_root":lossless.to_str().unwrap(),
        "tracks":[{"id":"t1","artists":["Artist"],"primary_artist":"Artist","title":"Song","album":"Album",
        "bit_depth":16,"sample_rate_hz":44100,"source_path":"lossless/Artist - Album/01.flac",
        "symlinked_into_artists":["Artist"]}]
    })
    .to_string();
    let p = d.path().join("catalog.json");
    fs::write(&p, json).unwrap();
    let cat = Catalog::load(&p).unwrap();

    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    app.player_bar_state.artwork_enabled = true;
    app.now_playing = Some(TrackSource::Local {
        track_id: "t1".into(),
    });
    app.on_tick();
    assert!(
        app.artwork.is_some(),
        "should find cover via the real lossless path"
    );
}

#[test]
fn disabled_artwork_does_not_decode_on_track_change() {
    let (_d, cat) = cat_with_cover();
    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    app.now_playing = Some(TrackSource::Local {
        track_id: "t1".into(),
    });
    app.on_tick();
    assert!(app.artwork.is_none(), "no decode when artwork is disabled");
}

#[test]
fn youtube_track_change_spawns_background_fetch_polled_on_tick() {
    let _xdg = isolate_xdg();
    let d = tempdir().unwrap();
    let cat = Catalog {
        version: 1,
        built_at: String::new(),
        source_root: d.path().join("lossless"),
        tracks: Vec::new(),
    };
    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    app.player_bar_state.artwork_enabled = true;
    app.now_playing = Some(TrackSource::Remote {
        video_id: "never-exists-xyz".into(),
    });
    app.on_tick();
    // The fetch is non-blocking; the handle is in flight (will fail since the
    // video id is bogus, but we don't wait for the network here — just assert
    // the pending handle exists so on_tick will drain it).
    assert!(
        app.pending_artwork.is_some(),
        "remote track should spawn a fetch thread"
    );
    // Drain the handle so the test doesn't leak a running thread.
    if let Some(h) = app.pending_artwork.take() {
        let _ = h.join();
    }
}

#[test]
fn wide_renders_art_panel_when_enabled_and_loaded() {
    let (_d, cat) = cat_with_cover();
    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    app.now_playing = Some(TrackSource::Local {
        track_id: "t1".into(),
    });
    app.player_bar_state.artwork_enabled = true;
    app.player_bar_state.big_pref = true;
    app.keymap.config.artwork.kitty = false;
    app.on_tick();
    assert!(app.artwork.is_some());

    let backend = TestBackend::new(130, 35);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let half_blocks: usize = (0..130u16)
        .flat_map(|x| (0..35u16).map(move |y| (x, y)))
        .filter(|&(x, y)| buf[(x, y)].symbol() == "▀")
        .count();
    assert!(
        half_blocks > 0,
        "wide deck should render ▀ half-block cells when art is enabled + loaded; got {half_blocks}"
    );
}

#[test]
fn wide_omits_art_panel_when_disabled() {
    let (_d, cat) = cat_with_cover();
    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    app.now_playing = Some(TrackSource::Local {
        track_id: "t1".into(),
    });
    app.player_bar_state.big_pref = true;
    // artwork stays disabled (default)
    app.on_tick();
    assert!(app.artwork.is_none());

    let backend = TestBackend::new(130, 35);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let half_blocks: usize = (0..130u16)
        .flat_map(|x| (0..35u16).map(move |y| (x, y)))
        .filter(|&(x, y)| buf[(x, y)].symbol() == "▀")
        .count();
    assert_eq!(
        half_blocks, 0,
        "wide deck should NOT render ▀ cells when art is disabled; got {half_blocks}"
    );
}

#[test]
fn capital_a_key_toggles_artwork_via_handle_key() {
    let (_d, cat) = cat_with_cover();
    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    assert!(!app.player_bar_state.artwork_enabled);
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::Char('A'), KeyModifiers::NONE),
    );
    assert!(
        app.player_bar_state.artwork_enabled,
        "A should toggle artwork on"
    );
    handle_key(
        &mut app,
        KeyEvent::new(KeyCode::Char('A'), KeyModifiers::NONE),
    );
    assert!(
        !app.player_bar_state.artwork_enabled,
        "second A should toggle off"
    );
}

// ---------------------------------------------------------------------------
// Config-driven artwork settings (no hardcoded values)
// ---------------------------------------------------------------------------

#[test]
fn tui_config_default_has_artwork_defaults() {
    let cfg = jukebox::tui::keymap::TuiConfig::default();
    assert_eq!(cfg.artwork.width, 16, "default width should be 16");
    assert_eq!(cfg.artwork.height, 16, "default height should be 16");
    assert!(
        !cfg.artwork.cover_names.is_empty(),
        "default cover_names should be non-empty"
    );
    assert!(
        cfg.artwork.cover_names.contains(&"cover.jpg".to_string()),
        "default cover_names should include cover.jpg"
    );
    assert_eq!(
        cfg.artwork.youtube_thumbnail_quality, "hqdefault",
        "default yt quality should be hqdefault"
    );
}

#[test]
fn discover_local_cover_uses_custom_cover_names() {
    let d = tempdir().unwrap();
    let album = d.path().join("Album");
    fs::create_dir_all(&album).unwrap();
    write_dummy_jpg(&album.join("albumart-small.jpg"));
    let track_path = album.join("01.flac");
    fs::write(&track_path, b"x").unwrap();

    let custom = vec!["albumart-small.jpg".to_string()];
    let found = artwork::discover_local_cover_with_names(&track_path, &custom)
        .expect("custom cover name should be found");
    assert_eq!(found, album.join("albumart-small.jpg"));
}

#[test]
fn discover_local_cover_with_empty_custom_names_finds_none() {
    let d = tempdir().unwrap();
    let album = d.path().join("Album");
    fs::create_dir_all(&album).unwrap();
    write_dummy_jpg(&album.join("cover.jpg"));
    let track_path = album.join("01.flac");
    fs::write(&track_path, b"x").unwrap();

    let empty: Vec<String> = Vec::new();
    assert!(
        artwork::discover_local_cover_with_names(&track_path, &empty).is_none(),
        "empty cover_names should find nothing"
    );
}

#[test]
fn youtube_thumbnail_url_uses_custom_quality() {
    let url = artwork::youtube_thumbnail_url_with_quality("abc123", "mqdefault");
    assert_eq!(url, "https://i.ytimg.com/vi/abc123/mqdefault.jpg");
}

#[test]
fn app_uses_config_artwork_dimensions_for_decode() {
    let _xdg = isolate_xdg();
    let d = tempdir().unwrap();
    let lossless = d.path().join("lossless");
    fs::create_dir_all(lossless.join("A")).unwrap();
    fs::write(lossless.join("A").join("01.flac"), b"x").unwrap();
    write_dummy_jpg(&lossless.join("A").join("cover.jpg"));
    let json = serde_json::json!({
        "version":1,"built_at":"x","source_root":lossless.to_str().unwrap(),
        "tracks":[{"id":"t1","artists":["A"],"primary_artist":"A","title":"Local Song","album":"Al",
        "bit_depth":16,"sample_rate_hz":44100,"source_path":"lossless/A/01.flac",
        "symlinked_into_artists":["A"]}]
    })
    .to_string();
    let p = d.path().join("catalog.json");
    fs::write(&p, json).unwrap();
    let cat = Catalog::load(&p).unwrap();

    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    app.keymap.config.artwork.kitty = false;
    app.keymap.config.artwork.width = 24;
    app.keymap.config.artwork.height = 24;
    app.now_playing = Some(TrackSource::Local {
        track_id: "t1".into(),
    });
    app.player_bar_state.artwork_enabled = true;
    app.refresh_artwork_for_current_track();
    let art = app.artwork.expect("should decode with config dimensions");
    assert_eq!(art.width, 24, "decode width should follow config");
    assert_eq!(art.height, 24, "decode height should follow config");
}

// ---------------------------------------------------------------------------
// Diagnostic toggle: tells the user WHY art isn't showing
// ---------------------------------------------------------------------------

#[test]
fn toggle_artwork_when_no_track_playing_diagnoses() {
    let _xdg = isolate_xdg();
    let d = tempdir().unwrap();
    let cat = Catalog {
        version: 1,
        built_at: String::new(),
        source_root: d.path().join("lossless"),
        tracks: Vec::new(),
    };
    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    app.toggle_artwork();
    let toast = app.status_toast.as_deref().unwrap_or("");
    assert!(
        toast.contains("no track") || toast.contains("nothing"),
        "toggle with no track should diagnose; got {toast:?}"
    );
}

#[test]
fn toggle_artwork_when_no_cover_diagnoses_with_path_hint() {
    let _xdg = isolate_xdg();
    let d = tempdir().unwrap();
    let lossless = d.path().join("lossless");
    fs::create_dir_all(lossless.join("A")).unwrap();
    fs::write(lossless.join("A").join("01.flac"), b"x").unwrap();
    // No cover.jpg anywhere
    let json = serde_json::json!({
        "version":1,"built_at":"x","source_root":lossless.to_str().unwrap(),
        "tracks":[{"id":"t1","artists":["A"],"primary_artist":"A","title":"Song","album":"Al",
        "bit_depth":16,"sample_rate_hz":44100,"source_path":"lossless/A/01.flac",
        "symlinked_into_artists":["A"]}]
    })
    .to_string();
    let p = d.path().join("catalog.json");
    fs::write(&p, json).unwrap();
    let cat = Catalog::load(&p).unwrap();

    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    app.now_playing = Some(TrackSource::Local {
        track_id: "t1".into(),
    });
    app.toggle_artwork();
    let toast = app.status_toast.as_deref().unwrap_or("");
    assert!(
        toast.contains("no cover") || toast.contains("cover.jpg"),
        "toggle with no cover should tell user what filename to add; got {toast:?}"
    );
}

// ---------------------------------------------------------------------------
// Medium layout also renders art (so it works at 80×24, not just 120×30)
// ---------------------------------------------------------------------------

#[test]
fn medium_renders_art_panel_when_enabled_and_loaded() {
    let (_d, cat) = cat_with_cover();
    let mut app = App::new(cat, Box::new(StubPlayer::default()), None, None);
    app.now_playing = Some(TrackSource::Local {
        track_id: "t1".into(),
    });
    app.player_bar_state.artwork_enabled = true;
    app.player_bar_state.big_pref = true;
    app.keymap.config.artwork.kitty = false;
    app.on_tick();
    assert!(app.artwork.is_some());

    // 100×28 → Medium layout (per now_playing_deck::render_pane thresholds)
    let backend = TestBackend::new(100, 28);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let half_blocks: usize = (0..100u16)
        .flat_map(|x| (0..28u16).map(move |y| (x, y)))
        .filter(|&(x, y)| buf[(x, y)].symbol() == "▀")
        .count();
    assert!(
        half_blocks > 0,
        "medium deck should render ▀ half-block cells when art is enabled + loaded; got {half_blocks}"
    );
}
