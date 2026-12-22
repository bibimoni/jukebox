//! Snapshot harness: renders the TUI for all 8 artwork cases in BOTH
//! half-block mode (non-Kitty) and Kitty graphics mode (full-res PNG),
//! showing what each terminal type would display.
//!
//! Usage: `cargo run --release --example artwork_snapshot`

use jukebox::artwork::{kitty, Artwork};
use jukebox::catalog::Catalog;
use jukebox::player::StubPlayer;
use jukebox::source::TrackSource;
use jukebox::tui::app::App;
use jukebox::tui::view::layout::draw;
use ratatui::{backend::TestBackend, Terminal};

fn render_half_block(app: &mut App, w: u16, h: u16, label: &str) -> usize {
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).unwrap();
    term.draw(|f| draw(f, app)).unwrap();
    let buf = term.backend().buffer();
    let count: usize = (0..w)
        .flat_map(|x| (0..h).map(move |y| (x, y)))
        .filter(|&(x, y)| buf[(x, y)].symbol() == "▀")
        .count();
    let mut snap = String::new();
    for y in 0..h {
        for x in 0..w {
            snap.push_str(buf[(x, y)].symbol());
        }
        snap.push('\n');
    }
    std::fs::write(format!("artwork_snap_{label}.txt"), &snap).unwrap();
    count
}

fn synthetic_artwork() -> Artwork {
    let w = 300u32;
    let h = 300u32;
    let pixels: Vec<u8> = (0..(w * h * 4))
        .map(|i| match i % 4 {
            0 => 200,
            1 => 40,
            2 => 40,
            _ => 255,
        })
        .collect();
    Artwork {
        pixels,
        width: w,
        height: h,
    }
}

fn main() -> anyhow::Result<()> {
    let cat = Catalog::load(std::path::Path::new(
        "/Users/distiled/Music/filtered_lossless/catalog.json",
    ))?;
    println!("Catalog: {} tracks\n", cat.tracks.len());

    // Find local tracks
    let mut local_cover: Option<String> = None;
    let mut local_nocover: Option<String> = None;
    let mut seen = std::collections::HashSet::new();
    for t in &cat.tracks {
        let full = std::path::Path::new("/Users/distiled/Music")
            .join(std::path::Path::new(&t.source_path).parent().unwrap());
        if full.join("cover.jpg").exists() && local_cover.is_none() {
            local_cover = Some(t.id.clone());
            println!("[local+cover] {} — {}", t.title, t.primary_artist);
        }
        if seen.insert(full.clone()) {
            let has = ["cover.jpg", "Cover.jpg"]
                .iter()
                .any(|n| full.join(n).exists());
            if !has && local_nocover.is_none() {
                local_nocover = Some(t.id.clone());
                println!("[local+nocover] {} — {}", t.title, t.primary_artist);
            }
        }
    }

    println!("\n=== Half-block mode (non-Kitty terminal) ===\n");
    std::env::remove_var("TERM");
    std::env::remove_var("KITTY_WINDOW_ID");

    let cases: [(&str, Option<TrackSource>, bool, bool); 8] = [
        (
            "local_cover",
            local_cover
                .clone()
                .map(|id| TrackSource::Local { track_id: id }),
            true,
            false,
        ),
        (
            "local_nocover",
            local_nocover
                .clone()
                .map(|id| TrackSource::Local { track_id: id }),
            true,
            false,
        ),
        (
            "local_disabled",
            local_cover
                .clone()
                .map(|id| TrackSource::Local { track_id: id }),
            false,
            false,
        ),
        (
            "local_nocolor",
            local_cover
                .clone()
                .map(|id| TrackSource::Local { track_id: id }),
            true,
            true,
        ),
        (
            "yt_loaded",
            Some(TrackSource::Remote {
                video_id: "dQw4w9WgXcQ".into(),
            }),
            true,
            false,
        ),
        (
            "yt_pending",
            Some(TrackSource::Remote {
                video_id: "dQw4w9WgXcQ".into(),
            }),
            true,
            false,
        ),
        (
            "yt_disabled",
            Some(TrackSource::Remote {
                video_id: "dQw4w9WgXcQ".into(),
            }),
            false,
            false,
        ),
        (
            "yt_nocolor",
            Some(TrackSource::Remote {
                video_id: "dQw4w9WgXcQ".into(),
            }),
            true,
            true,
        ),
    ];

    for (label, np, art_on, no_color) in &cases {
        if *no_color {
            std::env::set_var("NO_COLOR", "1");
        } else {
            std::env::remove_var("NO_COLOR");
        }
        let mut app = App::new(cat.clone(), Box::new(StubPlayer::default()), None, None);
        app.now_playing = np.clone();
        app.player_bar_state.artwork_enabled = *art_on;
        app.player_bar_state.big_pref = true;
        if *art_on {
            app.refresh_artwork_for_current_track();
        }
        // For yt_loaded in half-block: plant a small art (16×16)
        if label == &"yt_loaded" {
            app.pending_artwork = None;
            app.artwork = Some(synthetic_artwork());
        }
        let status = match (&app.now_playing, &app.artwork) {
            (Some(TrackSource::Local { .. }), Some(a)) => format!("{}×{}", a.width, a.height),
            (Some(TrackSource::Local { .. }), None) => "no cover".into(),
            (Some(TrackSource::Remote { .. }), Some(a)) => format!("{}×{} (yt)", a.width, a.height),
            (Some(TrackSource::Remote { .. }), None) => "pending".into(),
            (None, _) => "no track".into(),
        };
        for (w, h, layout) in [(130u16, 35u16, "wide"), (100u16, 28u16, "medium")] {
            let count = render_half_block(&mut app, w, h, &format!("{label}_{layout}"));
            println!("  {label} {layout}: {count} ▀ cells [{status}]");
        }
    }

    println!("\n=== Kitty Graphics mode (full-res PNG) ===\n");
    std::env::set_var("TERM", "kitty");
    std::env::set_var("KITTY_WINDOW_ID", "1");
    std::env::remove_var("NO_COLOR");

    for (label, np, art_on, _) in &cases {
        let mut app = App::new(cat.clone(), Box::new(StubPlayer::default()), None, None);
        app.now_playing = np.clone();
        app.player_bar_state.artwork_enabled = *art_on;
        app.player_bar_state.big_pref = true;
        if *art_on {
            app.refresh_artwork_for_current_track();
        }
        // For yt_loaded: plant synthetic art at Kitty resolution
        if label == &"yt_loaded" {
            app.pending_artwork = None;
            app.artwork = Some(synthetic_artwork());
            let art_ref = app.artwork.as_ref().unwrap();
            app.artwork_png = Some(kitty::artwork_to_png(art_ref).unwrap());
        }
        let (decode_w, decode_h) = match &app.artwork {
            Some(a) => (a.width, a.height),
            None => (0, 0),
        };
        let png_size = app.artwork_png.as_ref().map(|p| p.len()).unwrap_or(0);
        // Simulate the render to get the panel rect
        let backend = TestBackend::new(130, 35);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let rect = app.art_panel_rect.get();
        let is_kitty = kitty::is_kitty();
        println!(
            "  {label}: kitty={is_kitty} decode={decode_w}×{decode_h} png={png_size}B panel={rect:?}"
        );
    }

    std::env::remove_var("TERM");
    std::env::remove_var("KITTY_WINDOW_ID");
    Ok(())
}
