#!/usr/bin/env python3
"""Standalone stdlib-only tests for scripts/yt/yt.py handle() arms.

Run with: python3 scripts/yt/test_yt.py
No test runner required (uses unittest from the stdlib).
"""
import io
import itertools
import json
import os
import sys
import unittest
from unittest import mock

# Make yt.py importable from this directory (insert at front so our yt.py
# shadows any same-named module on the search path).
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import yt  # noqa: E402
from yt import handle  # noqa: E402


_DEFAULT_HOME = [
    {
        "title": "Listen again",
        "contents": [
            {
                "title": "Mix 1",
                "subtitle": "Playlist",
                "playlistId": "PL1",
                "videoId": "v1",
                "artists": [{"name": "Artist A"}],
                "browseId": "UCM1",
            },
            {
                "title": "Song 2",
                "subtitle": "Video",
                "videoId": "v2",
                "artists": [{"name": "Artist B"}],
            },
        ],
    },
    {
        "title": "Top picks",
        "contents": [],
    },
]

# ytmusicapi.get_mood_categories() returns a dict of section -> list of
# {params, title} categories.
_DEFAULT_MOOD_CATEGORIES = {
    "For you": [
        {"params": "p1", "title": "1980s"},
        {"params": "p2", "title": "Feel Good"},
    ],
    "Genres": [
        {"params": "p3", "title": "Dance & Electronic"},
    ],
    "Moods & moments": [
        {"params": "p4", "title": "Chill"},
    ],
}

# ytmusicapi.get_mood_playlists(params) returns a list of playlists (same
# shape as get_library_playlists). One canned list per params value.
_DEFAULT_MOOD_PLAYLISTS = {
    "p1": [
        {"playlistId": "PL1", "title": "80s Pop Hits", "playlistCount": 42},
        {"playlistId": "PL2", "title": "80s Rock", "playlistCount": 30},
    ],
    "p2": [
        {"playlistId": "PL3", "title": "Feel Good Mix", "playlistCount": 25},
    ],
    "p3": [
        {"playlistId": "PL4", "title": "Dance Anthems", "playlistCount": 50},
    ],
    "p4": [
        {"playlistId": "PL5", "title": "Chill Vibes", "playlistCount": 18},
        {"playlistId": "PL6", "title": "Late Night", "playlistCount": 22},
    ],
}

# ytmusicapi.get_charts() returns a dict like:
#   {"countries": {...}, "videos": [...], "artists": [...], "genres": [...]}
# Items have different shapes per chart (artists have subscribers/rank, not
# subtitle; videos/genres have playlistId).
_DEFAULT_CHARTS = {
    "countries": {"selected": {"text": "United States"}, "options": ["ZZ"]},
    "videos": [
        {"title": "Daily Top Music Videos", "playlistId": "PLV1", "thumbnails": []},
        {"title": "Weekly Top Music Videos", "playlistId": "PLV2", "thumbnails": []},
    ],
    "artists": [
        {"title": "Artist X", "browseId": "UCX", "subscribers": "9.62M", "rank": "1", "trend": "neutral"},
        {"title": "Artist Y", "browseId": "UCY", "subscribers": "5.00M", "rank": "2", "trend": "up"},
    ],
    "genres": [
        {"title": "Top Pop Videos", "playlistId": "PLG1", "thumbnails": []},
    ],
}


class MockYTM:
    """Minimal ytmusicapi stub returning canned fixtures for get_home,
    get_mood_categories, get_mood_playlists, get_charts. Shape mirrors
    ytmusicapi's real responses. Pass overrides to customize per-test."""

    def __init__(self, home=None, mood_categories=None, mood_playlists=None,
                 charts=None):
        self._home = home if home is not None else _DEFAULT_HOME
        self._mood_cats = (mood_categories if mood_categories is not None
                           else _DEFAULT_MOOD_CATEGORIES)
        self._mood_pls = (mood_playlists if mood_playlists is not None
                          else _DEFAULT_MOOD_PLAYLISTS)
        self._charts = charts if charts is not None else _DEFAULT_CHARTS

    def get_home(self):
        return self._home

    def get_mood_categories(self):
        return self._mood_cats

    def get_mood_playlists(self, params):
        return self._mood_pls.get(params, [])

    def get_charts(self):
        return self._charts


class HomeTests(unittest.TestCase):
    def test_home_returns_home_sections_key(self):
        result = handle("home", {}, MockYTM())
        self.assertIn("home_sections", result)
        self.assertNotIn("home", result)
        sections = result["home_sections"]
        self.assertIsInstance(sections, list)
        for sec in sections:
            self.assertIn("title", sec)
            self.assertIn("items", sec)
            self.assertIsInstance(sec["items"], list)

    def test_home_item_shape(self):
        result = handle("home", {}, MockYTM())
        item = result["home_sections"][0]["items"][0]
        self.assertEqual(item["title"], "Mix 1")
        self.assertEqual(item["subtitle"], "Playlist")
        self.assertEqual(item["playlist_id"], "PL1")
        self.assertEqual(item["video_id"], "v1")
        self.assertEqual(item["artist"], "Artist A")
        self.assertEqual(item["browse_id"], "UCM1")

    def test_home_skips_missing_fields(self):
        home = [{"title": "sec", "contents": [{"title": "x"}]}]
        result = handle("home", {}, MockYTM(home=home))
        item = result["home_sections"][0]["items"][0]
        self.assertEqual(item["title"], "x")
        self.assertEqual(item["subtitle"], "")
        self.assertIsNone(item["playlist_id"])
        self.assertIsNone(item["video_id"])
        self.assertIsNone(item["artist"])
        self.assertIsNone(item["browse_id"])

    def test_home_empty_section_no_crash(self):
        home = [{"title": "empty", "contents": []}]
        result = handle("home", {}, MockYTM(home=home))
        self.assertEqual(result, {"home_sections": [{"title": "empty", "items": []}]})


class ExploreTests(unittest.TestCase):
    def test_explore_flattens_categories(self):
        result = handle("explore", {}, MockYTM())
        self.assertIn("explore_playlists", result)
        playlists = result["explore_playlists"]
        # 2 + 1 + 1 + 2 = 6 playlists across all categories.
        self.assertEqual(len(playlists), 6)
        self.assertEqual(playlists[0]["id"], "PL1")
        self.assertEqual(playlists[0]["title"], "80s Pop Hits")
        # subtitle carries the category title ("1980s").
        self.assertEqual(playlists[0]["subtitle"], "1980s")
        self.assertEqual(playlists[0]["count"], 42)
        self.assertEqual(playlists[5]["id"], "PL6")
        self.assertEqual(playlists[5]["title"], "Late Night")

    def test_explore_skips_categories_without_params(self):
        cats = {
            "For you": [
                {"params": "p1", "title": "good"},
                {"title": "no params here"},  # skipped
            ],
            "Bad section": "not a list",  # skipped
        }
        pls = {"p1": [{"playlistId": "PL1", "title": "ok"}]}
        result = handle("explore", {}, MockYTM(mood_categories=cats,
                                               mood_playlists=pls))
        playlists = result["explore_playlists"]
        self.assertEqual(len(playlists), 1)
        self.assertEqual(playlists[0]["id"], "PL1")

    def test_explore_handles_empty_categories(self):
        cats = {"Empty": []}
        result = handle("explore", {}, MockYTM(mood_categories=cats))
        self.assertEqual(result, {"explore_playlists": []})


class ChartsTests(unittest.TestCase):
    def test_charts_groups_by_chart_name(self):
        result = handle("charts", {}, MockYTM())
        self.assertIn("charts", result)
        entries = result["charts"]
        # 2 videos + 2 artists + 1 genre = 5 entries.
        self.assertEqual(len(entries), 5)
        chart_names = {e["chart"] for e in entries}
        self.assertEqual(chart_names, {"videos", "artists", "genres"})

    def test_charts_video_item_shape(self):
        result = handle("charts", {}, MockYTM())
        videos = [e for e in result["charts"] if e["chart"] == "videos"]
        self.assertEqual(len(videos), 2)
        first = videos[0]
        self.assertEqual(first["title"], "Daily Top Music Videos")
        self.assertEqual(first["playlist_id"], "PLV1")
        self.assertIsNone(first["video_id"])
        self.assertEqual(first["subtitle"], "")

    def test_charts_artist_item_uses_subscribers_as_subtitle(self):
        result = handle("charts", {}, MockYTM())
        artists = [e for e in result["charts"] if e["chart"] == "artists"]
        self.assertEqual(len(artists), 2)
        first = artists[0]
        self.assertEqual(first["title"], "Artist X")
        self.assertEqual(first["subtitle"], "9.62M")  # subscribers field
        self.assertIsNone(first["video_id"])
        self.assertIsNone(first["playlist_id"])

    def test_charts_skips_non_list_values(self):
        charts = {
            "videos": [{"title": "V1", "playlistId": "PL1"}],
            "countries": {"selected": "not a list"},  # skipped
            "Bad": "also not a list",  # skipped
            "Empty": [],  # skipped (no entries)
        }
        result = handle("charts", {}, MockYTM(charts=charts))
        entries = result["charts"]
        self.assertEqual(len(entries), 1)
        self.assertEqual(entries[0]["title"], "V1")
        self.assertEqual(entries[0]["chart"], "videos")

    def test_charts_skips_non_dict_items(self):
        charts = {"videos": ["not a dict", {"title": "ok", "playlistId": "PL1"}]}
        result = handle("charts", {}, MockYTM(charts=charts))
        entries = result["charts"]
        self.assertEqual(len(entries), 1)
        self.assertEqual(entries[0]["title"], "ok")


class ResolveTests(unittest.TestCase):
    def test_fast_resolve_passes_remote_components_top_level_and_accepts_muxed(self):
        """Regression: ejs:github must be a top-level yt-dlp option, and a
        muxed format with audio is playable when YouTube hides audio-only
        formats (SABR)."""
        import yt as ytmod
        captured = {}

        def fake_extract(opts, url):
            captured.update(opts)
            return {
                "title": "flos / 猫又おかゆ (Cover)",
                "artist": "Nekomata Okayu",
                "formats": [
                    {
                        "format_id": "18",
                        "acodec": "mp4a.40.2",
                        "vcodec": "avc1.42001E",
                        "url": "https://example.invalid/audio-video.mp4",
                        "abr": 96,
                        "asr": 44100,
                        "ext": "mp4",
                    }
                ],
            }

        with mock.patch.object(ytmod, "_extract_with_retry", side_effect=fake_extract), \
             mock.patch.object(ytmod, "_browser_name", return_value=None), \
             mock.patch.object(ytmod, "_cookie_pair", return_value=(None, None)):
            result = ytmod.handle(
                "resolve_url", {"video_id": "4muYzftomAE", "quality": "fast"}, MockYTM()
            )
        self.assertEqual(captured.get("remote_components"), ["ejs:github"])
        self.assertEqual(captured["extractor_args"]["youtube"]["player_client"], ["mweb"])
        self.assertNotIn(
            "remote_components",
            captured.get("extractor_args", {}).get("youtube", {}),
        )
        resolved = result["resolve"]
        self.assertEqual(resolved["title"], "flos / 猫又おかゆ (Cover)")
        self.assertEqual(resolved["codec"], "AAC")
        self.assertEqual(resolved["url"], "https://example.invalid/audio-video.mp4")

    def _premium_resolve(self, fmt):
        fmt = {"url": "https://example.invalid/a", "acodec": "mp4a.40.2", **fmt}
        with mock.patch("yt._extract_with_retry", return_value={"title": "t", "formats": [fmt]}), \
                mock.patch("yt._browser_name", return_value=None), \
                mock.patch("yt._cookie_pair", return_value=("c", "c")), \
                mock.patch("yt._write_cookie_temp", return_value="/nonexistent/c"):
            r = handle("resolve_url", {"video_id": "v", "quality": "premium"}, None)["resolve"]
        return r["abr"], r["premium"]

    def test_video_bitrate_is_not_reported_as_premium_audio(self):
        # Format 18 (360p): yt-dlp gives only the video + audio total.
        muxed = {"vcodec": "avc1.42001E", "abr": None, "tbr": 342.482}
        self.assertEqual(self._premium_resolve(muxed), (0, False))
        # For audio-only formats the total is the audio bitrate.
        audio = {"vcodec": "none", "abr": None, "tbr": 256.0}
        self.assertEqual(self._premium_resolve(audio), (256, True))

    def test_muxed_fallback_picks_the_smallest_video_with_full_audio(self):
        def fmt(i, acodec, tbr):
            return {"url": f"https://example.invalid/{i}", "vcodec": "avc1",
                    "acodec": acodec, "abr": None, "tbr": tbr}
        fmts = [fmt(91, "mp4a.40.5", 91.6), fmt(93, "mp4a.40.2", 297.4),
                fmt(18, "mp4a.40.2", 342.4), fmt(301, "mp4a.40.2", 4273.0)]
        with mock.patch("yt._extract_with_retry", return_value={"title": "t", "formats": fmts}), \
                mock.patch("yt._browser_name", return_value=None), \
                mock.patch("yt._cookie_pair", return_value=(None, None)):
            r = handle("resolve_url", {"video_id": "v"}, None)["resolve"]
        self.assertEqual(r["url"], "https://example.invalid/93")


class LyricsTests(unittest.TestCase):
    PLAIN = {"lyrics": "a\nb", "hasTimestamps": False}

    def _lyrics(self, guest_result):
        """Signed-in client: YouTube refuses timed lyrics, serves plain ones."""
        ytm, guest = mock.MagicMock(), mock.MagicMock()
        ytm.get_watch_playlist.return_value = {"lyrics": "MPLYt_x"}
        ytm.get_lyrics.side_effect = lambda b, timestamps=False: (
            (_ for _ in ()).throw(RuntimeError("HTTP 400")) if timestamps else self.PLAIN)
        guest.get_lyrics.side_effect = guest_result
        with mock.patch.dict(sys.modules, {"ytmusicapi": mock.MagicMock(YTMusic=lambda: guest)}):
            return handle("get_lyrics", {"video_id": "v"}, ytm)["lyrics"]

    def test_timed_lyrics_are_fetched_as_a_guest(self):
        timed = {"hasTimestamps": True, "lyrics": [{"text": "a", "start_time": 1500}]}
        self.assertEqual(self._lyrics([timed]),
                         {"lines": [{"time": 1.5, "text": "a"}], "synced": True})

    def test_falls_back_to_plain_lyrics(self):
        got = self._lyrics(KeyError("cueRange"))
        self.assertFalse(got["synced"])
        self.assertEqual([l["text"] for l in got["lines"]], ["a", "b"])


class WaitUntilPlayableTests(unittest.TestCase):
    def _run(self, responses, available_in):
        """Run with a fake clock; returns (requests made, seconds waited)."""
        clock = [1000.0]
        with mock.patch("yt.time.time", lambda: clock[0]), \
                mock.patch("yt.time.sleep", lambda s: clock.__setitem__(0, clock[0] + s)), \
                mock.patch("urllib.request.urlopen", side_effect=responses) as opened:
            yt._wait_until_playable(
                "https://example.invalid/a",
                None if available_in is None else clock[0] + available_in,
            )
        return opened.call_count, clock[0] - 1000.0

    def test_returns_as_soon_as_the_url_is_accepted(self):
        calls, waited = self._run([OSError("403"), OSError("403"), mock.MagicMock()], 6)
        self.assertEqual(calls, 3)
        self.assertLess(waited, 2)

    def test_gives_up_at_the_time_yt_dlp_reported(self):
        _, waited = self._run(itertools.repeat(OSError("403")), 6)
        self.assertAlmostEqual(waited, 6, delta=0.5)

    def test_does_not_wait_when_the_url_is_already_available(self):
        self.assertEqual(self._run([], None), (0, 0.0))
        self.assertEqual(self._run([], -1), (0, 0.0))

    def test_resolve_waits_for_the_url_it_returns(self):
        class FakeYDL:
            def __init__(self, opts): pass
            def __enter__(self): return self
            def __exit__(self, *a): pass
            def extract_info(self, url, download=False):
                return {"title": "t", "formats": [{
                    "url": "https://example.invalid/a", "vcodec": "none",
                    "acodec": "mp4a.40.2", "abr": 129, "ext": "m4a", "available_at": 123,
                }]}
        with mock.patch.dict(sys.modules, {"yt_dlp": mock.MagicMock(YoutubeDL=FakeYDL)}), \
                mock.patch.dict(os.environ, {"JUKEBOX_YT_BROWSER": "", "JUKEBOX_YT_COOKIES": ""}), \
                mock.patch("yt._wait_until_playable") as wait:
            handle("resolve_url", {"video_id": "v"}, None)
        wait.assert_called_once_with("https://example.invalid/a", 123)


class MainLoopTests(unittest.TestCase):
    def test_init_failure_answers_each_request_once_and_still_resolves(self):
        # Rust pairs replies by order: an extra line would shift every reply.
        reqs = '{"cmd": "resolve_url", "video_id": "v"}\n{"cmd": "home"}\n'
        out = io.StringIO()
        with mock.patch.dict(os.environ, {"JUKEBOX_YT_BROWSER": ""}), \
                mock.patch("yt._have_deps", return_value=True), \
                mock.patch("yt._yt", side_effect=OSError("Connection refused")), \
                mock.patch("yt.handle", return_value={"resolve": {}}), \
                mock.patch("sys.stdin", io.StringIO(reqs)), \
                mock.patch("sys.stderr", io.StringIO()), \
                mock.patch("sys.stdout", out):
            yt.main()
        replies = [json.loads(line) for line in out.getvalue().splitlines()]
        self.assertEqual([r["ok"] for r in replies], [True, False])
        self.assertIn("can't reach music.youtube.com", replies[1]["error"])


if __name__ == "__main__":
    unittest.main()
