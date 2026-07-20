use anyhow::Result;
use clap::{Parser, Subcommand};

use crate::config::{config_path, Config};

#[derive(Parser, Debug)]
#[command(name = "jukebox", version, about = "Filtered-lossless jukebox")]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
    /// Increase feedback verbosity: `-v` = verbose (show the YT provider
    /// label even when Ready), `-vv` = debug (also show a per-tick counter).
    /// Mutually exclusive with `--quiet` (quiet wins).
    #[arg(short = 'v', long = "verbose", action = clap::ArgAction::Count)]
    pub verbose: u8,
    /// Suppress non-error footer output (the key-hint bar + transient
    /// success messages). Errors + provider-state labels still show.
    /// Overrides `--verbose` when both are given.
    #[arg(short = 'q', long = "quiet")]
    pub quiet: bool,
    /// Set the lossless source directory (skips the first-run prompt).
    /// Example: `jukebox --source ~/Music/lossless` or `jukebox --source /mnt/flac`.
    /// The filtered-lossless output dir is derived as the
    /// `DEFAULT_FILTERED_DIR_NAME` sibling unless `--filtered` is also given.
    #[arg(long = "source", global = true)]
    pub source: Option<String>,
    /// Override the filtered-lossless output directory (default: sibling of
    /// `--source` named `filtered_lossless`).
    #[arg(long = "filtered", global = true)]
    pub filtered: Option<String>,
}

/// Verbosity level resolved from the `--verbose`/`--quiet` CLI flags. Stored
/// on [`crate::tui::app::App`] and consulted by the footer / view layer to
/// decide how much chrome to render. `Quiet` shows only errors; `Normal` is
/// the default hint bar; `Verbose` shows the YT provider label even when
/// Ready; `Debug` adds a per-tick diagnostic counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Verbosity {
    Quiet,
    #[default]
    Normal,
    Verbose,
    Debug,
}

impl Verbosity {
    /// Resolve the level from the parsed CLI flags. `quiet` (a bool)
    /// wins over `verbose` (a count): `jukebox -qv` is Quiet. `verbose`
    /// counts as: 0 → Normal, 1 → Verbose, 2+ → Debug.
    pub fn from_flags(quiet: bool, verbose: u8) -> Self {
        if quiet {
            return Verbosity::Quiet;
        }
        match verbose {
            0 => Verbosity::Normal,
            1 => Verbosity::Verbose,
            _ => Verbosity::Debug,
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Launch the TUI (default).
    Play,
    /// Run standardize.sh then rebuild the search index.
    Sync,
    /// Build/rebuild the Tantivy search index from catalog.json.
    Index,
    /// Open configuration (re-run the source-directory prompt if not yet set).
    /// With args: `jukebox config set source_dir <path>` or
    /// `jukebox config set filtered_dir <path>` to update fields non-
    /// interactatively. `jukebox config` with no args prints the config path.
    Config {
        /// e.g. `set source_dir /mnt/flac` or `set filtered_dir /tmp/out`
        #[arg(trailing_var_arg = true)]
        args: Vec<String>,
    },
    /// One-shot CLI search.
    Search {
        /// query string
        query: Vec<String>,
    },
}

/// Load config, or run the first-run prompt then load. When `--source` is
/// provided on the CLI, skips the interactive prompt and saves directly.
pub fn ensure_config() -> Result<Config> {
    ensure_config_with(None, None)
}

/// Load config with optional `--source` / `--filtered` overrides from the
/// CLI. When `source` is provided, skips the first-run prompt.
pub fn ensure_config_with(source: Option<String>, filtered: Option<String>) -> Result<Config> {
    if let Some(src) = source {
        let src_path = expand_tilde(&src)?;
        let cfg = if let Some(filt) = filtered {
            Config {
                filtered_dir: expand_tilde(&filt)?,
                ..Config::default_for(src_path)
            }
        } else {
            Config::default_for(src_path)
        };
        cfg.save()?;
        return Ok(cfg);
    }
    if let Some(cfg) = Config::load()? {
        if cfg.source_dir.as_os_str().is_empty() {
            first_run()?;
        } else {
            return Ok(cfg);
        }
    } else {
        first_run()?;
    }
    Config::load()?.ok_or_else(|| anyhow::anyhow!("config still missing after first-run"))
}

/// Expand `~` to the user's home directory. Passes through absolute and
/// relative paths unchanged. Exported so `main.rs` can use it for `config set`.
pub fn expand_tilde(s: &str) -> Result<std::path::PathBuf> {
    let p = std::path::PathBuf::from(s);
    if let Some(rest) = s.strip_prefix("~/") {
        let home = dirs::home_dir()
            .ok_or_else(|| anyhow::anyhow!("could not resolve home directory for ~ expansion"))?;
        return Ok(home.join(rest));
    }
    if s == "~" {
        let home = dirs::home_dir()
            .ok_or_else(|| anyhow::anyhow!("could not resolve home directory for ~ expansion"))?;
        return Ok(home);
    }
    Ok(p)
}

/// Printed after first-run saves the config. The catalog is not built until
/// `jukebox sync` runs, so without this hint a fresh setup terminates with a
/// saved config but no library and no obvious next step.
pub const NEXT_STEP_HINT: &str =
    "Next: run `jukebox sync` to index your library, then `jukebox` to play.";

fn first_run() -> Result<()> {
    eprintln!("Welcome to jukebox. Let's configure your library.");
    // Default to ~/<DEFAULT_SOURCE_DIR_NAME> (no hardcoded "Music" parent —
    // the user's library can live anywhere). The prompt accepts any path.
    let default = dirs::home_dir()
        .map(|h| h.join(crate::config::DEFAULT_SOURCE_DIR_NAME))
        .unwrap_or_default();
    let source = crate::prompt::prompt_source_dir(&default)?;
    let cfg = Config::default_for(source);
    cfg.save()?;
    eprintln!("Saved config to {}", config_path().display());
    eprintln!("{NEXT_STEP_HINT}");
    Ok(())
}
