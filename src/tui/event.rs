//! The terminal event loop.
//!
//! [`run`] is the single entry point: it puts the terminal into raw + alt-
//! screen + mouse-capture mode, installs a crash-safe panic hook and a SIGTSTP/
//! SIGCONT suspend dance, then spins on `crossterm::event::poll` dispatching
//! keys/mouse to [`crate::tui::input`] and redraws via
//! [`crate::tui::view::layout::draw`] until `app.should_quit`.
//!
//! ## Terminal hygiene (spec §"Terminal hygiene")
//!
//! - **Alternate screen** so scrollback is unpolluted.
//! - **Panic-safe restore.** A panic hook (and a [`TerminalGuard`] dropped on
//!   every exit path) disable raw mode, leave the alt screen, restore the
//!   cursor, restore the captured CoreAudio output format, and stop the player
//!   before the panic message prints. The hook is re-entrant: it chains to the
//!   previous hook.
//! - **SIGTSTP suspend.** A flag-based handler restores the terminal then raises
//!   `SIGTSTP` with its default disposition (so the shell suspends us); on
//!   `SIGCONT` a redraw is forced.
//! - **File logging** (no `eprintln!` in this module) via [`log_to_file`].

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use crossterm::event::{
    self, DisableFocusChange, EnableFocusChange, Event, KeyEvent, KeyEventKind, MouseEvent,
    MouseEventKind,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{execute, queue};
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::Terminal;

use crate::artwork::kitty as kitty_gfx;
use crate::audio::{restore_output_format, CapturedFormat};
use crate::tui::app::App;
use crate::tui::{input, view};

/// Poll timeout for `crossterm::event::poll`. Long enough that the loop idles
/// lightly when there's no input, short enough that `track_ended` polls and
/// SIGTSTP/SIGCONT flags are checked at a responsive cadence.
const POLL_TIMEOUT_MS: u64 = 150;

/// How often to poll tmux for pane-active state as a FALLBACK when focus
/// events are unavailable. Spawning the tmux subprocess on every tick
/// (~6.7 Hz) is wasteful; 200ms is responsive enough for the user-visible
/// "image clears when I switch panes" behavior when `Event::FocusLost`
/// isn't delivered (non-tmux, or tmux without `focus-events on`). When
/// focus events ARE delivered, the poll is redundant — `FocusLost` clears
/// the image instantly (0ms) and the poll just confirms the state.
const PANE_ACTIVE_POLL_MS: u64 = 200;

/// How often an idle screen is repainted in full, to heal a terminal whose
/// content drifted from our buffer. Other idle frames send only what changed: a
/// full repaint is ~7 KB, and a terminal that can't keep up blocks our writes.
const FULL_REPAINT_EVERY: Duration = Duration::from_secs(2);

/// Global slot holding the captured CoreAudio format, so the panic hook (which
/// has no closure capture of `run`'s locals) can restore it. Set once at the
/// top of [`run`] before the hook is installed; taken back out by the normal
/// exit path. On non-macOS this is always `None` and the restores are no-ops.
static CAPTURED: OnceLock<Mutex<Option<CapturedFormat>>> = OnceLock::new();

/// Set by the `SIGTSTP` handler; the loop drains it by restoring the terminal
/// and re-raising SIGTSTP with its default disposition.
static SIGTSTP_RECEIVED: AtomicBool = AtomicBool::new(false);

/// Set by the `SIGCONT` handler; the loop drains it by forcing a redraw.
static NEED_REDRAW: AtomicBool = AtomicBool::new(false);

/// A guard that restores the terminal on drop — covers the normal-exit path
/// and any early `?`-return inside [`run`] after the guard is constructed.
struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        // Best-effort cleanup; every error is ignored because we're already on
        // an exit path and the one invariant that matters is "don't strand the
        // terminal in raw + alt-screen mode".
        let _ = cleanup_terminal();
        cleanup_audio();
    }
}

/// Disable mouse capture, leave alt screen, disable raw mode, restore cursor.
/// Also clears any placed Kitty image so it doesn't linger on the terminal
/// after we leave the alt screen (the image bypasses tmux and persists
/// across alt-screen exits when written directly to the client pty).
fn cleanup_terminal() -> Result<()> {
    let mut stdout = std::io::stdout();
    // Best-effort Kitty image clear. Ignored when Kitty isn't detected or
    // when no image was placed — `write_kitty_clear` is a no-op in those cases.
    let _ = kitty_gfx::write_kitty_clear(&mut stdout);
    let _ = queue!(stdout, DisableFocusChange);
    queue!(stdout, crossterm::event::DisableMouseCapture)?;
    queue!(stdout, LeaveAlternateScreen)?;
    let _ = disable_raw_mode();
    execute!(stdout, crossterm::cursor::Show)?;
    Ok(())
}

/// Restore the captured CoreAudio format from the global slot (if any).
fn cleanup_audio() {
    if let Some(m) = CAPTURED.get() {
        if let Ok(mut guard) = m.lock() {
            if let Some(fmt) = guard.take() {
                restore_output_format(Some(fmt));
            }
        }
    }
}

/// Append a single (redacted) log line to `~/.cache/jukebox/jukebox.log` (or
/// the platform cache dir). Best-effort: a failed write is silently dropped
/// (we're often in the alt screen, where `eprintln!` would corrupt the UI
/// anyway). This is the `eprintln!` replacement for paths that originate in
/// the event loop.
///
/// **Rotation:** before writing, if the log exceeds 1 MiB it's rolled to
/// `jukebox.log.1` (overwriting any prior `.1`) and a fresh log is started —
/// a one-level rotation that keeps the log bounded without losing the most
/// recent history. Callers should pass the line through [`redact`] first so
/// cookie/token secrets never reach disk.
pub fn log_to_file(line: &str) {
    let Some(cache) = dirs::cache_dir() else {
        return;
    };
    let log_dir = cache.join("jukebox");
    let _ = std::fs::create_dir_all(&log_dir);
    let path = log_dir.join("jukebox.log");
    // One-level rotation: keep the log from growing without bound. A >1 MiB
    // log rolls to `.1` (clobbering the previous roll) so the active log
    // always holds the most recent ~1 MiB of lines.
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 1024 * 1024 {
            let _ = std::fs::rename(&path, log_dir.join("jukebox.log.1"));
        }
    }
    log_to_file_at(&path, line);
}

/// Append `line` to `path` (best-effort: a failed write is silently dropped).
/// Public so tests can write to a temp path instead of the real cache dir.
/// Creates the parent directory if missing. No rotation: rotation is a
/// property of the default cache log (see [`log_to_file`]).
pub fn log_to_file_at(path: &std::path::Path, line: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Redact cookie/token secrets from a log line before it's written to disk.
/// Replaces any `<marker><value>` substring with `[REDACTED]`, where `<marker>`
/// is one of `SAPISID=`, `__Secure-3PAPISID=`, `authorization=`, `cookie=`
/// (case-insensitive). The marker itself is consumed so the secret name
/// doesn't leak either; other text (including the surrounding context) is
/// preserved so the log stays readable. Public so the run loop can call it
/// before [`log_to_file`] and so tests can verify the redaction directly.
///
/// **Per-marker consume.** Most markers (`SAPISID=`, `SID=`, …) take a
/// single-token value (`[A-Za-z0-9_.-]*`), so the value is consumed up to the
/// first non-token char (whitespace, `;`, …) and the next marker on the same
/// line can still be caught. The `authorization=` and `cookie=` markers take
/// a value that may contain spaces and `=` (e.g. `Bearer <token>` or
/// `name=val; name2=val2`), so for those the ENTIRE remainder of the line is
/// consumed — otherwise `authorization=Bearer secret` would stop at the space
/// and leak `secret`.
pub fn redact(line: &str) -> String {
    /// Markers whose following value is a secret. Order doesn't matter: at a
    /// given position only one marker can match (they have distinct first
    /// chars), so a `find` over the table is unambiguous.
    const MARKERS: &[&str] = &[
        "__Secure-3PAPISID=",
        "__Secure-3PSID=",
        "SAPISID=",
        "APISID=",
        "SSID=",
        "SID=",
        "HSID=",
        "SIDCC=",
        "authorization=",
        "cookie=",
    ];
    /// Markers whose value may contain spaces / `=` / `;` (a full header or
    /// cookie line). For these the ENTIRE remainder of the line is the
    /// credential — consume to end-of-line so a `Bearer <token>` doesn't leak
    /// the token after the space, and a `cookie=name=val; …` line doesn't
    /// leak everything after the first `=`. The SID-family markers are single
    /// tokens (alnum + `_.-`), so they keep the default token consume.
    const CONSUME_TO_EOL: &[&str] = &["authorization=", "cookie="];
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < line.len() {
        let rest = &line[i..];
        let rest_bytes = rest.as_bytes();
        // Byte-level prefix match: markers are ASCII, so comparing the leading
        // bytes is char-boundary-safe (a str slice `rest[..m.len()]` would
        // panic if `m.len()` landed inside a multi-byte char like '—').
        let hit = MARKERS.iter().copied().find(|m| {
            rest_bytes.len() >= m.len() && rest_bytes[..m.len()].eq_ignore_ascii_case(m.as_bytes())
        });
        if let Some(m) = hit {
            out.push_str("[REDACTED]");
            i += m.len();
            let tail = &line[i..];
            let consume = if CONSUME_TO_EOL
                .iter()
                .copied()
                .any(|c| m.eq_ignore_ascii_case(c))
            {
                // The whole remainder is the credential (may contain spaces,
                // `=`, `;`). Consume to end-of-line so nothing leaks past a
                // space or delimiter.
                tail.len()
            } else {
                // Single token: alnum + `_`, `-`, `.`. Stop at the first
                // non-token char so the next marker in the same line can
                // still be caught.
                tail.find(|c: char| {
                    !(c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
                })
                .unwrap_or(tail.len())
            };
            i += consume;
        } else {
            // Advance by one char (UTF-8 safe): copy the whole codepoint.
            let ch = line[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Install the crash-safe panic hook.
///
/// On panic the hook: disables raw mode, leaves the alt screen, restores the
/// cursor, restores the captured audio format (so a mid-loop crash can't strand
/// the DAC at a switched sample rate), then chains to the previous hook so the
/// panic message still prints normally. Every step is best-effort — a panic
/// inside the hook must not itself panic (which would abort).
fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Terminal restore first so the panic message lands on the user's
        // normal screen, not inside the alt screen.
        let _ = cleanup_terminal();
        cleanup_audio();
        // Chain to the previous hook (default: print the panic to stderr).
        prev(info);
    }));
}

/// Register the SIGTSTP / SIGCONT flag handlers. Best-effort: if registration
/// fails (e.g. unsupported platform), the loop just won't honor suspend — it
/// never blocks the core event loop.
fn install_signal_handlers() -> Result<()> {
    use signal_hook::consts::{SIGCONT, SIGTSTP};
    unsafe {
        signal_hook::low_level::register(SIGTSTP, || {
            SIGTSTP_RECEIVED.store(true, Ordering::SeqCst);
        })
        .context("registering SIGTSTP handler")?;
        signal_hook::low_level::register(SIGCONT, || {
            NEED_REDRAW.store(true, Ordering::SeqCst);
        })
        .context("registering SIGCONT handler")?;
    }
    Ok(())
}

/// Suspend the process: restore the terminal, restore audio, set SIGTSTP to its
/// default disposition, raise it (the shell suspends us), and on resume restore
/// our handler + raw/alt-screen mode. Best-effort.
#[cfg(unix)]
fn handle_sigtstp() -> Result<()> {
    use signal_hook::consts::SIGTSTP;
    // Restore terminal + audio so the shell prompt is usable while we're suspended.
    let _ = cleanup_terminal();
    cleanup_audio();

    // Reset SIGTSTP to default so `raise` actually suspends us.
    unsafe {
        let _ = libc::signal(libc::SIGTSTP, libc::SIG_DFL);
        libc::raise(libc::SIGTSTP);
    }

    // --- resumed here on SIGCONT ---
    // Re-arm our SIGTSTP handler + re-enter alt screen / raw mode.
    unsafe {
        signal_hook::low_level::register(SIGTSTP, || {
            SIGTSTP_RECEIVED.store(true, Ordering::SeqCst);
        })?;
    }
    enter_alt_screen()?;
    enable_raw_mode().context("re-enabling raw mode after SIGCONT")?;
    Ok(())
}

#[cfg(not(unix))]
fn handle_sigtstp() -> Result<()> {
    Ok(())
}

/// Enter alt screen + enable mouse capture + show nothing for the cursor
/// (the TUI manages its own cursor). Used both at startup and after SIGCONT.
fn enter_alt_screen() -> Result<()> {
    let mut stdout = std::io::stdout();
    queue!(stdout, EnterAlternateScreen)?;
    queue!(stdout, crossterm::event::EnableMouseCapture)?;
    execute!(stdout, crossterm::cursor::Hide)?;
    Ok(())
}

/// True when the terminal supports raw mode + alt screen (ANSI controls).
/// False for `TERM=dumb`, which can't render ANSI controls or handle raw
/// mode. When false, [`run`] prints a clear message and exits without
/// emitting any ANSI controls — the app refuses to enter raw mode rather
/// than dumping raw escape sequences a dumb terminal can't render (RB-6).
///
/// `TERM` unset → assume raw-capable (the common case for most terminal
/// emulators). An empty `TERM` is treated as dumb (some environments set
/// `TERM=""` to indicate no terminal capabilities).
pub fn terminal_supports_raw_mode() -> bool {
    match std::env::var("TERM") {
        Ok(term) => term != "dumb" && !term.is_empty(),
        Err(_) => true,
    }
}

/// Clear the screen and make the next draw repaint all of it. Unlike
/// `Terminal::clear`, this doesn't ask the terminal for the cursor position,
/// which blocks for 2s (and then fails) when the reply is lost.
fn clear_screen<B: Backend>(terminal: &mut Terminal<B>) -> Result<(), B::Error> {
    let size = terminal.size()?;
    terminal.resize(size.into())
}

/// Undo the `AlwaysUpdate` marks the views set on nearly every cell, so this
/// frame sends only the cells that changed.
fn send_only_changes(buf: &mut Buffer) {
    for cell in &mut buf.content {
        if cell.diff_option == CellDiffOption::AlwaysUpdate {
            cell.set_diff_option(CellDiffOption::None);
        }
    }
}

/// Wait up to one tick for input, then handle everything already queued, so a
/// burst (wheel, held key) costs one redraw instead of one per event. Plain mouse
/// movement does nothing in this app, so it doesn't end the wait. `next` returns
/// `None` when nothing arrives in time; `handle` returns false to stop early.
/// Returns whether any event was handled.
fn handle_queued_input(
    mut next: impl FnMut(Duration) -> Result<Option<Event>>,
    mut handle: impl FnMut(Event) -> bool,
) -> Result<bool> {
    let deadline = Instant::now() + Duration::from_millis(POLL_TIMEOUT_MS);
    let mut handled = false;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(ev) = next(if handled { Duration::ZERO } else { left })? else {
            break;
        };
        let moved = matches!(
            ev,
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                ..
            })
        );
        if !moved {
            handled = true;
            if !handle(ev) {
                break;
            }
        }
        if left.is_zero() {
            break;
        }
    }
    Ok(handled)
}

/// The terminal event loop.
///
/// `captured` is the pre-loop CoreAudio format snapshot (Task 7) used to
/// restore the device on exit/crash. `None` on non-macOS.
pub fn run(app: &mut App, captured: Option<CapturedFormat>) -> Result<()> {
    // Stash the captured format in the global slot so the panic hook can reach
    // it. `get_or_init` because the hook may fire before the loop body runs.
    let captured_slot = CAPTURED.get_or_init(|| Mutex::new(None));
    // If `captured` is Some, drop it into the slot (overwriting any prior None).
    if let Some(fmt) = captured {
        if let Ok(mut guard) = captured_slot.lock() {
            *guard = Some(fmt);
        }
    }

    install_panic_hook();
    install_signal_handlers()?;

    // RB-6: TERM=dumb terminals can't handle raw mode / alt-screen / ANSI
    // controls. Refuse to enter raw mode with a clear message instead of
    // dumping raw escape sequences a dumb terminal can't render.
    if !terminal_supports_raw_mode() {
        let term = std::env::var("TERM").unwrap_or_default();
        eprintln!(
            "jukebox: this terminal (TERM={term}) does not support the raw mode / \
             alternate screen the TUI requires."
        );
        eprintln!(
            "Set TERM=xterm (or similar) and try again, or use a terminal that \
             supports ANSI controls."
        );
        return Ok(());
    }

    let mut stdout = std::io::stdout();
    enable_raw_mode().context("enabling raw mode")?;
    enter_alt_screen()?;
    // Enable focus events (xterm `\x1b[?1004h`) so the terminal sends
    // `Event::FocusGained`/`Event::FocusLost` when our pane gains/loses
    // focus. In tmux, this also requires `set-option focus-events on` so
    // tmux forwards the events to the pane instead of swallowing them.
    // We set it best-effort — if it fails, the 200ms tmux-poll fallback
    // still catches the transition (just less responsive).
    let _ = execute!(stdout, EnableFocusChange);
    if kitty_gfx::is_tmux() {
        let _ = std::process::Command::new("tmux")
            .arg("set-option")
            .arg("focus-events")
            .arg("on")
            .output();
    }
    // Flush the queued enter-alt-screen + mouse-capture + focus-change commands.
    stdout.flush().context("flushing terminal setup")?;

    // Guard must live from the moment raw + alt-screen are both enabled, so any
    // `?`-return below (Terminal::new, clear, first draw) still restores the
    // terminal via the guard's Drop. Constructed BEFORE `Terminal::new`.
    let _guard = TerminalGuard;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).context("building ratatui terminal")?;
    clear_screen(&mut terminal)?;

    // Query the terminal's cell pixel size via `\x1b[16t` so the art panel
    // width matches what Kitty actually renders (no gap when the font's
    // cell aspect isn't 2:1). Done after raw mode + alt screen + clear so
    // the response isn't line-buffered and the screen is clean. Must be
    // before the event loop starts polling (response bytes are consumed
    // here so they don't confuse crossterm's event parser).
    if kitty_gfx::is_kitty() || app.keymap.config.artwork.kitty {
        let cell = kitty_gfx::query_cell_size();
        kitty_gfx::set_cached_cell_size(cell);
    }

    // Force an initial draw so the screen isn't blank for the first poll tick.
    terminal.draw(|f| view::layout::draw(f, app))?;
    // No image placed yet on the first draw; `image_placed` (declared below)
    // starts false and the loop's first tick will place it if art is showing.
    // For the pre-loop draw we pass `false` and discard the result.
    let _ = write_kitty_after_draw(app, false, None, None)?;

    // Last yt_error value we logged, so the loop only writes a log line when
    // the error CHANGES (not every tick). Lives across iterations; reset to
    // None would re-log a persistent error ~6.7×/s.
    let mut last_logged_error: Option<String> = None;

    // tmux pane-active state. When our pane is no longer active (user
    // switched panes), we clear the Kitty image and skip writing new ones
    // until the pane becomes active again — otherwise the direct-to-pty
    // write would overlay the now-active pane with a stale image.
    let mut pane_active = kitty_gfx::tmux_pane_active();
    let mut last_pane_check = std::time::Instant::now();
    // Whether a Kitty image is currently placed on the terminal. Tracked
    // across ticks so we only clear when an image is actually on screen
    // (avoids spawning the tmux pty write every tick for a no-op clear).
    let mut image_placed = false;
    // The last rect we placed a Kitty image at. When the rect changes
    // (resize, layout shift, track change), we clear the old image before
    // placing the new one — a backup to the resize handler that catches
    // ALL rect changes, not just explicit resize events.
    let mut last_placed_rect: Option<ratatui::layout::Rect> = None;
    // Pointer identity of the last PNG we placed. The PNG Vec is reallocated
    // on every track/cover change, so a pointer mismatch means the art
    // changed and we need to re-transmit. Cheap to check (one `as usize`).
    let mut last_png_ptr: Option<usize> = None;
    let mut had_input = false;
    let mut last_full_repaint = Instant::now();

    while !app.should_quit {
        // Drain the SIGCONT redraw flag.
        if NEED_REDRAW.swap(false, Ordering::SeqCst) {
            clear_screen(&mut terminal)?;
            terminal.draw(|f| view::layout::draw(f, app))?;
            let (p, r, pp) =
                write_kitty_after_draw(app, image_placed, last_placed_rect, last_png_ptr)?;
            image_placed = p;
            last_placed_rect = r;
            last_png_ptr = pp;
        }

        // Drain the SIGTSTP suspend request.
        if SIGTSTP_RECEIVED.swap(false, Ordering::SeqCst) {
            handle_sigtstp()?;
            clear_screen(&mut terminal)?;
            terminal.draw(|f| view::layout::draw(f, app))?;
            let (p, r, pp) =
                write_kitty_after_draw(app, image_placed, last_placed_rect, last_png_ptr)?;
            image_placed = p;
            last_placed_rect = r;
            last_png_ptr = pp;
            continue;
        }

        // Auto-advance when the player reports a natural end-of-track.
        if app.player.track_ended() {
            app.on_track_ended();
        } else if let Some(reason) = app.player.take_error() {
            app.on_track_failed(&reason);
        }

        // Per-tick housekeeping: drain async sidecar responses (Y-view refresh,
        // pre-resolved stream URLs) + auto-restart a crashed sidecar. Without
        // this, fire-and-forget fetches never land and the Y view stays on
        // "loading…" forever (spec §3.1/§3.5).
        app.on_tick();

        // File logging (Slice 7): when `on_tick` surfaces a NEW yt_error, write
        // a redacted line to the log so post-mortem debugging doesn't require a
        // replay. Only logs on CHANGE (compared against `last_logged_error`)
        // so a persistent error doesn't spam one line per tick (~6.7/s).
        if let Some(e) = &app.yt_error {
            if last_logged_error.as_deref() != Some(e.as_str()) {
                log_to_file(&redact(&format!("yt_error: {e}")));
                last_logged_error = Some(e.clone());
            }
        }

        // Poll tmux for pane-active state as a FALLBACK. When focus events
        // (FocusLost/FocusGained) are delivered, this poll is redundant — the
        // event handler updates `pane_active` instantly. The poll catches
        // the case where focus events aren't available (non-tmux, or tmux
        // without `focus-events on`) so the image still clears within ~200ms.
        let now = std::time::Instant::now();
        if now.duration_since(last_pane_check).as_millis() as u64 >= PANE_ACTIVE_POLL_MS {
            pane_active = kitty_gfx::tmux_pane_active();
            last_pane_check = now;
        }

        // Always draw the ratatui UI so internal state stays current. The
        // draw goes to our pane's pty (invisible to the user when our pane
        // is not active) — cheap, and keeps the buffer ready for when the
        // user switches back.
        let full_repaint = had_input || last_full_repaint.elapsed() >= FULL_REPAINT_EVERY;
        if full_repaint {
            last_full_repaint = Instant::now();
        }
        terminal.draw(|f| {
            view::layout::draw(f, app);
            if !full_repaint {
                send_only_changes(f.buffer_mut());
            }
        })?;

        if !pane_active {
            if image_placed {
                let mut stdout = std::io::stdout();
                let _ = kitty_gfx::write_kitty_clear(&mut stdout);
                image_placed = false;
                last_placed_rect = None;
                last_png_ptr = None;
            }
        } else {
            let (p, r, pp) =
                write_kitty_after_draw(app, image_placed, last_placed_rect, last_png_ptr)?;
            image_placed = p;
            last_placed_rect = r;
            last_png_ptr = pp;
        }

        let next = |wait| {
            Ok(if event::poll(wait)? {
                Some(event::read()?)
            } else {
                None
            })
        };
        had_input = handle_queued_input(next, |ev| {
            match ev {
                // macOS crossterm emits both Press and Release events for
                // each keypress. Without this filter, every key fires
                // twice — e.g. `Ctrl+W, e` would: (1) enter edit mode on
                // the Press, then (2) fall through to `enqueue_selected()`
                // on the Release, making it look like `e` didn't work.
                // Only process Press events.
                Event::Key(k) if k.kind == KeyEventKind::Press => {
                    handle_key_event(app, k);
                }
                Event::Mouse(m) => input::handle_mouse(app, m),
                Event::FocusLost => {
                    // Our pane lost focus (user switched tmux panes, or the
                    // terminal window lost focus). Clear the image instantly
                    // — no waiting for the 200ms poll fallback. Reset
                    // last_pane_check so the poll doesn't immediately
                    // re-query and possibly flip back to active.
                    pane_active = false;
                    last_pane_check = std::time::Instant::now();
                    if image_placed {
                        let mut stdout = std::io::stdout();
                        let _ = kitty_gfx::write_kitty_clear(&mut stdout);
                        image_placed = false;
                        last_placed_rect = None;
                        last_png_ptr = None;
                    }
                }
                Event::FocusGained => {
                    // Our pane regained focus. The normal draw path below
                    // will re-place the image on the next tick.
                    pane_active = true;
                    last_pane_check = std::time::Instant::now();
                }
                Event::Resize(_, _) => {
                    // Clear any placed Kitty image so it doesn't linger at
                    // the old position after the layout changes.
                    if image_placed {
                        let mut stdout = std::io::stdout();
                        let _ = kitty_gfx::write_kitty_clear(&mut stdout);
                        image_placed = false;
                        last_placed_rect = None;
                        last_png_ptr = None;
                    }
                    // Force a full terminal redraw at the new size. Without
                    // this, ratatui's diff-based draw might skip cells that
                    // didn't change in the text buffer but had a Kitty image
                    // overlay on them — leaving stale content at the old
                    // image position.
                    let _ = clear_screen(&mut terminal);
                    // NOTE: we do NOT re-query cell size here. The cell pixel
                    // size only changes when the font size changes (a Kitty
                    // action), not on pane/window resize. Querying here
                    // would block-read from stdin (the pane PTY), which is
                    // the same fd crossterm uses for events — that corrupts
                    // the event stream and swallows the resize event.
                }
                _ => {}
            }
            // A draw used to run between events and keep the cursors in range.
            app.clamp_cursors();
            !app.should_quit
        })?;
    }

    // Normal exit: the guard's Drop restores the terminal + audio. Take the
    // captured format back out of the global slot first so the Drop's
    // `restore_output_format` actually runs with a value (the Drop also calls
    // cleanup_audio, which is a no-op if we already took it — but taking it
    // here makes the success-path restore explicit and testable).
    cleanup_audio();

    // Clear any placed Kitty image so it doesn't linger on the terminal
    // after we leave the alt screen. The Kitty image was written via a
    // direct-to-pty bypass (when in tmux), so it persists across alt-screen
    // exits — explicit clear is required.
    if image_placed {
        let mut stdout = std::io::stdout();
        let _ = kitty_gfx::write_kitty_clear(&mut stdout);
    }

    Ok(())
}

/// Wrap a `KeyEvent` so that keypad/shift ambiguities are normalized before
/// dispatch. Currently a thin pass-through; kept as a seam so future
/// disambiguation (e.g. treating release events) lives in one place.
fn handle_key_event(app: &mut App, k: KeyEvent) {
    input::handle_key(app, k);
}

/// Write the Kitty Graphics Protocol escape sequence for the album art panel
/// after `terminal.draw()` flushes the ratatui buffer. Called after every
/// draw in the event loop. When Kitty is not detected or art is not showing,
/// sends a "delete all images" command so a previously-placed image doesn't
/// linger when the user toggles art off or switches to a track without cover.
///
/// Returns `(placed, rect, png_ptr)` so the caller can skip the expensive
/// PNG re-transmit on the next tick when nothing changed. The image is only
/// (re-)written when:
/// - No image is currently placed (first placement, or after a clear).
/// - The art panel rect changed (resize, layout shift).
/// - The artwork PNG changed (track/cover change — detected by pointer).
fn write_kitty_after_draw(
    app: &App,
    was_placed: bool,
    last_rect: Option<ratatui::layout::Rect>,
    last_png_ptr: Option<usize>,
) -> Result<(bool, Option<ratatui::layout::Rect>, Option<usize>)> {
    let use_kitty = app.keymap.config.artwork.kitty || kitty_gfx::is_kitty();
    if !use_kitty {
        return Ok((false, None, None));
    }
    let mut stdout = std::io::stdout();
    match (app.art_panel_rect.get(), &app.artwork_png, &app.artwork) {
        (Some(rect), Some(png), Some(art)) => {
            let png_ptr = png.as_ptr() as usize;
            let rect_changed = last_rect.is_some() && last_rect != Some(rect);
            let png_changed = last_png_ptr.is_some() && last_png_ptr != Some(png_ptr);
            // Skip the expensive PNG re-transmit when nothing changed.
            // The image is already on screen at the right place — no-op.
            if was_placed && !rect_changed && !png_changed {
                return Ok((true, Some(rect), Some(png_ptr)));
            }
            // If the rect changed (resize, layout shift, track change), clear
            // the old image before placing the new one. This catches ALL
            // cases — not just explicit resize events — so a stale image
            // can never survive a layout change.
            if was_placed && rect_changed {
                kitty_gfx::write_kitty_clear(&mut stdout)?;
            }
            kitty_gfx::write_kitty_image(
                &mut stdout,
                png,
                art.width,
                art.height,
                rect.x,
                rect.y,
                rect.height,
            )?;
            Ok((true, Some(rect), Some(png_ptr)))
        }
        _ => {
            // No art to place: clear a previously-placed image so it doesn't
            // linger when the user toggles art off / loads a no-cover track.
            if was_placed {
                kitty_gfx::write_kitty_clear(&mut stdout)?;
            }
            Ok((false, None, None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyModifiers};
    use ratatui::backend::TestBackend;
    use ratatui::widgets::Paragraph;
    use std::collections::VecDeque;

    fn mouse(kind: MouseEventKind) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        })
    }

    /// Feed `events` through one call; returns (events handled, events left).
    fn pump(events: Vec<Event>, keep_going: bool) -> (usize, usize) {
        let mut queue = VecDeque::from(events);
        let mut seen = 0;
        let handled = handle_queued_input(
            |_| Ok(queue.pop_front()),
            |_| {
                seen += 1;
                keep_going
            },
        )
        .unwrap();
        assert_eq!(handled, seen > 0);
        (seen, queue.len())
    }

    #[test]
    fn a_burst_is_handled_before_the_next_redraw() {
        let mut events = vec![mouse(MouseEventKind::Moved); 100];
        events.extend(vec![mouse(MouseEventKind::ScrollDown); 100]);
        events.push(Event::Key(KeyEvent::from(KeyCode::Char('j'))));
        assert_eq!(pump(events, true), (101, 0));
    }

    #[test]
    fn mouse_movement_alone_is_not_input() {
        assert_eq!(pump(vec![mouse(MouseEventKind::Moved); 100], true), (0, 0));
    }

    #[test]
    fn quitting_leaves_the_rest_of_the_queue() {
        assert_eq!(
            pump(vec![mouse(MouseEventKind::ScrollDown); 3], false),
            (1, 2)
        );
    }

    /// Endless input must not starve the redraw.
    #[test]
    fn endless_input_still_returns() {
        for kind in [MouseEventKind::Moved, MouseEventKind::ScrollDown] {
            let start = Instant::now();
            handle_queued_input(|_| Ok(Some(mouse(kind))), |_| true).unwrap();
            assert!(start.elapsed() < Duration::from_secs(2));
        }
    }

    #[test]
    fn send_only_changes_leaves_equal_cells_out_of_the_diff() {
        let frame = |text: &str| {
            let mut t = Terminal::new(TestBackend::new(5, 1)).unwrap();
            t.draw(|f| {
                f.render_widget(Paragraph::new(text), f.area());
                for cell in &mut f.buffer_mut().content {
                    cell.set_diff_option(CellDiffOption::AlwaysUpdate);
                }
                send_only_changes(f.buffer_mut());
            })
            .unwrap()
            .buffer
            .clone()
        };
        let (a, b) = (frame("1:01"), frame("1:02"));
        assert_eq!(a.diff(&a).len(), 0);
        assert_eq!(a.diff(&b).len(), 1);
    }
}
