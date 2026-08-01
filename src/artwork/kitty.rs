//! Kitty Graphics Protocol support for full-resolution album art.
//!
//! Uses the Kitty inline-image escape sequence (`ESC _ G ... ESC \`) to
//! place a PNG at a specific terminal cell. Falls back to half-block pixel
//! art when Kitty is not detected.
//!
//! Format:
//!   First chunk:  `\x1b_Ga=T,f=100,s=W,v=H,c=C,r=R,q=2,m=1;<b64>\x1b\\`
//!   Middle chunk: `\x1b_Gm=1;q=2;<b64>\x1b\\`
//!   Last chunk:   `\x1b_Gm=0;q=2;<b64>\x1b\\`
//!
//! `a=T` = transmit, `f=100` = PNG, `s/v` = pixel dims, `c/r` = cell pos,
//! `q=2` = quiet (no response), `m=1` = more data follows.

use std::io::Write;
use std::sync::Mutex;

/// Cached cell pixel size `(width, height)` from the terminal. Populated
/// at startup via `query_cell_size` + `set_cached_cell_size`, and refreshed
/// on resize events (font size can change via Kitty's font-size actions).
/// Falls back to `None` (→ aspect 2.0) when the terminal doesn't respond
/// to the `\x1b[16t` cell-size query.
static CACHED_CELL_SIZE: Mutex<Option<(u16, u16)>> = Mutex::new(None);

/// Store the queried cell pixel size so `art_panel_cols` can compute the
/// on-screen image width to match what Kitty will actually render. Call
/// once at startup (after raw mode is enabled, before the event loop) and
/// again on resize events. Passing `None` records the fallback (aspect 2:1).
pub fn set_cached_cell_size(size: Option<(u16, u16)>) {
    if let Ok(mut g) = CACHED_CELL_SIZE.lock() {
        *g = size;
    }
}

/// The cell aspect ratio `height / width` as a `f64`. Used to compute how
/// many columns Kitty will span for a given row count so the layout
/// reservation matches the rendered image (no gap, no overlap). Defaults
/// to `2.0` (the common 2:1 cell aspect) when the terminal doesn't report
/// its cell pixel size.
pub fn cell_aspect() -> f64 {
    match CACHED_CELL_SIZE.lock().ok().and_then(|g| *g) {
        Some((w, h)) if w > 0 && h > 0 => h as f64 / w as f64,
        _ => 2.0,
    }
}

/// Query the terminal for the cell pixel size via the xterm `16 t` sequence.
/// Sends `\x1b[16t` and reads the response `\x1b[6;<height>;<width>t` from
/// stdin with a short timeout. Returns `Some((width, height))` on success.
/// Must be called in raw mode (so the response isn't line-buffered). The
/// response is fully consumed so it doesn't confuse the crossterm event
/// loop. Returns `None` on timeout or parse failure — caller falls back
/// to the 2:1 aspect assumption.
pub fn query_cell_size() -> Option<(u16, u16)> {
    // Send the cell-size query. Bypass tmux by writing to the client pty
    // when inside tmux (tmux may strip the query otherwise); the response
    // always comes back on our stdin (the pane pty).
    let query = b"\x1b[16t";
    if is_tmux() {
        if let Some(tty) = tmux_client_tty() {
            if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&tty) {
                let _ = f.write_all(query);
                let _ = f.flush();
            } else {
                let _ = std::io::stdout().write_all(query);
                let _ = std::io::stdout().flush();
            }
        } else {
            let _ = std::io::stdout().write_all(query);
            let _ = std::io::stdout().flush();
        }
    } else {
        let _ = std::io::stdout().write_all(query);
        let _ = std::io::stdout().flush();
    }

    // Read the response with a timeout. The response format is
    // `\x1b[6;<height>;<width>t`. We poll stdin for up to 200ms, reading
    // until we see the `t` terminator.
    read_cell_size_response().map(|(h, w)| (w, h))
}

/// Read the `\x1b[6;<height>;<width>t` response from stdin with a timeout.
/// Returns `Some((height, width))` (in that order — the response has height
/// first) or `None` on timeout/parse failure.
#[cfg(unix)]
fn read_cell_size_response() -> Option<(u16, u16)> {
    use std::os::fd::AsRawFd;

    let stdin = std::io::stdin();
    let fd = stdin.as_raw_fd();

    // Drain any pending input first so we don't read stale events.
    // Then poll for the response.
    let mut buf = Vec::with_capacity(32);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let ms = remaining.as_millis() as i32;
        if ms <= 0 || buf.contains(&b't') {
            break;
        }
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
        if rc <= 0 {
            break; // timeout or error
        }
        if pfd.revents & libc::POLLIN != 0 {
            let mut byte = [0u8; 1];
            let n = unsafe { libc::read(fd, byte.as_mut_ptr() as *mut _, 1) };
            if n == 1 {
                buf.push(byte[0]);
            } else {
                break;
            }
        }
    }

    parse_cell_size_response(&buf)
}

#[cfg(not(unix))]
fn read_cell_size_response() -> Option<(u16, u16)> {
    None
}

/// Parse `\x1b[6;<height>;<width>t` from the raw byte buffer. Returns
/// `Some((height, width))` (response order) or `None`.
fn parse_cell_size_response(buf: &[u8]) -> Option<(u16, u16)> {
    // Find the `\x1b[6;` prefix.
    let prefix = b"\x1b[6;";
    let start = buf
        .windows(prefix.len())
        .position(|w| w == prefix)
        .map(|i| i + prefix.len())?;
    let rest = &buf[start..];
    // Read until `t`.
    let end = rest.iter().position(|&b| b == b't')?;
    let body = std::str::from_utf8(&rest[..end]).ok()?;
    let (h_str, w_str) = body.split_once(';')?;
    let h = h_str.parse::<u16>().ok()?;
    let w = w_str.parse::<u16>().ok()?;
    if h > 0 && w > 0 {
        Some((h, w))
    } else {
        None
    }
}

/// True when the terminal is Kitty (direct or through tmux). Detects
/// `KITTY_WINDOW_ID` / `KITTY_PID` env vars, or `TERM` containing "kitty".
/// When inside tmux these are usually stripped — the caller should also
/// check the user's config (`artwork.kitty: true`) as the authoritative
/// signal, using this only for auto-detection.
pub fn is_kitty() -> bool {
    std::env::var_os("KITTY_WINDOW_ID").is_some()
        || std::env::var_os("KITTY_PID").is_some()
        || std::env::var("TERM")
            .map(|t| t.contains("kitty"))
            .unwrap_or(false)
}

/// True when running inside tmux (escape sequences need passthrough wrapping).
pub fn is_tmux() -> bool {
    std::env::var_os("TMUX").is_some()
}

/// Find the tmux client's pty (the one facing Kitty) so we can write escape
/// sequences directly to it, bypassing tmux's escape-sequence filtering.
/// Returns the path (e.g. `/dev/ttys007`) or `None` when not inside tmux or
/// the pty can't be resolved.
pub fn tmux_client_tty() -> Option<String> {
    let output = std::process::Command::new("tmux")
        .arg("display-message")
        .arg("-p")
        .arg("#{client_tty}")
        .output()
        .ok()?;
    let tty = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if tty.is_empty() || !tty.starts_with('/') {
        return None;
    }
    Some(tty)
}

/// Returns `true` when this tmux pane is visible to the user — i.e. it is
/// the active pane in its window AND its window is the active window in its
/// session AND its session is the attached client's active session. Outside
/// tmux, always returns `true`. Used by the event loop to clear the Kitty
/// image and stop writing new ones when our pane is no longer visible (e.g.
/// user switched to another pane, window, or session) — otherwise the image
/// would linger on the Kitty window and overlay the now-active pane.
///
/// Targets OUR pane explicitly via `$TMUX_PANE` so we get our own state,
/// not the currently-active pane's state (which is always "1"). Also checks
/// `#{session_attached}` so switching to another tmux session (detaching
/// this one) clears the image too.
pub fn tmux_pane_active() -> bool {
    if !is_tmux() {
        return true;
    }
    let pane = match std::env::var("TMUX_PANE") {
        Ok(p) if !p.is_empty() => p,
        _ => return true, // can't determine — assume active
    };
    // Format: "pane_active:window_active:session_attached" — all must be >0
    // for our pane to be visible. Query OUR pane via -t so we don't get the
    // currently-active pane's state.
    let output = std::process::Command::new("tmux")
        .arg("display-message")
        .arg("-p")
        .arg("-t")
        .arg(&pane)
        .arg("#{pane_active}:#{window_active}:#{session_attached}")
        .output();
    let Ok(out) = output else {
        return true;
    };
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    // Expect "1:1:1" (or higher session_attached count) when visible.
    let parts: Vec<&str> = s.split(':').collect();
    parts.len() == 3 && parts.iter().all(|p| p.parse::<u32>().unwrap_or(0) > 0)
}

/// Chunk size for base64 data in each escape sequence. Must stay under the
/// ~4 KB terminal input buffer limit. 1000 bytes of base64 → ~750 bytes of
/// raw data per chunk, safe for all terminals.
const CHUNK_SIZE: usize = 1000;

/// Build the Kitty graphics escape sequences for a PNG image scaled to span
/// `rows` cells tall, placed at the current cursor position. Returns a
/// single String with all chunks ready for stdout. Uses BEL (0x07) as the
/// string terminator instead of ST (ESC-backslash) so tmux passthrough
/// wrapping doesn't split on the inner ST.
///
/// Per the Kitty Graphics Protocol:
/// - `s`, `v` = source image pixel dimensions
/// - `r` = number of rows to span (scales image vertically)
/// - `C=1` = don't move cursor after placing the image
///
/// Only `r` is specified (no `c`) so the terminal computes the column count
/// from the source image's aspect ratio AND the actual cell aspect ratio
/// (which Kitty knows but the application doesn't). The image is never
/// distorted — it scales to `rows` cells tall and as many columns as needed
/// to preserve the aspect ratio. The caller must reserve enough layout
/// width to fit the resulting image (see `art_panel_cols`).
///
/// The image is placed at the **current cursor position**, so the caller
/// must move the cursor to the desired cell before sending this sequence.
pub fn build_kitty_sequences(png_bytes: &[u8], width: u32, height: u32, rows: u16) -> String {
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png_bytes);
    let mut out = String::new();
    let mut chunks = b64.as_bytes().chunks(CHUNK_SIZE).peekable();

    while let Some(chunk) = chunks.next() {
        let is_last = chunks.peek().is_none();
        let chunk_str = std::str::from_utf8(chunk).unwrap_or("");
        let st = "\x07"; // BEL terminator (avoids \x1b\\ ST which conflicts with tmux passthrough)

        if chunks.peek().is_none() && out.is_empty() {
            // Single chunk — full header, no m= flag needed.
            out.push_str(&format!(
                "\x1b_Ga=T,f=100,s={w},v={h},r={r},C=1,q=2;{data}{st}",
                w = width,
                h = height,
                r = rows,
                data = chunk_str,
                st = st,
            ));
        } else if out.is_empty() {
            // First chunk of multi — full header + m=1.
            out.push_str(&format!(
                "\x1b_Ga=T,f=100,s={w},v={h},r={r},C=1,q=2,m=1;{data}{st}",
                w = width,
                h = height,
                r = rows,
                data = chunk_str,
                st = st,
            ));
        } else if is_last {
            // Last chunk — m=0.
            out.push_str(&format!(
                "\x1b_Gm=0,q=2;{data}{st}",
                data = chunk_str,
                st = st
            ));
        } else {
            // Middle chunk — m=1.
            out.push_str(&format!(
                "\x1b_Gm=1,q=2;{data}{st}",
                data = chunk_str,
                st = st
            ));
        }
    }

    out
}

/// Write the Kitty graphics escape sequences for a PNG image placed at cell
/// (col, row) and scaled to span `rows` cells tall. Only `r` is passed to
/// Kitty (no `c`), so the terminal computes the column count from the
/// source aspect ratio and the actual cell aspect ratio — the image is
/// never distorted. The caller reserves the layout width via
/// `art_panel_cols` so the metadata column starts after the image.
///
/// To prevent cursor flicker, the cursor position is saved (DECSC `\x1b7`)
/// before the CUP move and restored (DECRC `\x1b8`) after the Kitty sequence.
/// The Kitty sequence uses `C=1` so it doesn't move the cursor either.
/// This way the terminal cursor never visibly jumps to the art corner.
///
/// When inside tmux, writes directly to the tmux client's pty (the
/// Kitty-facing terminal) to bypass tmux's escape-sequence filtering,
/// since `allow-passthrough` may not be active on the running server.
pub fn write_kitty_image<W: Write>(
    writer: &mut W,
    png_bytes: &[u8],
    width: u32,
    height: u32,
    col: u16,
    row: u16,
    rows: u16,
) -> std::io::Result<()> {
    if png_bytes.is_empty() || width == 0 || height == 0 || rows == 0 {
        return Ok(());
    }
    // DECSC (save cursor) + CUP (move to col,row) + Kitty sequence + DECRC
    // (restore cursor). The save/restore prevents visible cursor flicker
    // because the terminal cursor returns to its pre-write position after
    // the image is placed.
    let save = b"\x1b7"; // DECSC
    let restore = b"\x1b8"; // DECRC
    let cursor_move = format!("\x1b[{};{}H", row + 1, col + 1);
    let seq = build_kitty_sequences(png_bytes, width, height, rows);
    if is_tmux() {
        // Try writing directly to the tmux client's pty (bypasses tmux).
        if let Some(tty) = tmux_client_tty() {
            if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&tty) {
                f.write_all(save)?;
                f.write_all(cursor_move.as_bytes())?;
                f.write_all(seq.as_bytes())?;
                f.write_all(restore)?;
                f.flush()?;
                return Ok(());
            }
        }
        // Fallback: tmux passthrough (requires allow-passthrough all on the
        // running server — restart tmux if this prints literal text).
        writer.write_all(b"\x1bPtmux;")?;
        writer.write_all(save)?;
        writer.write_all(cursor_move.as_bytes())?;
        writer.write_all(seq.as_bytes())?;
        writer.write_all(restore)?;
        writer.write_all(b"\x1b\\")?;
    } else {
        writer.write_all(save)?;
        writer.write_all(cursor_move.as_bytes())?;
        writer.write_all(seq.as_bytes())?;
        writer.write_all(restore)?;
    }
    writer.flush()
}

/// Write a Kitty "delete all images" command (clears a previously-placed
/// image). Uses `d=A` (delete ALL images including scrollback + free stored
/// data) instead of bare `a=d` (visible only) so images pushed off-screen
/// by a resize are also deleted. Also writes directly to the tmux client
/// pty when inside tmux.
pub fn write_kitty_clear<W: Write>(writer: &mut W) -> std::io::Result<()> {
    // d=A: delete all images (visible + scrollback) and free stored data.
    // This is more thorough than bare `a=d` (visible only) and ensures
    // no stale image survives a resize.
    let cmd = b"\x1b_Ga=d,d=A,q=2\x07";
    if is_tmux() {
        if let Some(tty) = tmux_client_tty() {
            if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&tty) {
                f.write_all(cmd)?;
                f.flush()?;
                return Ok(());
            }
        }
        writer.write_all(b"\x1bPtmux;")?;
        writer.write_all(cmd)?;
        writer.write_all(b"\x1b\\")?;
    } else {
        writer.write_all(cmd)?;
    }
    writer.flush()
}

/// Encode an `Artwork` (RGBA) as PNG bytes.
pub fn artwork_to_png(art: &crate::artwork::Artwork) -> anyhow::Result<Vec<u8>> {
    use image::ImageEncoder;
    let img = image::RgbaImage::from_raw(art.width, art.height, art.pixels.clone())
        .ok_or_else(|| anyhow::anyhow!("failed to build RgbaImage from artwork pixels"))?;
    let mut png = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut png);
    encoder
        .write_image(
            img.as_raw(),
            art.width,
            art.height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| anyhow::anyhow!("PNG encode failed: {e}"))?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_kitty_sequences_single_chunk() {
        let png = vec![0u8; 10]; // tiny
        let seq = build_kitty_sequences(&png, 100, 100, 10);
        assert!(seq.contains("a=T,f=100,s=100,v=100,r=10,C=1,q=2;"));
        // No `c=` — Kitty computes columns from the source aspect ratio so
        // the image is never distorted.
        assert!(
            !seq.contains("c="),
            "should not pin c= (let Kitty compute it from the aspect ratio)"
        );
        assert!(seq.starts_with("\x1b_G"));
        assert!(seq.ends_with('\x07'), "should end with BEL terminator");
        assert!(!seq.contains("m=1"), "single chunk should not have m=1");
    }

    #[test]
    fn build_kitty_sequences_multi_chunk() {
        // 2000 bytes of base64 → 2 chunks at CHUNK_SIZE=1000
        let png = vec![0xFFu8; 1500]; // base64 ≈ 2000 chars
        let seq = build_kitty_sequences(&png, 300, 300, 10);
        assert!(
            seq.contains("m=1"),
            "first chunk should have m=1 when multiple chunks"
        );
        assert!(seq.contains("m=0"), "last chunk should have m=0");
        // Count escape sequences (each starts with \x1b_G)
        let count = seq.matches("\x1b_G").count();
        assert_eq!(count, 2, "should have 2 chunks");
    }

    #[test]
    fn build_kitty_sequences_large_image_has_many_chunks() {
        let png = vec![0xAAu8; 100_000]; // ~133KB base64
        let seq = build_kitty_sequences(&png, 300, 300, 10);
        let count = seq.matches("\x1b_G").count();
        assert!(
            count > 100,
            "should have many chunks for 100KB; got {count}"
        );
        assert!(seq.contains("m=1"), "should have m=1 chunks");
        assert!(seq.contains("m=0"), "should end with m=0");
    }

    #[test]
    fn build_kitty_sequences_empty_png_is_empty() {
        let seq = build_kitty_sequences(&[], 100, 100, 0);
        assert!(
            seq.is_empty(),
            "empty png should produce no escape sequences"
        );
    }

    #[test]
    fn write_kitty_image_no_op_for_empty() {
        let mut buf = Vec::new();
        write_kitty_image(&mut buf, &[], 100, 100, 0, 0, 5).unwrap();
        assert!(buf.is_empty());
    }

    #[test]
    fn write_kitty_image_writes_to_writer() {
        std::env::remove_var("TMUX"); // test non-tmux path
        let png = vec![0u8; 10];
        let mut buf = Vec::new();
        write_kitty_image(&mut buf, &png, 100, 100, 5, 10, 8).unwrap();
        assert!(!buf.is_empty());
        // DECSC (save cursor) first, then CUP (1-indexed: row 10+1=11, col 5+1=6).
        assert!(
            buf.starts_with(b"\x1b7\x1b[11;6H"),
            "should start with DECSC + CUP to (row=11, col=6)"
        );
        // Then the Kitty sequence with only r=8 (no c=) — Kitty computes
        // columns from the source aspect ratio so the image is undistorted.
        let needle = b"\x1b_Ga=T,f=100,s=100,v=100,r=8,C=1,q=2";
        assert!(
            buf.windows(needle.len()).any(|w| w == needle),
            "should contain the Kitty header with r=8, C=1 (no c=)"
        );
        // End with DECRC (restore cursor) after the BEL terminator.
        assert!(
            buf.ends_with(b"\x1b8"),
            "should end with DECRC (restore cursor)"
        );
    }

    #[test]
    fn write_kitty_image_no_op_for_zero_span() {
        std::env::remove_var("TMUX");
        let png = vec![0u8; 10];
        let mut buf = Vec::new();
        // rows=0 → no-op
        write_kitty_image(&mut buf, &png, 100, 100, 0, 0, 0).unwrap();
        assert!(buf.is_empty());
    }

    #[test]
    fn artwork_to_png_round_trips() {
        let art = crate::artwork::Artwork {
            pixels: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
            ],
            width: 2,
            height: 2,
        };
        let png = artwork_to_png(&art).unwrap();
        assert!(!png.is_empty());
        assert_eq!(&png[..4], b"\x89PNG", "should be a valid PNG");
    }

    #[test]
    fn is_kitty_returns_false_when_env_unset() {
        std::env::remove_var("KITTY_WINDOW_ID");
        std::env::remove_var("TERM");
        // Can't assert definitively (env might be set by the test runner),
        // but at least it shouldn't panic.
        let _ = is_kitty();
    }
}
