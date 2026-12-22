use jukebox::config::{config_path, Config};
use jukebox::prompt::prompt_source_dir_with;
use std::sync::Mutex;
use tempfile::tempdir;

// Tests below mutate process-global env vars (HOME, XDG_CONFIG_HOME).
// Serialize them so they don't race under the default parallel test runner.
static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn ensure_config_runs_first_run_from_stdin() {
    let _guard = ENV_LOCK.lock().unwrap();
    let tmp = tempdir().unwrap();
    std::env::set_var("HOME", tmp.path());
    std::env::remove_var("XDG_CONFIG_HOME");
    // create a valid source dir with a flac
    let src = tmp.path().join("lossless");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.flac"), b"x").unwrap();
    // feed the path on stdin
    let input = format!("{}\n", src.display());
    // We can't easily redirect stdin in a unit test; instead call prompt_source_dir
    // with a Cursor-like reader by constructing it via a helper.
    let mut buf = std::io::Cursor::new(input.into_bytes());
    let chosen = prompt_source_dir_with(&mut buf, &src).unwrap();
    assert_eq!(chosen, src.canonicalize().unwrap());
}

#[test]
fn ensure_config_with_source_flag_skips_prompt() {
    let _guard = ENV_LOCK.lock().unwrap();
    let tmp = tempdir().unwrap();
    std::env::set_var("HOME", tmp.path());
    std::env::remove_var("XDG_CONFIG_HOME");
    // Create a valid source dir with a flac
    let src = tmp.path().join("my-flac-library");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.flac"), b"x").unwrap();

    let cfg = jukebox::cli::ensure_config_with(Some(src.display().to_string()), None).unwrap();
    assert_eq!(cfg.source_dir, src);
    // filtered_dir is derived as the DEFAULT_FILTERED_DIR_NAME sibling
    assert_eq!(
        cfg.filtered_dir,
        tmp.path().join("filtered_lossless"),
        "filtered_dir should be derived as the default sibling"
    );
    // Config should be saved to disk
    assert!(config_path().exists());
    let loaded = Config::load().unwrap().unwrap();
    assert_eq!(loaded.source_dir, src);
}

#[test]
fn ensure_config_with_source_and_filtered_flags() {
    let _guard = ENV_LOCK.lock().unwrap();
    let tmp = tempdir().unwrap();
    std::env::set_var("HOME", tmp.path());
    std::env::remove_var("XDG_CONFIG_HOME");
    let src = tmp.path().join("flac");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.flac"), b"x").unwrap();
    let filt = tmp.path().join("custom-output");

    let cfg = jukebox::cli::ensure_config_with(
        Some(src.display().to_string()),
        Some(filt.display().to_string()),
    )
    .unwrap();
    assert_eq!(cfg.source_dir, src);
    assert_eq!(cfg.filtered_dir, filt);
}

#[test]
fn expand_tilde_resolves_home() {
    let _guard = ENV_LOCK.lock().unwrap();
    let tmp = tempdir().unwrap();
    std::env::set_var("HOME", tmp.path());
    let p = jukebox::cli::expand_tilde("~/music").unwrap();
    assert_eq!(p, tmp.path().join("music"));
    // Pass-through for absolute paths
    let p2 = jukebox::cli::expand_tilde("/usr/local/music").unwrap();
    assert_eq!(p2, std::path::PathBuf::from("/usr/local/music"));
    // Pass-through for relative paths
    let p3 = jukebox::cli::expand_tilde("relative/path").unwrap();
    assert_eq!(p3, std::path::PathBuf::from("relative/path"));
    // Bare ~ = home
    let p4 = jukebox::cli::expand_tilde("~").unwrap();
    assert_eq!(p4, tmp.path());
}

#[test]
fn first_run_default_is_home_lossless_not_music_lossless() {
    let _guard = ENV_LOCK.lock().unwrap();
    // The first-run prompt default should be ~/<DEFAULT_SOURCE_DIR_NAME>,
    // NOT ~/Music/<DEFAULT_SOURCE_DIR_NAME>. No hardcoded "Music" parent.
    let tmp = tempdir().unwrap();
    std::env::set_var("HOME", tmp.path());
    std::env::remove_var("XDG_CONFIG_HOME");
    // The default is computed inside first_run() (private). We assert the
    // invariant indirectly: the config template comment and standardize.sh
    // both reference $HOME/<name> (not $HOME/Music/<name>), and the
    // --source flag accepts any path. Here we just verify the standardize.sh
    // fallback (which MUST match the first-run default) has no "Music".
    let script =
        std::fs::read_to_string("scripts/standardize.sh").expect("standardize.sh should exist");
    assert!(
        !script.contains("$HOME/Music/"),
        "no hardcoded ~/Music/ parent — the library can live anywhere"
    );
}
