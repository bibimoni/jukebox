use jukebox::config::{
    config_path, legacy_config_path, validate_source_dir, Config, DEFAULT_FILTERED_DIR_NAME,
    DEFAULT_SOURCE_DIR_NAME,
};
use jukebox::tui::app::App;
use std::fs;
use std::sync::Mutex;
use tempfile::tempdir;

// We can't fully control $XDG_CONFIG_HOME here, so test save/load roundtrip
// via a direct path by using the public save/load that target config_path().
// Instead, test the bits we can control deterministically.

// Tests below mutate process-global env vars (HOME, XDG_CONFIG_HOME). Serialize
// them so they don't race under the default parallel test runner.
static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn default_for_sets_filtered_sibling() {
    let cfg = Config::default_for("/Users/distiled/Music/lossless".into());
    assert_eq!(
        cfg.source_dir,
        std::path::Path::new("/Users/distiled/Music/lossless")
    );
    assert_eq!(
        cfg.filtered_dir,
        std::path::Path::new("/Users/distiled/Music/filtered_lossless")
    );
    assert_eq!(cfg.version, 1);
}

#[test]
fn validate_rejects_missing_dir() {
    let r = validate_source_dir(std::path::Path::new("/nonexistent/xyz"));
    assert!(r.is_err());
}

#[test]
fn validate_rejects_dir_without_flac() {
    let d = tempdir().unwrap();
    fs::write(d.path().join("not-audio.txt"), b"x").unwrap();
    assert!(validate_source_dir(d.path()).is_err());
}

#[test]
fn save_then_load_roundtrip() {
    let _guard = ENV_LOCK.lock().unwrap();
    // Use a temp HOME so config_path() lands in our tempdir.
    let tmp = tempdir().unwrap();
    // HOME-based fallback is what dirs::config_dir() uses on macOS when XDG unset.
    std::env::set_var("HOME", tmp.path());
    std::env::remove_var("XDG_CONFIG_HOME");
    let cfg = Config::default_for(tmp.path().join("lossless"));
    cfg.save().unwrap();
    let loaded = Config::load().unwrap().expect("config should exist");
    assert_eq!(loaded.source_dir, cfg.source_dir);
    assert_eq!(loaded.filtered_dir, cfg.filtered_dir);
    let p = config_path();
    assert_eq!(p.file_name().unwrap(), "config.yaml");
    assert!(
        p.starts_with(tmp.path()),
        "config_path {p:?} should be under temp HOME"
    );
    let meta = fs::metadata(p).unwrap();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(meta.permissions().mode() & 0o777, 0o700);
}

#[test]
fn load_returns_none_when_missing() {
    let _guard = ENV_LOCK.lock().unwrap();
    let tmp = tempdir().unwrap();
    std::env::set_var("HOME", tmp.path());
    std::env::remove_var("XDG_CONFIG_HOME");
    assert!(Config::load().unwrap().is_none());
}

#[test]
fn load_falls_back_to_legacy_config_yml() {
    let _guard = ENV_LOCK.lock().unwrap();
    let tmp = tempdir().unwrap();
    std::env::set_var("HOME", tmp.path());
    std::env::remove_var("XDG_CONFIG_HOME");
    let cfg = Config::default_for(tmp.path().join("lossless"));
    let p = legacy_config_path();
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(
        &p,
        format!(
            "version: 1\nsource_dir: \"{}\"\nfiltered_dir: \"{}\"\nplayer: mpv\nmpv_socket: \"/tmp/jukebox.sock\"\nswitch_sample_rate: true\n",
            cfg.source_dir.display(),
            cfg.filtered_dir.display()
        ),
    )
    .unwrap();

    let loaded = Config::load().unwrap().expect("legacy config should load");

    assert_eq!(loaded.source_dir, cfg.source_dir);
    assert_eq!(loaded.filtered_dir, cfg.filtered_dir);
}

#[test]
fn malformed_tui_config_records_startup_warning() {
    let _guard = ENV_LOCK.lock().unwrap();
    let tmp = tempdir().unwrap();
    std::env::set_var("XDG_CONFIG_HOME", tmp.path());
    let config_dir = tmp.path().join("jukebox");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("tui.yaml"), b"keybindings: [not valid").unwrap();
    let catalog = jukebox::catalog::Catalog {
        version: 1,
        built_at: String::new(),
        source_root: tmp.path().join("lossless"),
        tracks: Vec::new(),
    };

    let app = App::new(
        catalog,
        Box::new(jukebox::player::StubPlayer::default()),
        None,
        None,
    );

    let toast = app
        .keymap
        .warnings()
        .first()
        .expect("startup warning should be recorded");
    assert!(
        toast.contains("tui.yaml malformed"),
        "unexpected toast: {toast}"
    );
}

// ---------------------------------------------------------------------------
// Folder-name defaults: single source of truth (no hardcoded strings)
// ---------------------------------------------------------------------------

#[test]
fn default_dir_name_constants_match_expected_values() {
    assert_eq!(DEFAULT_SOURCE_DIR_NAME, "lossless");
    assert_eq!(DEFAULT_FILTERED_DIR_NAME, "filtered_lossless");
}

#[test]
fn default_for_derives_filtered_dir_from_constant() {
    let cfg = Config::default_for(std::path::PathBuf::from("/home/u/Music/lossless"));
    assert_eq!(
        cfg.filtered_dir,
        std::path::PathBuf::from("/home/u/Music/filtered_lossless"),
        "filtered_dir should be the DEFAULT_FILTERED_DIR_NAME sibling of source_dir"
    );
}

#[test]
fn standardize_sh_defaults_match_rust_constants() {
    // The bash fallback defaults in standardize.sh MUST match the Rust
    // constants so `jukebox sync` and `jukebox` agree on the library layout.
    let script =
        std::fs::read_to_string("scripts/standardize.sh").expect("standardize.sh should exist");
    assert!(
        script.contains(&format!("$HOME/{DEFAULT_SOURCE_DIR_NAME}")),
        "standardize.sh fallback should reference DEFAULT_SOURCE_DIR_NAME ({DEFAULT_SOURCE_DIR_NAME})"
    );
    assert!(
        script.contains(&format!("$HOME/{DEFAULT_FILTERED_DIR_NAME}")),
        "standardize.sh fallback should reference DEFAULT_FILTERED_DIR_NAME ({DEFAULT_FILTERED_DIR_NAME})"
    );
    // No hardcoded "Music" parent — the library can live anywhere.
    assert!(
        !script.contains("$HOME/Music/"),
        "standardize.sh should NOT hardcode ~/Music/ as the parent folder"
    );
}
