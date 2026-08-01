// Minimal Kitty graphics test: draws a small red 4×4 PNG inline via the
// Kitty Graphics Protocol, wrapped in tmux passthrough when TMUX is set.
// Run: cargo run --release --example kitty_test
// If you see a tiny red square in your terminal, Kitty graphics work.

use jukebox::artwork::kitty;
use jukebox::artwork::Artwork;

fn main() -> anyhow::Result<()> {
    // Build a 4×4 solid red RGBA image.
    let w = 4u32;
    let h = 4u32;
    let pixels: Vec<u8> = (0..(w * h * 4))
        .map(|i| match i % 4 {
            0 => 255, // R
            1 => 0,   // G
            2 => 0,   // B
            _ => 255, // A
        })
        .collect();
    let art = Artwork {
        pixels,
        width: w,
        height: h,
    };

    // Encode as PNG.
    let png = kitty::artwork_to_png(&art)?;
    eprintln!("PNG: {} bytes, {}×{}", png.len(), art.width, art.height);

    // Write the Kitty graphics escape sequence at row 5, col 2.
    let mut stdout = std::io::stdout();
    eprintln!(
        "TMUX={} kitty={} is_tmux={}",
        std::env::var("TMUX")
            .map(|s| !s.is_empty())
            .unwrap_or(false),
        kitty::is_kitty(),
        kitty::is_tmux()
    );
    kitty::write_kitty_image(&mut stdout, &png, art.width, art.height, 2, 5, 2)?;
    eprintln!("Sent Kitty graphics escape sequence. You should see a 4×4 red square above.");
    Ok(())
}
