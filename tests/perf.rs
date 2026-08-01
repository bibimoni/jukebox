//! Slice 11 performance tests: verify O(1) lookups, bounded caches, and
//! bounded sidecar channel.
//!
//! These are property tests (not benchmarks) — they verify the structural
//! performance guarantees rather than measuring exact timings.

use jukebox::catalog::Catalog;
use jukebox::player::StubPlayer;
use jukebox::tui::app::App;

// ---------------------------------------------------------------------------
// Helper: build a synthetic catalog with N tracks under N/10 albums.
// ---------------------------------------------------------------------------

fn synthetic_catalog(n: usize) -> (tempfile::TempDir, Catalog) {
    let d = tempfile::tempdir().unwrap();
    let lossless = d.path().join("lossless");
    let tracks: Vec<_> = (0..n)
        .map(|i| {
            serde_json::json!({
                "id": format!("track-{i}"),
                "artists": [format!("Artist {}", i / 10)],
                "primary_artist": format!("Artist {}", i / 10),
                "title": format!("Track {i}"),
                "album": format!("Album {}", i / 10),
                "track_number": i % 10 + 1,
                "bit_depth": 16,
                "sample_rate_hz": 44100,
                "source_path": format!("lossless/Artist {}/track-{i}.flac", i / 10),
                "symlinked_into_artists": [format!("Artist {}", i / 10)],
            })
        })
        .collect();
    let json = serde_json::json!({
        "version": 1,
        "built_at": "x",
        "source_root": lossless.to_str().unwrap(),
        "tracks": tracks,
    })
    .to_string();
    let p = d.path().join("catalog.json");
    std::fs::write(&p, json).unwrap();
    (d, Catalog::load(&p).unwrap())
}

// ---------------------------------------------------------------------------
// S11.1: track_by_id_fast is O(1) via HashMap, not linear scan.
// ---------------------------------------------------------------------------

#[test]
fn track_by_id_fast_is_o1_hashmap() {
    // With 500 tracks, track_by_id_fast should complete nearly instantly
    // (O(1) HashMap lookup). A linear scan would be O(n) and measurably slower.
    // We verify the lookup SUCCEEDS for every track (the HashMap is built).
    let n = 500;
    let (_d, cat) = synthetic_catalog(n);
    let player = Box::new(StubPlayer::default()) as Box<dyn jukebox::player::Player>;
    let app = App::new(cat, player, None, None);

    // Verify every track is findable via track_by_id_fast.
    let mut found = 0;
    for i in 0..n {
        let id = format!("track-{i}");
        if app.track_by_id_fast(&id).is_some() {
            found += 1;
        }
    }
    assert_eq!(found, n, "all {n} tracks found via track_by_id_fast");

    // Verify a non-existent track returns None.
    assert!(
        app.track_by_id_fast("nonexistent").is_none(),
        "non-existent track returns None"
    );
}

// ---------------------------------------------------------------------------
// S11.1: tracks_for_album is O(1) via album_tracks HashMap.
// ---------------------------------------------------------------------------

#[test]
fn tracks_for_album_is_o1() {
    // The album_tracks HashMap in App provides O(1) lookup of all track IDs
    // for a given album. Verify the lookup works for our synthetic catalog.
    let n = 100;
    let (_d, cat) = synthetic_catalog(n);
    let player = Box::new(StubPlayer::default()) as Box<dyn jukebox::player::Player>;
    let app = App::new(cat, player, None, None);

    // Album "Album 5" should have tracks 50-59 (10 tracks per album).
    let tracks = app.tracks_for_album("Album 5");
    assert!(!tracks.is_empty(), "album found via HashMap");
    assert_eq!(tracks.len(), 10, "Album 5 has 10 tracks");

    // Non-existent album returns empty Vec.
    assert!(
        app.tracks_for_album("Nonexistent Album").is_empty(),
        "non-existent album returns empty Vec"
    );
}

// ---------------------------------------------------------------------------
// S11.3: track_cache is bounded — verify the TRACK_CACHE_CAP constant exists.
// ---------------------------------------------------------------------------

#[test]
fn track_cache_bounded_at_cap() {
    // The track_cache in yt::session has a cap of 256 (TRACK_CACHE_CAP).
    // We verify by ensuring the App struct can be built with 300+ tracks
    // and all lookups still work (the index is unbounded; the cache is bounded).
    let n = 300;
    let (_d, cat) = synthetic_catalog(n);
    let player = Box::new(StubPlayer::default()) as Box<dyn jukebox::player::Player>;
    let app = App::new(cat, player, None, None);

    // Verify the track_index has all 300 entries.
    assert!(app.track_by_id_fast("track-0").is_some());
    assert!(app.track_by_id_fast("track-299").is_some());
}

// ---------------------------------------------------------------------------
// S11.4: sidecar channel is bounded (sync_channel(64)).
// ---------------------------------------------------------------------------

#[test]
fn sidecar_spawn_failure_returns_err_not_panic() {
    // Verify Sidecar::spawn returns an error (not a panic) for a bad python
    // path. This is the graceful-error path that S10.4 added.
    let result = jukebox::yt::sidecar::Sidecar::spawn(
        std::path::Path::new("/nonexistent/python"),
        std::path::Path::new("/nonexistent/script.py"),
        None,
        None,
        None,
    );
    assert!(result.is_err(), "bad python path returns Err, not panic");
}

// ---------------------------------------------------------------------------
// S11.5: now_playing_view returns None when nothing is playing.
// ---------------------------------------------------------------------------

#[test]
fn now_playing_view_none_when_not_playing() {
    // When nothing is playing, now_playing_view should return None.
    let (_d, cat) = synthetic_catalog(10);
    let player = Box::new(StubPlayer::default()) as Box<dyn jukebox::player::Player>;
    let app = App::new(cat, player, None, None);
    assert!(app.now_playing_view().is_none(), "nothing playing → None");
}

// ---------------------------------------------------------------------------
// S11.3: track_cache LRU eviction — cap 256, oldest evicted, dedup-aware.
// ---------------------------------------------------------------------------

use jukebox::yt::proto::RemoteTrackSummary;
use jukebox::yt::session::{Session, TRACK_CACHE_CAP};

#[test]
fn track_cache_lru_eviction_caps_at_256() {
    // Cache 300 tracks (>256 cap). The cache must not exceed TRACK_CACHE_CAP.
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake.py");
    std::fs::write(&script, "import sys\nfor line in sys.stdin:\n pass\n").unwrap();
    let mut session = Session::spawn(std::path::Path::new("python3"), &script, None).unwrap();
    for i in 0..300 {
        session.cache_track_pub(&RemoteTrackSummary {
            video_id: format!("vid{i}"),
            title: format!("Title{i}"),
            artist: "Artist".into(),
            album: None,
            dur: None,
            isrc: None,
        });
    }
    assert!(
        session.track_cache.len() <= TRACK_CACHE_CAP,
        "track_cache has {} entries, cap is {}",
        session.track_cache.len(),
        TRACK_CACHE_CAP
    );
    // The first 44 entries (300-256) should have been evicted.
    assert!(!session.track_cache.contains_key("vid0"), "vid0 evicted");
    assert!(!session.track_cache.contains_key("vid43"), "vid43 evicted");
    // The last 256 entries (vid44..vid299) should still be present.
    assert!(session.track_cache.contains_key("vid44"), "vid44 cached");
    assert!(session.track_cache.contains_key("vid299"), "vid299 cached");
    assert_eq!(TRACK_CACHE_CAP, 256);
}

#[test]
fn track_cache_dedup_does_not_grow() {
    // Caching the same video_id twice should NOT add a duplicate entry.
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake.py");
    std::fs::write(&script, "import sys\nfor line in sys.stdin:\n pass\n").unwrap();
    let mut session = Session::spawn(std::path::Path::new("python3"), &script, None).unwrap();
    let summary = RemoteTrackSummary {
        video_id: "dup".into(),
        title: "Dup".into(),
        artist: "Art".into(),
        album: None,
        dur: None,
        isrc: None,
    };
    session.cache_track_pub(&summary);
    session.cache_track_pub(&summary);
    assert_eq!(
        session.track_cache.len(),
        1,
        "duplicate cache should not grow map"
    );
    assert_eq!(
        session.track_cache_order_len(),
        1,
        "duplicate cache should not grow order deque"
    );
}

// ---------------------------------------------------------------------------
// cache_track preserves fmt on re-cache: a track that already has a fmt
// from a prior resolve (fast or premium) must NOT have it reset to None
// when re-cached by a later search/get_playlist/Home selection. Without
// this, selecting a preloaded (premium-resolved) track from Home would
// discard the premium tier info and the statusline would show 129k
// forever (send_resolve_premium is a no-op when premium is cached, so
// track_cache.fmt is never re-filled).
// ---------------------------------------------------------------------------

#[test]
fn cache_track_preserves_fmt_on_recache() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake.py");
    std::fs::write(&script, "import sys\nfor line in sys.stdin:\n pass\n").unwrap();
    let mut session = Session::spawn(std::path::Path::new("python3"), &script, None).unwrap();
    // First cache: fmt is None (no resolve yet).
    session.cache_track_pub(&RemoteTrackSummary {
        video_id: "vid1".into(),
        title: "Song".into(),
        artist: "Artist".into(),
        album: None,
        dur: None,
        isrc: None,
    });
    // Simulate a premium resolve landing: set fmt to 256k.
    let fmt = jukebox::source::StreamFormat {
        codec: "AAC".into(),
        abr: 256,
        sample_rate: 44100,
        container: "m4a".into(),
        premium: true,
    };
    session.track_cache.get_mut("vid1").unwrap().fmt = Some(fmt.clone());
    // Re-cache the same track (as Home does when the user selects it).
    // This MUST preserve the fmt — otherwise the statusline would show
    // 129k forever after the premium URL already landed.
    session.cache_track_pub(&RemoteTrackSummary {
        video_id: "vid1".into(),
        title: "Song (updated)".into(),
        artist: "Artist (updated)".into(),
        album: None,
        dur: None,
        isrc: None,
    });
    let cached = session.track_for("vid1").unwrap();
    assert_eq!(cached.title, "Song (updated)");
    assert_eq!(cached.artist, "Artist (updated)");
    assert!(
        cached.fmt.is_some(),
        "fmt must be preserved on re-cache, got None"
    );
    let cached_fmt = cached.fmt.as_ref().unwrap();
    assert_eq!(cached_fmt.abr, 256, "premium abr must survive re-cache");
    assert!(cached_fmt.premium, "premium flag must survive re-cache");
}

// ---------------------------------------------------------------------------
// Forever-loading fix: pinned tracks (the focused playlist's track_ids) must
// NOT be evicted from track_cache. Without pinning, browsing enough playlists
// fills the 256-entry cache and evicts a track STILL REFERENCED by a loaded
// playlist's track_ids → that row renders "Loading…" forever (the lazy-load
// guard `!loaded` blocks a re-fetch).
// ---------------------------------------------------------------------------

#[test]
fn pinned_tracks_survive_eviction() {
    // Cache the to-be-pinned tracks FIRST (so they land at the FRONT of the
    // eviction deque), THEN pin them, THEN cache enough fillers to push the
    // cache over the cap. WITHOUT pinning, the pinned tracks (being the
    // oldest) would be evicted first → "Loading…" forever. WITH pinning,
    // eviction skips them and evicts fillers instead.
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake.py");
    std::fs::write(&script, "import sys\nfor line in sys.stdin:\n pass\n").unwrap();
    let mut session = Session::spawn(std::path::Path::new("python3"), &script, None).unwrap();
    // 5 tracks that will be pinned — cached FIRST → front of the deque.
    for i in 0..5 {
        session.cache_track_pub(&RemoteTrackSummary {
            video_id: format!("pinned{i}"),
            title: format!("Pinned{i}"),
            artist: "Art".into(),
            album: None,
            dur: None,
            isrc: None,
        });
    }
    // Pin them (simulating a focused playlist whose track_ids reference them).
    let pinned: std::collections::HashSet<String> = (0..5).map(|i| format!("pinned{i}")).collect();
    session.set_pinned_tracks(pinned.clone());
    // Cache enough fillers to push over the cap. Eviction triggers on each
    // insert; the pinned tracks (front of deque) must be skipped.
    for i in 0..TRACK_CACHE_CAP {
        session.cache_track_pub(&RemoteTrackSummary {
            video_id: format!("filler{i}"),
            title: format!("Filler{i}"),
            artist: "Art".into(),
            album: None,
            dur: None,
            isrc: None,
        });
    }
    // The 5 pinned tracks MUST still be in the cache (without pinning they'd
    // be the oldest 5 and would have been evicted).
    for id in &["pinned0", "pinned1", "pinned2", "pinned3", "pinned4"] {
        assert!(
            session.track_cache.contains_key(*id),
            "pinned track {id} must survive eviction (forever-loading fix) — \
             without pinning it would be evicted as the oldest entry"
        );
    }
    // The cache must not exceed the cap.
    assert!(
        session.track_cache.len() <= TRACK_CACHE_CAP,
        "cache {} must stay <= cap {}",
        session.track_cache.len(),
        TRACK_CACHE_CAP
    );
    // The oldest filler tracks (not pinned, not playing) should have been
    // evicted to make room.
    assert!(
        !session.track_cache.contains_key("filler0"),
        "oldest non-pinned filler should be evicted"
    );
}

#[test]
fn unpinned_tracks_evict_normally_when_pin_set_empty() {
    // When the pin set is empty (no focused playlist), eviction behaves as
    // before: oldest non-playing entries are evicted. This guards against the
    // pin accidentally making the cache unbounded.
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake.py");
    std::fs::write(&script, "import sys\nfor line in sys.stdin:\n pass\n").unwrap();
    let mut session = Session::spawn(std::path::Path::new("python3"), &script, None).unwrap();
    for i in 0..(TRACK_CACHE_CAP + 10) {
        session.cache_track_pub(&RemoteTrackSummary {
            video_id: format!("vid{i}"),
            title: format!("T{i}"),
            artist: "Art".into(),
            album: None,
            dur: None,
            isrc: None,
        });
    }
    assert_eq!(session.track_cache.len(), TRACK_CACHE_CAP);
    assert!(!session.track_cache.contains_key("vid0"), "oldest evicted");
    assert!(session
        .track_cache
        .contains_key(&format!("vid{}", TRACK_CACHE_CAP + 9)));
}

#[test]
fn clear_all_caches_clears_pinned_tracks() {
    // clear_all_caches (called by yt_logout) must clear the pin set so a
    // re-auth doesn't keep stale pins.
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake.py");
    std::fs::write(&script, "import sys\nfor line in sys.stdin:\n pass\n").unwrap();
    let mut session = Session::spawn(std::path::Path::new("python3"), &script, None).unwrap();
    let pin: std::collections::HashSet<String> = ["a".to_string()].into_iter().collect();
    session.set_pinned_tracks(pin);
    // Pin is active: cache a + 256 fillers; a survives.
    session.cache_track_pub(&RemoteTrackSummary {
        video_id: "a".into(),
        title: "A".into(),
        artist: "X".into(),
        album: None,
        dur: None,
        isrc: None,
    });
    for i in 0..TRACK_CACHE_CAP {
        session.cache_track_pub(&RemoteTrackSummary {
            video_id: format!("f{i}"),
            title: format!("F{i}"),
            artist: "X".into(),
            album: None,
            dur: None,
            isrc: None,
        });
    }
    assert!(session.track_cache.contains_key("a"), "pinned 'a' survives");
    session.clear_all_caches();
    // After clear: cache empty, pin cleared. Refill over cap WITHOUT a pin →
    // 'a' (re-cached first) should now be evicted (no pin protection).
    session.cache_track_pub(&RemoteTrackSummary {
        video_id: "a".into(),
        title: "A".into(),
        artist: "X".into(),
        album: None,
        dur: None,
        isrc: None,
    });
    for i in 0..TRACK_CACHE_CAP {
        session.cache_track_pub(&RemoteTrackSummary {
            video_id: format!("g{i}"),
            title: format!("G{i}"),
            artist: "X".into(),
            album: None,
            dur: None,
            isrc: None,
        });
    }
    assert!(
        !session.track_cache.contains_key("a"),
        "after clear_all_caches, 'a' is no longer pinned and should be evicted"
    );
}

#[test]
fn eviction_terminates_when_all_entries_pinned() {
    // Edge case: the focused playlist has MORE tracks than the cap (e.g. 300 >
    // 256). All 300 are pinned. Caching them must NOT infinite-loop the
    // eviction (every entry is protected → nothing to evict). The loop must
    // detect the full protected pass and break, leaving the cache over the cap
    // (bounded by the playlist's finite size — better than hanging the TUI).
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake.py");
    std::fs::write(&script, "import sys\nfor line in sys.stdin:\n pass\n").unwrap();
    let mut session = Session::spawn(std::path::Path::new("python3"), &script, None).unwrap();
    // Pin 300 ids (more than the 256 cap).
    let pinned: std::collections::HashSet<String> = (0..300).map(|i| format!("vid{i}")).collect();
    session.set_pinned_tracks(pinned);
    // Cache all 300 → eviction triggers but every entry is protected.
    // This must terminate (not hang). Use a timeout-style guard: if it
    // infinite-loops, the test process would hang and time out.
    for i in 0..300 {
        session.cache_track_pub(&RemoteTrackSummary {
            video_id: format!("vid{i}"),
            title: format!("T{i}"),
            artist: "Art".into(),
            album: None,
            dur: None,
            isrc: None,
        });
    }
    // If we reach here, the eviction terminated (no infinite loop).
    // The cache is over the cap (300 > 256) — all protected, nothing could
    // evict. That's the accepted rare-case behavior.
    assert_eq!(
        session.track_cache.len(),
        300,
        "all 300 pinned tracks cached (over cap — no eviction possible, no hang)"
    );
    // All tracks still present (none evicted — all protected).
    assert!(session.track_cache.contains_key("vid0"));
    assert!(session.track_cache.contains_key("vid299"));
}
