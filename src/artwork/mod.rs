//! Album artwork: local cover discovery + YouTube thumbnail fetch + decode
//! + downscale + half-block cell rendering for the Now Playing Deck.
//!
//! The deck's `DeckState::artwork` flag (default OFF per RC19-D15) toggles
//! whether the deck renders the art panel. When ON and a track is playing,
//! the deck resolves the cover (local file or YouTube thumbnail), decodes +
//! downscales it to 16×16 px, and renders it as a 16-col × 8-row panel of
//! half-block cells (▀) where each cell packs two vertical pixels (fg = top
//! pixel color, bg = bottom pixel color). This works in every terminal that
//! supports 24-bit color; ASCII/no-color mode skips the panel.

pub mod kitty;

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ratatui::style::Color;

/// Decoded RGBA artwork. `pixels` is `width * height * 4` bytes (R,G,B,A per
/// pixel, row-major, top-to-bottom).
#[derive(Clone, Debug)]
pub struct Artwork {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// One terminal cell of half-block art. `top` is the upper pixel's color (the
/// ▀ glyph's foreground); `bottom` is the lower pixel's color (the cell's
/// background).
#[derive(Clone, Copy, Debug)]
pub struct HalfBlockCell {
    pub top: Color,
    pub bottom: Color,
}

/// Default cover-art filenames (lowercased). Used when no `ArtworkConfig` is
/// loaded. Kept in sync with `ArtworkConfig::default().cover_names` (in
/// `tui/keymap.rs`) and `config/tui.yaml`.
static DEFAULT_COVER_NAMES: &[&str] = &[
    "cover.jpg",
    "cover.jpeg",
    "cover.png",
    "folder.jpg",
    "folder.jpeg",
    "folder.png",
    "album.jpg",
    "album.jpeg",
    "album.png",
    "albumart.jpg",
    "albumart.jpeg",
    "albumart.png",
];

/// Discover the cover-art file for a local track.
///
/// `track_path` is the resolved file path (from `Track::resolve_source`, which
/// standardize.sh encodes as the **real** lossless file — `catalog.source_root`
/// is the absolute lossless dir, so `resolve_source` returns
/// `<music>/lossless/<album>/01.flac`, NOT the `filtered_lossless` symlink).
/// The album dir is the track's parent; we scan it (case-insensitive) for the
/// candidate names in `cover_names`. No hardcoded folder names — the path comes
/// from the catalog config, which standardize.sh owns, and the candidate names
/// come from `ArtworkConfig.cover_names`.
pub fn discover_local_cover(track_path: &Path) -> Option<PathBuf> {
    let defaults: Vec<String> = DEFAULT_COVER_NAMES.iter().map(|s| s.to_string()).collect();
    discover_local_cover_with_names(track_path, &defaults)
}

/// Same as `discover_local_cover` but with caller-supplied candidate names
/// (from `ArtworkConfig.cover_names`). Each name is matched case-insensitively
/// against the album directory's entries, in the order given.
pub fn discover_local_cover_with_names(
    track_path: &Path,
    cover_names: &[String],
) -> Option<PathBuf> {
    let album_dir = track_path.parent()?;
    scan_for_cover_with_names(album_dir, cover_names)
}

/// Default cover-art filenames
fn scan_for_cover_with_names(dir: &Path, cover_names: &[String]) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut by_name: std::collections::HashMap<String, PathBuf> = std::collections::HashMap::new();
    for e in entries.flatten() {
        let path = e.path();
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            by_name.insert(name.to_ascii_lowercase(), path);
        }
    }
    for candidate in cover_names {
        let key = candidate.to_ascii_lowercase();
        if let Some(p) = by_name.get(&key) {
            return Some(p.clone());
        }
    }
    None
}

/// Build the YouTube thumbnail URL for a video id using the default quality
/// (`hqdefault`). For custom quality (from `ArtworkConfig`), use
/// `youtube_thumbnail_url_with_quality`.
pub fn youtube_thumbnail_url(video_id: &str) -> String {
    youtube_thumbnail_url_with_quality(video_id, "hqdefault")
}

/// Build the YouTube thumbnail URL for a video id with a custom quality
/// suffix. Common qualities: `hqdefault` (480×360, default), `mqdefault`
/// (320×180), `sddefault` (640×480), `maxresdefault` (1280×720, may not exist
/// for all videos). No auth required — these are public CDN URLs.
pub fn youtube_thumbnail_url_with_quality(video_id: &str, quality: &str) -> String {
    format!("https://i.ytimg.com/vi/{video_id}/{quality}.jpg")
}

/// Load an image file, downscale to `target_w`×`target_h` (nearest-neighbor
/// via `imageops::thumbnail`, preserves aspect by stretching to exact target
/// dims — album art is square so this is a no-op in practice), and return the
/// RGBA buffer.
pub fn load_and_downscale(path: &Path, target_w: u32, target_h: u32) -> Result<Artwork> {
    let bytes =
        std::fs::read(path).with_context(|| format!("reading artwork {}", path.display()))?;
    decode_and_downscale(&bytes, target_w, target_h)
        .with_context(|| format!("decoding artwork {}", path.display()))
}

/// Decode image bytes (JPEG or PNG) and downscale to the target dimensions.
/// Exposed so the YouTube fetch path (which has bytes, not a path) can share
/// the decode logic.
pub fn decode_and_downscale(bytes: &[u8], target_w: u32, target_h: u32) -> Result<Artwork> {
    use image::ImageReader;
    use std::io::Cursor;
    let img = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .context("guessing image format")?
        .decode()
        .context("decoding image")?;
    let resized = img.thumbnail(target_w, target_h);
    let rgba = resized.to_rgba8();
    let width = rgba.width();
    let height = rgba.height();
    Ok(Artwork {
        pixels: rgba.into_raw(),
        width,
        height,
    })
}

/// Fetch a YouTube thumbnail over HTTP (blocking — run on a background
/// thread). Returns the decoded + downscaled artwork. Uses the default
/// quality (`hqdefault`).
pub fn fetch_youtube_thumbnail(video_id: &str, target_w: u32, target_h: u32) -> Result<Artwork> {
    fetch_youtube_thumbnail_with_quality(video_id, target_w, target_h, "hqdefault")
}

/// Same as `fetch_youtube_thumbnail` but with a custom quality suffix (from
/// `ArtworkConfig.youtube_thumbnail_quality`).
pub fn fetch_youtube_thumbnail_with_quality(
    video_id: &str,
    target_w: u32,
    target_h: u32,
    quality: &str,
) -> Result<Artwork> {
    let url = youtube_thumbnail_url_with_quality(video_id, quality);
    let resp = ureq::get(&url)
        .call()
        .context("fetching YouTube thumbnail")?;
    let mut reader = resp.into_reader();
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .context("reading YouTube thumbnail body")?;
    decode_and_downscale(&bytes, target_w, target_h).context("decoding YouTube thumbnail")
}

/// Render an `Artwork` as a grid of half-block cells. Each cell packs two
/// vertical pixels (top = foreground ▀, bottom = background). The output is
/// `ceil(height/2)` rows × `width` cols. Caller maps each `HalfBlockCell` to a
/// ratatui `Cell` with char `▀` and the given fg/bg.
pub fn render_half_block_cells(art: &Artwork) -> Vec<Vec<HalfBlockCell>> {
    let w = art.width as usize;
    let h = art.height as usize;
    let rows = h.div_ceil(2);
    let mut out = Vec::with_capacity(rows);
    for row in 0..rows {
        let mut line = Vec::with_capacity(w);
        for col in 0..w {
            let top = pixel_at(&art.pixels, w, h, col, row * 2);
            let bottom = pixel_at(&art.pixels, w, h, col, row * 2 + 1);
            line.push(HalfBlockCell {
                top: rgb_to_color(top),
                bottom: rgb_to_color(bottom),
            });
        }
        out.push(line);
    }
    out
}

/// Read the RGB triple at (x, y) from an RGBA buffer. Out-of-bounds y (the
/// last row of an odd-height image) returns black so the bottom half-block
/// is invisible (matches the terminal's default bg visually when the cell
/// bg is black — acceptable for the rare non-square thumbnail crop).
fn pixel_at(pixels: &[u8], w: usize, h: usize, x: usize, y: usize) -> [u8; 3] {
    if y >= h {
        return [0, 0, 0];
    }
    let idx = (y * w + x) * 4;
    if idx + 2 < pixels.len() {
        [pixels[idx], pixels[idx + 1], pixels[idx + 2]]
    } else {
        [0, 0, 0]
    }
}

fn rgb_to_color(rgb: [u8; 3]) -> Color {
    Color::Rgb(rgb[0], rgb[1], rgb[2])
}
