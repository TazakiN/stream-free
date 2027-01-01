"""Netflix-styled libmpv playback view preserving all stream & OSC reliability."""

import json
import os
import re
import subprocess
import sys
import threading
import time

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GLib, Gtk, Pango

from . import api, imaging, store
from .feeder import Feeder
from .mpris import MprisService
from .mpv import (
    MPV_END_FILE_REASON_EOF,
    MPV_END_FILE_REASON_ERROR,
    MPV_EVENT_CLIENT_MESSAGE,
    MPV_EVENT_END_FILE,
    MPV_EVENT_FILE_LOADED,
    MPV_EVENT_SHUTDOWN,
    Mpv,
)

APP_DIR = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OSC_SCRIPT = os.path.join(APP_DIR, "assets", "idlix_osc.lua")
MAX_SUBTITLE_BYTES = 2 * 1024 * 1024  # Spec limit: 2 MB
MAX_IMPORTED_SUBTITLES = 8  # Spec limit: 8 imported subtitles per viewing
CLAIM_REFRESH_INTERVAL_MS = 180000  # 3 min conservative refresh cadence
MAX_AUTO_RECOVERIES = 2  # Auto-recover transient CDN drops / expired sessions up to 2x

_INTRO_CHAPTER_RE = re.compile(
    r"\b(intro|opening|op|op\s*\d+|title\s*sequence|recap|theme|previously)\b",
    re.IGNORECASE,
)
_OUTRO_CHAPTER_RE = re.compile(
    r"\b(outro|ending|ed|ed\s*\d+|credits|end\s*credits|preview|next\s*episode)\b",
    re.IGNORECASE,
)


def parse_chapters_for_markers(chapters_raw, duration):
    """Extract (intro_range, outro_range) from mpv's chapter-list JSON or list.

    Returns ((intro_start, intro_end) | None, (outro_start, outro_end) | None).
    """
    if not chapters_raw:
        return None, None
    chapters = chapters_raw
    if isinstance(chapters_raw, str):
        try:
            chapters = json.loads(chapters_raw)
        except Exception:
            return None, None
    if not isinstance(chapters, list) or not chapters:
        return None, None

    dur = float(duration or 0.0)
    parsed = []
    for ch in chapters:
        if not isinstance(ch, dict):
            continue
        try:
            start = float(ch.get("time", -1.0))
        except Exception:
            continue
        if start < 0:
            continue
        title = str(ch.get("title") or "").strip()
        parsed.append((start, title))

    if not parsed:
        return None, None
    parsed.sort(key=lambda item: item[0])

    intro_range = None
    outro_range = None
    for i, (start, title) in enumerate(parsed):
        end = parsed[i + 1][0] if i + 1 < len(parsed) else dur
        if end <= start:
            continue
        length = end - start
        if (
            intro_range is None
            and title
            and _INTRO_CHAPTER_RE.search(title)
            and (dur <= 0 or start <= max(360.0, dur * 0.40))
            and 15.0 <= length <= 240.0
        ):
            intro_range = (start, end)
        if (
            outro_range is None
            and title
            and _OUTRO_CHAPTER_RE.search(title)
            and dur > 0
            and start >= dur * 0.65
            and length >= 12.0
        ):
            outro_range = (start, end)

    return intro_range, outro_range


def compute_prompt_state(
    *,
    pos,
    dur,
    is_episode,
    skip_intro_secs,
    skip_outro_secs,
    intro_range,
    outro_range,
    skip_intro_done,
    skip_outro_done,
    up_next_dismissed,
    autoplay_next,
    next_ep_label,
):
    """Compute the floating video prompt tuple: (mode, title, subtitle, primary)."""
    if dur <= 0 or pos < 0:
        return ("none", "", "", "")

    # 1. Intro window
    intro_active = False
    if not skip_intro_done:
        if intro_range is not None:
            intro_active = intro_range[0] <= pos < (intro_range[1] - 1.5)
        elif is_episode and skip_intro_secs > 0 and dur >= 300.0:
            intro_active = 3.0 <= pos <= min(260.0, dur * 0.25)

    # 2. Outro start
    outro_start = None
    has_post_credits = False
    if outro_range is not None:
        outro_start = outro_range[0]
        has_post_credits = outro_range[1] < (dur - 15.0)
    elif is_episode and skip_outro_secs > 0 and dur >= 360.0:
        outro_start = max(60.0, dur - float(skip_outro_secs))

    remaining = dur - pos
    outro_active = (
        outro_start is not None
        and not skip_outro_done
        and outro_start <= pos < (dur - 2.0)
    )

    # 3. Up Next card window (final 30s, or up to 45s if real outro ends near EOF)
    up_next_window = 30.0
    if outro_range is not None and not has_post_credits and outro_start is not None:
        up_next_window = min(45.0, max(30.0, dur - outro_start))

    up_next_active = (
        bool(next_ep_label)
        and not up_next_dismissed
        and not has_post_credits
        and dur > 60.0
        and 0.0 < remaining <= up_next_window
    )

    if up_next_active:
        if autoplay_next:
            sub = f"Auto-playing in {max(1, int(round(remaining)))}s"
        else:
            sub = "Auto-Next is OFF"
        return ("upnext", next_ep_label, sub, "Play Next")

    if outro_active:
        if has_post_credits:
            return ("outro", "", "", "Skip Outro")
        if next_ep_label:
            return ("outro", "", "", "Skip Outro · Next Ep")
        return ("outro", "", "", "Skip Credits")

    if intro_active:
        return ("intro", "", "", "Skip Intro")

    return ("none", "", "", "")


def _build_season_playlist(series_title, series_slug, series_backdrop, series_poster, season_num, episodes):
    """Build PlayerView playlist entries from raw API season episode dicts."""
    playlist = []
    for ep in episodes or []:
        ep_id = ep.get("id")
        ep_num = ep.get("episodeNumber")
        ep_name = ep.get("name") or f"Episode {ep_num}"
        display_title = f"{series_title} · S{season_num} E{ep_num} · {ep_name}"
        meta = {
            "contentType": "episode",
            "id": ep_id,
            "title": f"{series_title} · S{season_num} E{ep_num}",
            "seriesTitle": series_title,
            "seriesSlug": series_slug,
            "seasonNumber": season_num,
            "episodeNumber": ep_num,
            "episodeName": ep_name,
            "runtime": ep.get("runtime"),
            "overview": ep.get("overview") or "",
            "stillPath": ep.get("stillPath") or series_backdrop,
            "posterPath": series_poster,
        }
        playlist.append(
            {
                "content_type": "episode",
                "content_id": ep_id,
                "title": display_title,
                "meta": meta,
                "has_video": ep.get("hasVideo", True),
            }
        )
    return playlist


def _choose_hwdec():
    override = os.environ.get("IDLIX_HWDEC")
    if override:
        return override
    if os.path.exists("/dev/nvidia0"):
        return "auto-safe"
    # vaapi-copy avoids XWayland EGL/VAAPI zero-copy init errors while keeping GPU decode.
    return "vaapi-copy,auto-safe"


def _resolve_hwdec_setting(setting_val):
    val = str(setting_val or "auto").strip().lower()
    if val in ("auto", ""):
        return _choose_hwdec()
    if val in ("off", "no", "none", "disabled"):
        return "no"
    return val


def _terminate_proc(proc):
    if proc is None:
        return
    try:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=1.5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=1.0)
    except Exception:
        pass


def _extract_season_episodes(s_data):
    """Extract episode list from either nested {'season': {'episodes': [...]}} or flat {'episodes': [...]}."""
    if not isinstance(s_data, dict):
        return []
    season_obj = s_data.get("season")
    if isinstance(season_obj, dict) and isinstance(season_obj.get("episodes"), list):
        return season_obj["episodes"]
    if isinstance(s_data.get("episodes"), list):
        return s_data["episodes"]
    return []


def _mint_with_cancel(action, site_key=None, cancel=None, timeout=65):
    """Run the WebKitGTK Turnstile subprocess and terminate it cleanly if cancelled."""
    if cancel is not None and cancel.is_set():
        return None
    env = os.environ.copy()
    existing_pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = f"{APP_DIR}:{existing_pp}" if existing_pp else APP_DIR
    cmd = [sys.executable, "-m", "idlix_linux.turnstile", str(action or "play")]
    if site_key:
        cmd.append(str(site_key))
    try:
        proc = subprocess.Popen(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
    except Exception:
        return None

    deadline = time.monotonic() + max(5.0, float(timeout))
    while True:
        rc = proc.poll()
        if rc is not None:
            break
        if cancel is not None and cancel.is_set():
            _terminate_proc(proc)
            return None
        if time.monotonic() >= deadline:
            _terminate_proc(proc)
            return None
        if cancel is not None:
            if cancel.wait(0.15):
                _terminate_proc(proc)
                return None
        else:
            time.sleep(0.15)

    try:
        out = proc.stdout.read().strip() if proc.stdout else ""
    except Exception:
        out = ""
    try:
        err_txt = proc.stderr.read().strip() if proc.stderr else ""
    except Exception:
        err_txt = ""
    if proc.returncode != 0 or not out:
        if err_txt:
            lines = [ln.strip() for ln in err_txt.splitlines() if ln.strip()]
            for ln in reversed(lines):
                if ln.startswith("Turnstile verification failed:"):
                    raise api.ApiError(0, ln)
            for ln in reversed(lines):
                if "DeprecationWarning" not in ln and "Gtk-WARNING" not in ln:
                    raise api.ApiError(0, ln)
        return None
    return out


class PlayerView:
    """Embedded libmpv video surface with Episodes Drawer, Skip Intro/Outro & Auto-Next."""

    def __init__(
        self,
        window,
        client,
        on_leave,
        on_toggle_fullscreen,
        run_bg,
        on_playback_active=None,
    ):
        self.window = window
        self.client = client
        self.on_leave = on_leave
        self.on_toggle_fullscreen = on_toggle_fullscreen
        self.run_bg = run_bg
        self.on_playback_active = on_playback_active

        self.player = None
        self.feeder = None
        self.event_id = None
        self.save_id = None
        self._claim_refresh_id = None
        self._renewal_token = None
        self._qualities = []
        self._active_quality = 0
        self._imported_sub_count = 0
        self._imported_sub_paths = []  # [(filename, label), ...]
        self.fullscreen = False

        self._last_play_args = None
        self._play_meta = None
        self._play_title = ""
        self._playlist = []
        self._playlist_index = -1
        self._pending_subs = []
        self._redeemed_subs = []
        self._pending_resume = 0.0
        self._has_loaded = False
        self._last_redeemed = None
        self._recovery_count = 0
        self._loaded_at = 0.0
        self._force_sw_decode = False
        self._up_next_dismissed = False
        self._skip_intro_done = False
        self._skip_outro_done = False
        self._intro_range = None
        self._outro_range = None
        self._last_osc_prompt = ("none", "", "", "")
        self._last_action_ts = {}
        self._caption_prefs = store.load_caption_prefs()
        self._settings = store.load_settings()

        # Series & Episodes Drawer state
        self._series_cache = {}  # slug -> series detail dict
        self._season_cache = {}  # (slug, season_num) -> (raw_episodes, playlist)
        self._series_slug = None
        self._series_title = ""
        self._series_seasons = []  # list of season dicts sorted by seasonNumber
        self._drawer_season_num = None
        self._drawer_open = False
        self._drawer_gen = 0
        self._syncing_drawer_sw = False

        self._play_gen = 0
        self._play_cancel = None

        self._mpris = MprisService(
            on_play_pause=self._mpris_play_pause,
            on_play=self._mpris_play,
            on_pause=self._mpris_pause,
            on_stop=self.leave,
            on_next=lambda: self._play_adjacent(1),
            on_prev=lambda: self._play_adjacent(-1),
            on_seek=self._mpris_seek,
            on_raise=self._mpris_raise,
        )

        self.widget = self._build()

    # --- UI construction -------------------------------------------------

    def _build(self):
        # EventBox with visible_window=True guarantees an opaque black X11 backdrop
        # so previous Gtk.Stack pages never bleed through behind the video surface.
        page = Gtk.EventBox()
        page.set_visible_window(True)
        page.get_style_context().add_class("player-bg")

        self._root_hbox = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=0)
        self._root_hbox.get_style_context().add_class("player-bg")

        overlay = Gtk.Overlay()
        overlay.get_style_context().add_class("player-bg")
        overlay.set_hexpand(True)
        overlay.set_vexpand(True)

        # Native X11 surface for libmpv wid embedding (no cairo draw handler).
        self.video_area = Gtk.DrawingArea()
        self.video_area.get_style_context().add_class("player-bg")
        self.video_area.set_hexpand(True)
        self.video_area.set_vexpand(True)
        self.video_area.set_can_focus(True)
        overlay.add(self.video_area)

        # Netflix-style centered dark loading / error card.
        self._overlay_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self._overlay_box.get_style_context().add_class("player-overlay-card")
        self._overlay_box.set_valign(Gtk.Align.CENTER)
        self._overlay_box.set_halign(Gtk.Align.CENTER)
        self._overlay_box.set_size_request(380, -1)

        kicker_row = Gtk.Box(spacing=6)
        kicker_row.set_halign(Gtk.Align.CENTER)
        mono = Gtk.Label(label="I")
        mono.get_style_context().add_class("billboard-monogram")
        kicker_row.pack_start(mono, False, False, 0)
        kicker = Gtk.Label(label="N O W  P L A Y I N G")
        kicker.get_style_context().add_class("billboard-kicker")
        kicker_row.pack_start(kicker, False, False, 0)
        self._kicker_row = kicker_row
        self._overlay_box.pack_start(kicker_row, False, False, 0)

        self._spinner = Gtk.Spinner()
        self._spinner.set_size_request(36, 36)
        self._spinner.set_halign(Gtk.Align.CENTER)
        self._spinner.set_margin_top(4)
        self._overlay_box.pack_start(self._spinner, False, False, 0)

        self._title_lbl = Gtk.Label(label="")
        self._title_lbl.get_style_context().add_class("row-title")
        self._title_lbl.set_max_width_chars(46)
        self._title_lbl.set_ellipsize(Pango.EllipsizeMode.END)
        self._title_lbl.set_justify(Gtk.Justification.CENTER)
        self._overlay_box.pack_start(self._title_lbl, False, False, 0)

        self._status_lbl = Gtk.Label(label="")
        self._status_lbl.get_style_context().add_class("subtle")
        self._status_lbl.set_line_wrap(True)
        self._status_lbl.set_max_width_chars(42)
        self._status_lbl.set_justify(Gtk.Justification.CENTER)
        self._overlay_box.pack_start(self._status_lbl, False, False, 0)

        self._btn_row = Gtk.Box(spacing=10)
        self._btn_row.set_halign(Gtk.Align.CENTER)
        self._btn_row.set_margin_top(8)

        self._retry_btn = Gtk.Button(label="↻  Retry")
        self._retry_btn.get_style_context().add_class("nf-play")
        self._retry_btn.connect("clicked", self._on_retry)
        self._btn_row.pack_start(self._retry_btn, False, False, 0)

        self._cancel_btn = Gtk.Button(label="Cancel")
        self._cancel_btn.get_style_context().add_class("nf-info")
        self._cancel_btn.connect("clicked", lambda _b: self.leave())
        self._btn_row.pack_start(self._cancel_btn, False, False, 0)

        self._overlay_box.pack_start(self._btn_row, False, False, 0)

        self._overlay_box.set_no_show_all(True)
        self._spinner.set_no_show_all(True)
        self._retry_btn.set_no_show_all(True)
        self._overlay_box.hide()
        overlay.add_overlay(self._overlay_box)

        self._root_hbox.pack_start(overlay, True, True, 0)

        # Collapsible right-side Episodes Drawer (sibling to video_area -> never occluded by X11 wid).
        self._ep_drawer_revealer = self._build_episodes_drawer()
        self._root_hbox.pack_start(self._ep_drawer_revealer, False, False, 0)

        page.add(self._root_hbox)
        return page

    def _build_episodes_drawer(self):
        revealer = Gtk.Revealer()
        revealer.set_transition_type(Gtk.RevealerTransitionType.SLIDE_LEFT)
        revealer.set_transition_duration(180)
        revealer.set_reveal_child(False)

        drawer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        drawer.get_style_context().add_class("player-ep-drawer")
        drawer.set_size_request(376, -1)

        # Header: Series title + close button
        hdr = Gtk.Box(spacing=10)
        hdr.get_style_context().add_class("player-drawer-header")

        hdr_txt = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        self._drawer_series_lbl = Gtk.Label(label="Episodes", xalign=0)
        self._drawer_series_lbl.get_style_context().add_class("player-drawer-title")
        self._drawer_series_lbl.set_ellipsize(Pango.EllipsizeMode.END)
        self._drawer_series_lbl.set_max_width_chars(28)
        hdr_txt.pack_start(self._drawer_series_lbl, False, False, 0)

        self._drawer_meta_lbl = Gtk.Label(label="", xalign=0)
        self._drawer_meta_lbl.get_style_context().add_class("drawer-ep-meta")
        self._drawer_meta_lbl.set_ellipsize(Pango.EllipsizeMode.END)
        hdr_txt.pack_start(self._drawer_meta_lbl, False, False, 0)
        hdr.pack_start(hdr_txt, True, True, 0)

        close_btn = Gtk.Button(label="×")
        close_btn.get_style_context().add_class("player-drawer-close")
        close_btn.set_valign(Gtk.Align.CENTER)
        close_btn.set_tooltip_text("Close Episodes (E / Esc)")
        close_btn.connect("clicked", lambda _b: self._set_episodes_drawer(False))
        hdr.pack_start(close_btn, False, False, 0)
        drawer.pack_start(hdr, False, False, 0)

        # Controls bar: Season dropdown + Auto-Next switch
        bar = Gtk.Box(spacing=10)
        bar.get_style_context().add_class("player-drawer-bar")

        self._drawer_season_btn = Gtk.MenuButton()
        self._drawer_season_btn.get_style_context().add_class("season-dropdown-btn")
        self._drawer_season_lbl = Gtk.Label(label="Season 1")
        s_inner = Gtk.Box(spacing=6)
        s_inner.pack_start(self._drawer_season_lbl, False, False, 0)
        s_caret = Gtk.Label(label="▾")
        s_caret.get_style_context().add_class("subtle")
        s_inner.pack_start(s_caret, False, False, 0)
        self._drawer_season_btn.add(s_inner)

        self._drawer_season_pop = Gtk.Popover()
        self._drawer_season_pop.get_style_context().add_class("season-popover")
        self._drawer_season_pop.set_position(Gtk.PositionType.BOTTOM)
        self._drawer_season_pop_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        pop_scroll = Gtk.ScrolledWindow()
        pop_scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        pop_scroll.set_propagate_natural_height(True)
        pop_scroll.set_max_content_height(300)
        pop_scroll.add(self._drawer_season_pop_box)
        self._drawer_season_pop.add(pop_scroll)
        self._drawer_season_btn.set_popover(self._drawer_season_pop)
        bar.pack_start(self._drawer_season_btn, False, False, 0)

        bar_spacer = Gtk.Box()
        bar.pack_start(bar_spacer, True, True, 0)

        an_box = Gtk.Box(spacing=8)
        an_box.set_valign(Gtk.Align.CENTER)
        an_lbl = Gtk.Label(label="Auto-Next")
        an_lbl.get_style_context().add_class("settings-label")
        an_lbl.set_tooltip_text("Automatically play the next episode (A)")
        an_box.pack_start(an_lbl, False, False, 0)

        self._drawer_autonext_sw = Gtk.Switch()
        self._drawer_autonext_sw.set_valign(Gtk.Align.CENTER)
        self._drawer_autonext_sw.set_active(bool(self._settings.get("autoplay_next", True)))
        self._drawer_autonext_sw.connect("notify::active", self._on_drawer_autonext_toggled)
        an_box.pack_start(self._drawer_autonext_sw, False, False, 0)
        bar.pack_start(an_box, False, False, 0)

        drawer.pack_start(bar, False, False, 0)

        # Status / loading label inside drawer
        self._drawer_status_lbl = Gtk.Label(label="")
        self._drawer_status_lbl.get_style_context().add_class("subtle")
        self._drawer_status_lbl.set_margin_top(20)
        self._drawer_status_lbl.set_margin_bottom(12)
        self._drawer_status_lbl.set_margin_start(16)
        self._drawer_status_lbl.set_margin_end(16)
        self._drawer_status_lbl.set_line_wrap(True)
        self._drawer_status_lbl.set_no_show_all(True)
        self._drawer_status_lbl.hide()
        drawer.pack_start(self._drawer_status_lbl, False, False, 0)

        # Scrollable episode list
        self._drawer_scroll = Gtk.ScrolledWindow()
        self._drawer_scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self._drawer_scroll.set_vexpand(True)

        self._drawer_ep_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        self._drawer_ep_box.set_margin_start(12)
        self._drawer_ep_box.set_margin_end(12)
        self._drawer_ep_box.set_margin_top(12)
        self._drawer_ep_box.set_margin_bottom(16)
        self._drawer_scroll.add(self._drawer_ep_box)
        drawer.pack_start(self._drawer_scroll, True, True, 0)

        revealer.add(drawer)
        return revealer

    # --- overlay & debounce helpers --------------------------------------

    def _debounce(self, key, min_gap=0.14):
        now = time.monotonic()
        last = self._last_action_ts.get(key, 0.0)
        if now - last < min_gap:
            return False
        self._last_action_ts[key] = now
        return True

    def _show_loading(self, title, status):
        self._push_osc_prompt("none")
        self.video_area.hide()
        self._kicker_row.show_all()
        self._title_lbl.set_text(title)
        self._title_lbl.show()
        self._status_lbl.set_text(status)
        self._status_lbl.show()
        self._spinner.show()
        self._spinner.start()
        self._retry_btn.hide()
        self._cancel_btn.set_label("Cancel")
        self._cancel_btn.show()
        self._btn_row.show()
        self._overlay_box.show()
        self.widget.queue_draw()

    def _show_error(self, message):
        self._push_osc_prompt("none")
        self.video_area.hide()
        self._kicker_row.show_all()
        self._spinner.stop()
        self._spinner.hide()
        self._title_lbl.show()
        self._status_lbl.set_text(message)
        self._status_lbl.show()
        self._retry_btn.show()
        self._cancel_btn.set_label("Back")
        self._cancel_btn.show()
        self._btn_row.show()
        self._overlay_box.show()
        self.widget.queue_draw()

    def _hide_overlay(self):
        self._spinner.stop()
        self._overlay_box.hide()

    def _push_osc_prompt(self, mode, title="", subtitle="", primary=""):
        tup = (str(mode or "none"), str(title or ""), str(subtitle or ""), str(primary or ""))
        if tup == self._last_osc_prompt:
            return
        self._last_osc_prompt = tup
        if self.player and self.player.handle:
            self.player.command_async(
                "script-message", "idlix-osc-prompt", tup[0], tup[1], tup[2], tup[3]
            )

    def _sync_osc_episode_state(self):
        if not (self.player and self.player.handle):
            return
        has_ep = "yes" if self._is_episode() else "no"
        has_prev = "yes" if self._has_prev_episode() else "no"
        has_next = "yes" if self._has_next_episode() else "no"
        drawer = "yes" if self._drawer_open else "no"
        self.player.command_async(
            "script-message", "idlix-osc-episodes", has_ep, has_prev, has_next, drawer
        )

    def _sync_osc_autonext(self):
        enabled = bool(self._settings.get("autoplay_next", True))
        if self.player and self.player.handle:
            self.player.command_async(
                "script-message", "idlix-osc-autonext", "yes" if enabled else "no"
            )

    # --- Auto-Next toggle (synced across Drawer, OSC, Settings & shortcut) -

    def _on_drawer_autonext_toggled(self, sw, _pspec):
        if self._syncing_drawer_sw:
            return
        self._set_auto_next(bool(sw.get_active()), show_osd=True)

    def _set_auto_next(self, enabled, show_osd=True):
        val = bool(enabled)
        self._settings["autoplay_next"] = val
        store.update_setting("autoplay_next", val)
        self._syncing_drawer_sw = True
        try:
            if self._drawer_autonext_sw.get_active() != val:
                self._drawer_autonext_sw.set_active(val)
        finally:
            self._syncing_drawer_sw = False
        self._sync_osc_autonext()
        if show_osd and self.player and self.player.handle:
            self.player.command_async(
                "show-text",
                f"Auto-Next Episode: {'ON' if val else 'OFF'}",
                "2000",
            )
        # Re-evaluate Up Next subtitle immediately
        self._update_prompt_overlays()

    def _toggle_auto_next(self):
        if not self._debounce("autonext", 0.14):
            return False
        cur = bool(self._settings.get("autoplay_next", True))
        self._set_auto_next(not cur, show_osd=True)
        return True

    def refresh_settings(self):
        """Reload persisted settings (e.g. when Settings dialog closes)."""
        self._settings = store.load_settings()
        val = bool(self._settings.get("autoplay_next", True))
        self._syncing_drawer_sw = True
        try:
            if self._drawer_autonext_sw.get_active() != val:
                self._drawer_autonext_sw.set_active(val)
        finally:
            self._syncing_drawer_sw = False
        self._sync_osc_autonext()
        self._update_prompt_overlays()

    # --- Episodes Drawer & Lazy Series/Season Hydration ------------------

    def _is_episode(self):
        if self._play_meta and self._play_meta.get("contentType") == "episode":
            return True
        if self._series_slug:
            return True
        if self._playlist and len(self._playlist) > 1:
            return True
        return False

    def _toggle_episodes_drawer(self):
        if not self._is_episode():
            return False
        if not self._debounce("drawer", 0.14):
            return False
        self._set_episodes_drawer(not self._drawer_open)
        return True

    def _set_episodes_drawer(self, opened):
        want = bool(opened) and self._is_episode()
        self._drawer_open = want
        self._ep_drawer_revealer.set_reveal_child(want)
        self._sync_osc_episode_state()
        if want:
            self._sync_drawer_header_and_list()
        else:
            try:
                self.video_area.grab_focus()
            except Exception:
                pass

    def _current_season_number(self):
        if self._play_meta and self._play_meta.get("seasonNumber") is not None:
            try:
                return int(self._play_meta.get("seasonNumber"))
            except Exception:
                pass
        if 0 <= self._playlist_index < len(self._playlist):
            m = self._playlist[self._playlist_index].get("meta") or {}
            if m.get("seasonNumber") is not None:
                try:
                    return int(m.get("seasonNumber"))
                except Exception:
                    pass
        return 1

    def _hydrate_series_context(self, gen):
        """Fetch full series seasons & current season episodes in background."""
        meta = self._play_meta or {}
        slug = meta.get("seriesSlug") or None
        if not slug and self._playlist:
            first_meta = self._playlist[0].get("meta") or {}
            slug = first_meta.get("seriesSlug")
        self._series_slug = slug
        self._series_title = meta.get("seriesTitle") or (
            self._play_title.split(" · ")[0] if " · " in self._play_title else self._play_title
        )
        cur_season = self._current_season_number()
        self._drawer_season_num = cur_season

        if not slug:
            return

        # Seed season cache if caller already supplied a playlist for current season
        if self._playlist and (slug, cur_season) not in self._season_cache:
            raw_stub = []
            for item in self._playlist:
                im = item.get("meta") or {}
                raw_stub.append(
                    {
                        "id": item.get("content_id"),
                        "episodeNumber": im.get("episodeNumber"),
                        "name": im.get("episodeName")
                        or (
                            item.get("title", "").split(" · ")[-1]
                            if " · " in str(item.get("title", ""))
                            else item.get("title", "")
                        ),
                        "runtime": im.get("runtime"),
                        "stillPath": im.get("stillPath"),
                        "hasVideo": item.get("has_video", True),
                    }
                )
            self._season_cache[(slug, cur_season)] = (raw_stub, list(self._playlist))

        def fetch():
            series_data = self._series_cache.get(slug)
            if not isinstance(series_data, dict):
                series_data = self.client.series(slug)

            # Determine season list
            seasons = sorted(
                [
                    s
                    for s in (series_data.get("seasons") or [])
                    if isinstance(s, dict) and s.get("seasonNumber") is not None
                ],
                key=lambda s: int(s.get("seasonNumber") or 0),
            )

            # Fetch full current season if missing or only stubbed (no runtime/overview)
            need_season = (slug, cur_season) not in self._season_cache or not self._playlist
            season_eps = None
            if need_season:
                s_data = self.client.season(slug, cur_season)
                season_eps = _extract_season_episodes(s_data)
            return series_data, seasons, season_eps

        def ok(res):
            if gen != self._play_gen:
                return
            series_data, seasons, season_eps = res
            if isinstance(series_data, dict):
                self._series_cache[slug] = series_data
                if series_data.get("title"):
                    self._series_title = series_data.get("title")
            self._series_seasons = seasons

            if season_eps is not None:
                s_title = self._series_title or (series_data.get("title") if isinstance(series_data, dict) else "")
                s_back = series_data.get("backdropPath") if isinstance(series_data, dict) else None
                s_post = series_data.get("posterPath") if isinstance(series_data, dict) else None
                pl = _build_season_playlist(s_title, slug, s_back, s_post, cur_season, season_eps)
                self._season_cache[(slug, cur_season)] = (season_eps, pl)
                if not self._playlist and pl:
                    self._playlist = list(pl)
                    cur_id = meta.get("id")
                    cur_ep_num = meta.get("episodeNumber")
                    matched = -1
                    for idx, item in enumerate(self._playlist):
                        if cur_id is not None and item.get("content_id") == cur_id:
                            matched = idx
                            break
                        im = item.get("meta") or {}
                        if cur_ep_num is not None and im.get("episodeNumber") == cur_ep_num:
                            matched = idx
                            break
                    self._playlist_index = matched

            self._sync_osc_episode_state()
            self._sync_mpris()
            self._maybe_prefetch_next_season(gen)
            if self._drawer_open:
                self._sync_drawer_header_and_list()

        def err(_msg):
            pass

        self.run_bg(fetch, ok, err)

    def _next_season_number(self):
        if not self._series_seasons:
            return None
        cur = self._current_season_number()
        for s in self._series_seasons:
            sn = int(s.get("seasonNumber") or 0)
            if sn > cur:
                return sn
        return None

    def _maybe_prefetch_next_season(self, gen):
        """If playing the last playable episode of current season, prefetch Season N+1."""
        if not self._series_slug or not self._playlist:
            return
        # Check if any playable episode remains in current season
        nxt = self._playlist_index + 1
        while 0 <= nxt < len(self._playlist):
            if self._playlist[nxt].get("has_video", True):
                return
            nxt += 1

        next_sn = self._next_season_number()
        if next_sn is None:
            return
        slug = self._series_slug
        if (slug, next_sn) in self._season_cache:
            self._sync_osc_episode_state()
            return

        def fetch():
            s_data = self.client.season(slug, next_sn)
            return _extract_season_episodes(s_data)

        def ok(eps):
            if gen != self._play_gen:
                return
            series_data = self._series_cache.get(slug) or {}
            pl = _build_season_playlist(
                self._series_title or series_data.get("title") or "",
                slug,
                series_data.get("backdropPath"),
                series_data.get("posterPath"),
                next_sn,
                eps,
            )
            self._season_cache[(slug, next_sn)] = (eps, pl)
            self._sync_osc_episode_state()
            self._sync_mpris()

        self.run_bg(fetch, ok, lambda _m: None)

    def _rebuild_drawer_season_popover(self):
        for child in self._drawer_season_pop_box.get_children():
            self._drawer_season_pop_box.remove(child)

        seasons = list(self._series_seasons)
        cur_sn = self._drawer_season_num or self._current_season_number()
        if not seasons:
            seasons = [{"seasonNumber": cur_sn, "name": f"Season {cur_sn}"}]

        for s in seasons:
            sn = int(s.get("seasonNumber") or 1)
            ep_cnt = s.get("episodeCount")
            label = f"Season {sn}"
            if ep_cnt:
                label = f"{label} ({ep_cnt} eps)"
            btn = Gtk.Button()
            btn.get_style_context().add_class("season-pop-item")
            if sn == cur_sn:
                btn.get_style_context().add_class("active")
            row = Gtk.Box(spacing=8)
            lbl = Gtk.Label(label=label, xalign=0)
            row.pack_start(lbl, True, True, 0)
            if sn == cur_sn:
                chk = Gtk.Label(label="✓")
                chk.get_style_context().add_class("badge-match")
                row.pack_start(chk, False, False, 0)
            btn.add(row)
            btn.connect("clicked", self._on_drawer_season_selected, sn)
            self._drawer_season_pop_box.pack_start(btn, False, False, 0)

        self._drawer_season_pop_box.show_all()
        self._drawer_season_lbl.set_text(f"Season {cur_sn}")
        self._drawer_season_btn.set_sensitive(len(seasons) > 1)

    def _on_drawer_season_selected(self, _btn, season_num):
        self._drawer_season_pop.popdown()
        if season_num == self._drawer_season_num:
            return
        self._drawer_season_num = season_num
        self._rebuild_drawer_season_popover()
        self._load_drawer_season(season_num)

    def _sync_drawer_header_and_list(self):
        self._drawer_series_lbl.set_text(self._series_title or "Episodes")
        cur_sn = self._drawer_season_num or self._current_season_number()
        self._drawer_season_num = cur_sn
        self._rebuild_drawer_season_popover()
        self._load_drawer_season(cur_sn)

    def _load_drawer_season(self, season_num):
        self._drawer_gen += 1
        dgen = self._drawer_gen
        slug = self._series_slug

        # Serve immediately from cache or current playlist
        if slug and (slug, season_num) in self._season_cache:
            raw_eps, playlist = self._season_cache[(slug, season_num)]
            self._render_drawer_episodes(season_num, raw_eps, playlist, dgen)
            return

        if season_num == self._current_season_number() and self._playlist:
            raw_stub = []
            for item in self._playlist:
                im = item.get("meta") or {}
                raw_stub.append(
                    {
                        "id": item.get("content_id"),
                        "episodeNumber": im.get("episodeNumber"),
                        "name": im.get("episodeName")
                        or (
                            item.get("title", "").split(" · ")[-1]
                            if " · " in str(item.get("title", ""))
                            else item.get("title", "")
                        ),
                        "runtime": im.get("runtime"),
                        "stillPath": im.get("stillPath"),
                        "hasVideo": item.get("has_video", True),
                    }
                )
            self._render_drawer_episodes(season_num, raw_stub, list(self._playlist), dgen)
            return

        # Fetch season from API
        for child in self._drawer_ep_box.get_children():
            self._drawer_ep_box.remove(child)
        self._drawer_meta_lbl.set_text(f"Season {season_num} · Loading…")
        self._drawer_status_lbl.set_text(f"Loading Season {season_num} episodes…")
        self._drawer_status_lbl.show()

        if not slug:
            self._drawer_status_lbl.set_text("Episode list unavailable for this stream.")
            return

        def fetch():
            s_data = self.client.season(slug, season_num)
            return _extract_season_episodes(s_data)

        def ok(eps):
            if dgen != self._drawer_gen:
                return
            series_data = self._series_cache.get(slug) or {}
            pl = _build_season_playlist(
                self._series_title or series_data.get("title") or "",
                slug,
                series_data.get("backdropPath"),
                series_data.get("posterPath"),
                season_num,
                eps,
            )
            self._season_cache[(slug, season_num)] = (eps, pl)
            self._render_drawer_episodes(season_num, eps, pl, dgen)

        def err(msg):
            if dgen != self._drawer_gen:
                return
            self._drawer_status_lbl.set_text(f"Could not load Season {season_num}: {msg}")
            self._drawer_status_lbl.show()

        self.run_bg(fetch, ok, err)

    def _render_drawer_episodes(self, season_num, episodes, playlist, dgen):
        for child in self._drawer_ep_box.get_children():
            self._drawer_ep_box.remove(child)

        cnt = len(playlist)
        self._drawer_meta_lbl.set_text(
            f"Season {season_num} · {cnt} Episode{'s' if cnt != 1 else ''}"
        )
        if not playlist:
            self._drawer_status_lbl.set_text("No episodes available in this season.")
            self._drawer_status_lbl.show()
            return
        self._drawer_status_lbl.hide()

        cur_id = self._play_meta.get("id") if self._play_meta else None
        cur_sn = self._current_season_number()
        cur_ep_num = self._play_meta.get("episodeNumber") if self._play_meta else None

        nxt_item, _nxt_idx, _nxt_pl = self._next_episode_item()
        nxt_id = nxt_item.get("content_id") if nxt_item else None

        active_row_widget = None
        for idx, entry in enumerate(playlist):
            raw = episodes[idx] if idx < len(episodes) else {}
            im = entry.get("meta") or {}
            ep_id = entry.get("content_id")
            ep_num = im.get("episodeNumber") or raw.get("episodeNumber") or (idx + 1)
            ep_name = (
                raw.get("name")
                or im.get("episodeName")
                or (
                    entry.get("title", "").split(" · ")[-1]
                    if " · " in str(entry.get("title", ""))
                    else f"Episode {ep_num}"
                )
            )
            has_video = entry.get("has_video", True)
            runtime = raw.get("runtime") or im.get("runtime")
            still = raw.get("stillPath") or im.get("stillPath")

            is_playing = (
                (cur_id is not None and ep_id == cur_id)
                or (season_num == cur_sn and cur_ep_num is not None and ep_num == cur_ep_num)
            )
            is_up_next = (not is_playing) and (nxt_id is not None and ep_id == nxt_id)
            watched = store.is_watched("episode", ep_id)
            prog = store.get_progress("episode", ep_id) if ep_id is not None else None
            resume_pos = float(prog.get("position") or 0.0) if isinstance(prog, dict) else 0.0
            resume_dur = float(prog.get("duration") or 0.0) if isinstance(prog, dict) else 0.0

            row_btn = Gtk.Button()
            row_btn.get_style_context().add_class("drawer-ep-row")
            if is_playing:
                row_btn.get_style_context().add_class("playing")
                active_row_widget = row_btn
            row_btn.set_sensitive(bool(has_video))

            hbox = Gtk.Box(spacing=10)

            # Thumbnail with optional progress bar overlay
            thumb_overlay = Gtk.Overlay()
            thumb_overlay.set_size_request(106, 60)
            thumb_frame = Gtk.Box()
            thumb_frame.get_style_context().add_class("card-thumb")
            thumb_frame.set_size_request(106, 60)
            thumb_img = Gtk.Image()
            thumb_img.set_size_request(106, 60)
            thumb_frame.pack_start(thumb_img, True, True, 0)
            thumb_overlay.add(thumb_frame)

            if still:
                imaging.load_card_image(
                    still,
                    106,
                    60,
                    lambda pb, img=thumb_img, g=dgen: img.set_from_pixbuf(pb)
                    if (g == self._drawer_gen and pb is not None)
                    else None,
                    size=imaging.TMDB_STILL,
                    radius=5,
                    widget=thumb_img,
                )

            if resume_pos and resume_pos > 15 and (resume_dur > 0 or runtime):
                denom = resume_dur if resume_dur > 0 else max(60.0, float(runtime) * 60.0)
                frac = max(0.05, min(0.95, resume_pos / denom))
                track = Gtk.Box()
                track.get_style_context().add_class("progress-track")
                track.set_size_request(100, 3)
                track.set_valign(Gtk.Align.END)
                track.set_halign(Gtk.Align.CENTER)
                track.set_margin_bottom(3)
                fill_bar = Gtk.Box()
                fill_bar.get_style_context().add_class("progress-fill")
                fill_bar.set_size_request(max(6, int(100 * frac)), 3)
                track.pack_start(fill_bar, False, False, 0)
                thumb_overlay.add_overlay(track)

            hbox.pack_start(thumb_overlay, False, False, 0)

            # Text info
            vbox = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
            vbox.set_valign(Gtk.Align.CENTER)

            top_meta = Gtk.Box(spacing=6)
            ep_tag = Gtk.Label(label=f"E{ep_num}", xalign=0)
            ep_tag.get_style_context().add_class("drawer-ep-meta")
            top_meta.pack_start(ep_tag, False, False, 0)

            if is_playing:
                b = Gtk.Label(label="NOW PLAYING")
                b.get_style_context().add_class("badge-playing")
                top_meta.pack_start(b, False, False, 0)
            elif is_up_next:
                b = Gtk.Label(label="UP NEXT")
                b.get_style_context().add_class("badge-upnext")
                top_meta.pack_start(b, False, False, 0)

            if watched:
                w_lbl = Gtk.Label(label="✓")
                w_lbl.get_style_context().add_class("badge-match")
                top_meta.pack_start(w_lbl, False, False, 0)

            if runtime:
                rt_lbl = Gtk.Label(label=f"{int(runtime)}m", xalign=1)
                rt_lbl.get_style_context().add_class("drawer-ep-meta")
                top_meta.pack_end(rt_lbl, False, False, 0)

            vbox.pack_start(top_meta, False, False, 0)

            title_lbl = Gtk.Label(label=ep_name, xalign=0)
            title_lbl.get_style_context().add_class("drawer-ep-title")
            title_lbl.set_ellipsize(Pango.EllipsizeMode.END)
            title_lbl.set_max_width_chars(24)
            vbox.pack_start(title_lbl, False, False, 0)

            if not has_video:
                unavail = Gtk.Label(label="Unavailable", xalign=0)
                unavail.get_style_context().add_class("subtle")
                vbox.pack_start(unavail, False, False, 0)
            elif resume_pos and resume_pos > 15 and not is_playing:
                res_lbl = Gtk.Label(
                    label=f"Resume at {imaging.fmt_time(resume_pos)}", xalign=0
                )
                res_lbl.get_style_context().add_class("subtle")
                vbox.pack_start(res_lbl, False, False, 0)

            hbox.pack_start(vbox, True, True, 0)
            row_btn.add(hbox)

            if has_video:
                row_btn.connect(
                    "clicked",
                    self._on_drawer_episode_clicked,
                    entry,
                    idx,
                    playlist,
                    0.0 if is_playing else float(resume_pos or 0.0),
                )
            self._drawer_ep_box.pack_start(row_btn, False, False, 0)

        self._drawer_ep_box.show_all()

        # Scroll smoothly to currently playing episode when drawer opens
        if active_row_widget is not None:
            def _scroll_to_active():
                try:
                    alloc = active_row_widget.get_allocation()
                    vadj = self._drawer_scroll.get_vadjustment()
                    if alloc.y > 0 and vadj is not None:
                        target = max(0.0, alloc.y - 120.0)
                        vadj.set_value(min(target, max(0.0, vadj.get_upper() - vadj.get_page_size())))
                except Exception:
                    pass
                return False

            GLib.idle_add(_scroll_to_active)

    def _on_drawer_episode_clicked(self, _btn, entry, idx, playlist, resume_at):
        cur_id = self._play_meta.get("id") if self._play_meta else None
        if cur_id is not None and entry.get("content_id") == cur_id:
            # Already playing this episode -> just close drawer
            self._set_episodes_drawer(False)
            return
        self._set_episodes_drawer(False)
        self.play(
            entry["content_type"],
            entry["content_id"],
            entry["title"],
            meta=entry["meta"],
            playlist=list(playlist),
            playlist_index=idx,
            resume_at=resume_at,
        )

    # --- Skip Intro / Skip Outro / Next Episode logic --------------------

    def _detect_chapters(self):
        if not (self.player and self.player.handle):
            self._intro_range = None
            self._outro_range = None
            return
        dur = self.player.get_double("duration", 0.0)
        raw = self.player.get_string("chapter-list", "")
        self._intro_range, self._outro_range = parse_chapters_for_markers(raw, dur)

    def _do_skip_intro(self):
        if not (self.player and self.player.handle and self._has_loaded):
            return False
        if not self._debounce("skip_intro", 0.16):
            return False
        pos = self.player.get_double("time-pos", 0.0)
        dur = self.player.get_double("duration", 0.0)
        skip_secs = int(self._settings.get("skip_intro_secs", 85) or 0)

        if self._intro_range is not None:
            start, end = self._intro_range
            if start - 2.0 <= pos < end - 1.0:
                target = min(end, dur - 10.0) if dur > 20.0 else end
                self._skip_intro_done = True
                self._push_osc_prompt("none")
                self.player.command_async("seek", f"{target:.2f}", "absolute+exact")
                self.player.command_async(
                    "show-text", f"Skipped Intro → {imaging.fmt_time(target)}", "2200"
                )
                return True

        if not self._is_episode() or skip_secs <= 0:
            return False
        if dur > 30.0 and pos >= dur - 20.0:
            return False

        target = pos + float(skip_secs)
        if dur > 30.0:
            target = min(target, max(pos + 5.0, dur - 15.0))
        self._skip_intro_done = True
        self._push_osc_prompt("none")
        self.player.command_async("seek", f"{target:.2f}", "absolute+exact")
        self.player.command_async(
            "show-text",
            f"Skipped Intro (+{skip_secs}s → {imaging.fmt_time(target)})",
            "2200",
        )
        return True

    def _do_skip_outro(self):
        if not (self.player and self.player.handle and self._has_loaded):
            return False
        if not self._debounce("skip_outro", 0.18):
            return False
        pos = self.player.get_double("time-pos", 0.0)
        dur = self.player.get_double("duration", 0.0)

        self._skip_outro_done = True
        self._push_osc_prompt("none")

        # Post-credits scene after an outro chapter? Jump straight to it.
        if self._outro_range is not None and dur > 0 and self._outro_range[1] < dur - 15.0:
            target = self._outro_range[1]
            self.player.command_async("seek", f"{target:.2f}", "absolute+exact")
            self.player.command_async(
                "show-text",
                f"Skipped Outro → Post-Credits ({imaging.fmt_time(target)})",
                "2200",
            )
            return True

        # Otherwise advance to next episode if available (marking current episode watched).
        nxt_item, _nxt_idx, _nxt_pl = self._next_episode_item()
        if nxt_item is not None:
            self._mark_current_finished(dur)
            return self._play_adjacent(1)

        # Finale or movie credits with no next episode: mark watched & finish cleanly.
        self._mark_current_finished(dur)
        if dur > 10.0 and pos < dur - 3.0:
            target = max(pos + 1.0, dur - 1.5)
            self.player.command_async("seek", f"{target:.2f}", "absolute+exact")
            self.player.command_async("show-text", "Skipped Credits", "1800")
            return True
        self.leave()
        return True

    def _mark_current_finished(self, dur):
        if not self._play_meta:
            return
        if dur and dur > 60:
            store.save_progress(self._play_meta, dur, dur)
        store.mark_watched(
            self._play_meta.get("contentType"),
            self._play_meta.get("id"),
            series_slug=self._play_meta.get("seriesSlug"),
            season_number=self._play_meta.get("seasonNumber"),
            episode_number=self._play_meta.get("episodeNumber"),
        )

    def _next_episode_item(self):
        """Return (item, index, playlist) for next playable episode, across seasons too."""
        if self._playlist:
            nxt = self._playlist_index + 1
            while 0 <= nxt < len(self._playlist):
                item = self._playlist[nxt]
                if item.get("has_video", True):
                    return item, nxt, self._playlist
                nxt += 1

        # Cross-season handoff: Season N last episode -> Season N+1 first playable episode
        next_sn = self._next_season_number()
        if next_sn is not None and self._series_slug:
            cached = self._season_cache.get((self._series_slug, next_sn))
            if cached:
                _eps, next_pl = cached
                for idx, item in enumerate(next_pl):
                    if item.get("has_video", True):
                        return item, idx, next_pl
        return None, -1, None

    def _next_episode_label(self, nxt_item):
        if not nxt_item:
            return ""
        meta = nxt_item.get("meta") or {}
        sn = meta.get("seasonNumber")
        ep_num = meta.get("episodeNumber")
        ep_name = meta.get("episodeName")
        if not ep_name:
            raw_title = str(nxt_item.get("title") or meta.get("title") or "Next Episode")
            ep_name = raw_title.split(" · ")[-1] if " · " in raw_title else raw_title
        if sn is not None and ep_num is not None:
            return f"S{sn} E{ep_num} · {ep_name}"
        if ep_num is not None:
            return f"E{ep_num} · {ep_name}"
        return ep_name

    def _has_next_episode(self):
        item, _, _ = self._next_episode_item()
        return item is not None

    def _has_prev_episode(self):
        if not self._playlist:
            return False
        prev = self._playlist_index - 1
        while prev >= 0:
            if self._playlist[prev].get("has_video", True):
                return True
            prev -= 1
        return False

    def _update_prompt_overlays(self):
        if not (self.player and self.player.handle and self._has_loaded):
            self._push_osc_prompt("none")
            return
        pos = self.player.get_double("time-pos", 0.0)
        dur = self.player.get_double("duration", 0.0)
        if dur <= 0:
            return

        # Re-check chapters once duration is known if not yet populated
        if self._intro_range is None and self._outro_range is None:
            raw_ch = self.player.get_string("chapter-list", "")
            if raw_ch and raw_ch != "[]":
                self._intro_range, self._outro_range = parse_chapters_for_markers(raw_ch, dur)

        skip_intro_secs = int(self._settings.get("skip_intro_secs", 85) or 0)
        skip_outro_secs = int(self._settings.get("skip_outro_secs", 90) or 0)

        # Reset skip flags cleanly if user seeks back before intro/outro windows
        if self._skip_intro_done:
            intro_reset_mark = (self._intro_range[0] + 5.0) if self._intro_range else 10.0
            if pos < intro_reset_mark:
                self._skip_intro_done = False

        outro_start = None
        if self._outro_range is not None:
            outro_start = self._outro_range[0]
        elif self._is_episode() and skip_outro_secs > 0 and dur >= 360.0:
            outro_start = max(60.0, dur - float(skip_outro_secs))

        if outro_start is not None and pos < outro_start - 5.0:
            self._skip_outro_done = False
            self._up_next_dismissed = False
        elif outro_start is None and pos < dur - 40.0:
            self._up_next_dismissed = False

        nxt_item, _, _ = self._next_episode_item()
        next_label = self._next_episode_label(nxt_item)

        mode, title, subtitle, primary = compute_prompt_state(
            pos=pos,
            dur=dur,
            is_episode=self._is_episode(),
            skip_intro_secs=skip_intro_secs,
            skip_outro_secs=skip_outro_secs,
            intro_range=self._intro_range,
            outro_range=self._outro_range,
            skip_intro_done=self._skip_intro_done,
            skip_outro_done=self._skip_outro_done,
            up_next_dismissed=self._up_next_dismissed,
            autoplay_next=bool(self._settings.get("autoplay_next", True)),
            next_ep_label=next_label,
        )
        self._push_osc_prompt(mode, title, subtitle, primary)

    # --- MPRIS callbacks -------------------------------------------------

    def _mpris_play_pause(self):
        if self.player and self.player.handle and self._has_loaded:
            self.player.command_async("cycle", "pause")
            self._sync_mpris()

    def _mpris_play(self):
        if self.player and self.player.handle and self._has_loaded:
            self.player.set_flag("pause", False)
            self._sync_mpris(playing=True)

    def _mpris_pause(self):
        if self.player and self.player.handle and self._has_loaded:
            self.player.set_flag("pause", True)
            self._sync_mpris(playing=False)

    def _mpris_seek(self, delta_s):
        if self.player and self.player.handle and self._has_loaded:
            self.player.command_async("seek", f"{float(delta_s):.2f}", "relative")

    def _mpris_raise(self):
        try:
            self.window.present()
        except Exception:
            pass

    def _sync_mpris(self, playing=None):
        if not (self.player and self.player.handle and self._has_loaded):
            return
        if playing is None:
            playing = not self.player.get_flag("pause", False)
        dur = self.player.get_double("duration", 0.0)
        pos = self.player.get_double("time-pos", 0.0)
        self._mpris.update(
            title=self._play_title,
            duration_s=dur,
            playing=playing,
            can_next=self._has_next_episode(),
            can_prev=self._has_prev_episode(),
            position_s=pos,
        )

    # --- public API ------------------------------------------------------

    def play(
        self,
        content_type,
        content_id,
        title,
        meta=None,
        playlist=None,
        playlist_index=-1,
        resume_at=0.0,
    ):
        self._start_play(
            content_type,
            content_id,
            title,
            meta=meta,
            playlist=playlist,
            playlist_index=playlist_index,
            resume_at=resume_at,
            is_recovery=False,
        )

    def _start_play(
        self,
        content_type,
        content_id,
        title,
        meta=None,
        playlist=None,
        playlist_index=-1,
        resume_at=0.0,
        is_recovery=False,
        status_message="Preparing stream…",
    ):
        if not is_recovery:
            self._save_current_progress(sync=True)
        self._teardown_mpv()

        if self._play_cancel:
            self._play_cancel.set()
            self._play_cancel = None

        self._play_gen += 1
        gen = self._play_gen
        cancel = threading.Event()
        self._play_cancel = cancel

        self._settings = store.load_settings()
        self._caption_prefs = store.load_caption_prefs()
        self._syncing_drawer_sw = True
        try:
            self._drawer_autonext_sw.set_active(bool(self._settings.get("autoplay_next", True)))
        finally:
            self._syncing_drawer_sw = False

        self._last_play_args = (
            content_type,
            content_id,
            title,
            meta,
            playlist,
            playlist_index,
            resume_at,
        )
        self._play_meta = dict(meta) if isinstance(meta, dict) else {
            "contentType": content_type,
            "id": content_id,
            "title": title,
        }
        self._play_title = title
        self._playlist = list(playlist) if playlist else []
        self._playlist_index = playlist_index
        self._pending_subs = []
        self._redeemed_subs = []
        self._pending_resume = float(resume_at or 0.0)
        if not is_recovery:
            self._imported_sub_count = 0
            self._imported_sub_paths = []
            self._recovery_count = 0
            self._force_sw_decode = False
        self._last_redeemed = None
        self._loaded_at = 0.0
        self._up_next_dismissed = False
        self._skip_intro_done = False
        self._skip_outro_done = False
        self._intro_range = None
        self._outro_range = None
        self._last_osc_prompt = ("none", "", "", "")
        self._qualities = []
        self._active_quality = 0
        self._renewal_token = None
        self._has_loaded = False

        if not self._is_episode():
            self._series_slug = None
            self._series_seasons = []
            self._set_episodes_drawer(False)
        else:
            self._hydrate_series_context(gen)

        self._show_loading(title, status_message)
        self.window.realize()
        self.video_area.realize()

        def set_status_async(msg):
            def _upd():
                if gen == self._play_gen and not self._has_loaded:
                    self._status_lbl.set_text(msg)
                return False

            GLib.idle_add(_upd)

        def prepare():
            return api.resolve_stream(
                self.client,
                content_type,
                content_id,
                lambda action, site_key=None: _mint_with_cancel(
                    action, site_key=site_key, cancel=cancel
                ),
                on_status=set_status_async,
                cancel=cancel,
            )

        def ok(redeemed):
            if gen != self._play_gen:
                return
            try:
                self._start_playback(redeemed, title, gen)
            except Exception as exc:
                self._teardown_mpv()
                self._show_error(f"Could not start playback: {exc}")

        def err(message):
            if gen != self._play_gen:
                return
            self._show_error(f"Playback failed: {message}")

        self.run_bg(prepare, ok, err)

    def leave(self):
        self._save_current_progress(sync=True)
        store.flush_progress(1.5)
        self._play_gen += 1
        self._drawer_gen += 1
        if self._play_cancel:
            self._play_cancel.set()
            self._play_cancel = None
        self._set_episodes_drawer(False)
        self._teardown_mpv()
        self._hide_overlay()
        if self.fullscreen:
            self.window.unfullscreen()
        if callable(self.on_leave):
            self.on_leave()

    def stop(self):
        """Clean teardown (safe to call on window destroy)."""
        self._save_current_progress(sync=True)
        store.flush_progress(1.5)
        self._play_gen += 1
        self._drawer_gen += 1
        if self._play_cancel:
            self._play_cancel.set()
            self._play_cancel = None
        self._set_episodes_drawer(False)
        self._teardown_mpv()

    def sync_fullscreen(self, is_fs):
        self.fullscreen = bool(is_fs)
        if self.player and self.player.handle:
            self.player.set_flag("fullscreen", self.fullscreen)

    def _bookmark_current_scene(self):
        if not (self.player and self.player.handle and self._has_loaded):
            return False
        if not self._debounce("bookmark", 0.20):
            return False
        pos = self.player.get_double("time-pos", 0.0)
        if pos >= 1.0 and self._play_meta:
            store.add_scene_bookmark(self._play_meta, pos)
            self.player.command_async(
                "show-text",
                f"★ Bookmarked moment at {imaging.fmt_time(pos)}",
                "2500",
            )
        elif self._play_meta:
            self.player.command_async(
                "show-text",
                "Play a moment further to bookmark",
                "2000",
            )
        return True

    def handle_key(self, keyval):
        if keyval == Gdk.KEY_Escape:
            if self._drawer_open:
                self._set_episodes_drawer(False)
                return True
            if self.fullscreen:
                if callable(self.on_toggle_fullscreen):
                    self.on_toggle_fullscreen()
            else:
                self.leave()
            return True
        if keyval in (Gdk.KEY_f, Gdk.KEY_F):
            if self._debounce("fullscreen", 0.14) and callable(self.on_toggle_fullscreen):
                self.on_toggle_fullscreen()
            return True
        if keyval == Gdk.KEY_BackSpace:
            self.leave()
            return True
        if keyval in (Gdk.KEY_e, Gdk.KEY_E):
            return self._toggle_episodes_drawer()
        if keyval in (Gdk.KEY_a, Gdk.KEY_A):
            return self._toggle_auto_next()

        if not (self.player and self.player.handle and self._has_loaded):
            return False

        if keyval == Gdk.KEY_space:
            self.player.command_async("cycle", "pause")
            self._sync_mpris()
            return True
        if keyval == Gdk.KEY_Right:
            self.player.command_async("seek", "10")
            self.player.command_async("show-text", "+10s", "900")
            return True
        if keyval == Gdk.KEY_Left:
            self.player.command_async("seek", "-10")
            self.player.command_async("show-text", "-10s", "900")
            return True
        if keyval == Gdk.KEY_Up:
            vol = min(100.0, self.player.get_double("volume", 100.0) + 5.0)
            self.player.set_double("volume", vol)
            self.player.command_async("show-text", f"Volume {int(round(vol))}%", "900")
            return True
        if keyval == Gdk.KEY_Down:
            vol = max(0.0, self.player.get_double("volume", 100.0) - 5.0)
            self.player.set_double("volume", vol)
            self.player.command_async("show-text", f"Volume {int(round(vol))}%", "900")
            return True
        if keyval in (Gdk.KEY_m, Gdk.KEY_M):
            self.player.command_async("cycle", "mute")
            return True
        if keyval in (Gdk.KEY_s, Gdk.KEY_S):
            return self._do_skip_intro()
        if keyval in (Gdk.KEY_n, Gdk.KEY_N):
            return self._do_skip_outro()
        if keyval in (Gdk.KEY_b, Gdk.KEY_B):
            return self._bookmark_current_scene()
        return False

    # --- playback internals ----------------------------------------------

    def _on_retry(self, _btn):
        if not self._last_play_args:
            return
        self.play(*self._last_play_args)

    def _build_script_opts(self):
        has_next = self._has_next_episode()
        has_prev = self._has_prev_episode()
        has_ep = self._is_episode()
        auto_next = bool(self._settings.get("autoplay_next", True))
        c = self._caption_prefs
        opts = [
            "idlix_osc-mode=title",
            "idlix_osc-cast_allowed=no",
            "idlix_osc-pip_allowed=no",
            "idlix_osc-follower=no",
            "idlix_osc-subscriber_speeds=yes",
            f"idlix_osc-quality={self._active_quality}",
            f"idlix_osc-has_next={'yes' if has_next else 'no'}",
            f"idlix_osc-has_previous={'yes' if has_prev else 'no'}",
            f"idlix_osc-has_episodes={'yes' if has_ep else 'no'}",
            f"idlix_osc-auto_next={'yes' if auto_next else 'no'}",
            f"idlix_osc-caption_font={c.get('font', 'sans-serif')}",
            f"idlix_osc-caption_text={c.get('text', '#FFFFFF')}",
            f"idlix_osc-caption_scale={c.get('scale', 100)}",
            f"idlix_osc-caption_color={c.get('color', '#000000')}",
            f"idlix_osc-caption_opacity={c.get('opacity', 55)}",
            f"idlix_osc-caption_position={c.get('position', 0)}",
            f"idlix_osc-caption_latency={c.get('latency', 0)}",
        ]
        return ",".join(opts)

    def _on_feeder_qualities(self, gen, heights, active_height=0):
        def _upd():
            if gen != self._play_gen:
                return False
            self._qualities = list(heights or [])
            if active_height and active_height > 0:
                self._active_quality = int(active_height)
            elif self._qualities and self._active_quality <= 0:
                self._active_quality = self._qualities[-1]
            if self.player and self.player.handle and self._qualities:
                q_str = ",".join(str(q) for q in self._qualities)
                self.player.command_async(
                    "script-message",
                    "idlix-osc-quality",
                    str(self._active_quality or self._qualities[-1]),
                    q_str,
                )
            return False

        GLib.idle_add(_upd)

    def _start_playback(self, redeemed, title, gen):
        self._last_redeemed = redeemed
        self.window.realize()
        self.video_area.show()
        self.video_area.realize()
        gdk_win = self.video_area.get_window()
        if gdk_win is None:
            self._show_error("Video surface unavailable.")
            return

        xid = gdk_win.get_xid() if hasattr(gdk_win, "get_xid") else None
        settings = self._settings
        max_quality = int(settings.get("max_quality", 720) or 0)

        self.feeder = Feeder(
            redeemed["url"],
            on_qualities=lambda qs, act=0: self._on_feeder_qualities(gen, qs, act),
            preferred_quality=max_quality,
            on_auth_expired=lambda code: self._on_feeder_auth_expired(gen, code),
        )
        self.feeder.start()
        self._redeemed_subs = list(redeemed.get("subtitles") or [])
        self._pending_subs = list(self._redeemed_subs)
        claim_data = redeemed.get("_claim") or {}
        self._renewal_token = (
            claim_data.get("renewalToken")
            or redeemed.get("renewalToken")
            or None
        )

        os.makedirs(store.CACHE_DIR, exist_ok=True)
        mpv_log = os.path.join(store.CACHE_DIR, "mpv.log")

        hwdec_val = "no" if self._force_sw_decode else _resolve_hwdec_setting(
            settings.get("hwdec", "auto")
        )

        self.player = Mpv()
        options = [
            ("osc", "no"),
            ("vo", "gpu"),
            ("ao", "pulse,pipewire,alsa"),
            ("hwdec", hwdec_val),
            ("alang", str(settings.get("audio_lang") or "en")),
            (
                "demuxer-lavf-o",
                "extension_picky=0,allowed_extensions=ALL,max_reload=20,http_persistent=1,http_multiple=1",
            ),
            ("stream-lavf-o", "reconnect=1,reconnect_streamed=1,reconnect_delay_max=5"),
            ("demuxer-lavf-analyzeduration", "10"),
            ("msg-level", "all=warn"),
            ("log-file", mpv_log),
            ("keep-open", "no"),
            ("stop-screensaver", "yes"),
            ("keepaspect-window", "yes"),
            ("hidpi-window-scale", "yes"),
            ("cursor-autohide", "1500"),
            ("input-vo-keyboard", "yes"),
            ("force-media-title", title),
            ("osd-font", "Plus Jakarta Sans"),
            ("sub-font", "Plus Jakarta Sans"),
            ("sub-font-size", "46"),
            ("sub-border-size", "2.5"),
            ("sub-ass-override", str(settings.get("sub_ass_override") or "strip")),
            ("volume-max", "100"),
            ("hls-bitrate", "max"),
            ("network-timeout", "35"),
            ("cache", "yes"),
            ("cache-secs", "45"),
            ("demuxer-max-bytes", "64MiB"),
            ("demuxer-max-back-bytes", "16MiB"),
            ("demuxer-readahead-secs", "30"),
        ]
        if settings.get("volume_boost"):
            options.append(("volume-gain", "6.0206"))
        if xid is not None:
            options.insert(0, ("wid", str(xid)))
            options.append(("gpu-api", "opengl"))
            options.append(("gpu-context", "x11egl"))
        else:
            options.append(("gpu-context", "auto"))
        for name, value in options:
            self.player.set_option(name, value)
        if os.path.isdir(imaging.FONT_DIR):
            self.player.set_option("osd-fonts-dir", imaging.FONT_DIR)
            self.player.set_option("sub-fonts-dir", imaging.FONT_DIR)
        if os.path.exists(OSC_SCRIPT):
            self.player.set_option("scripts", OSC_SCRIPT)
            self.player.set_option("script-opts", self._build_script_opts())

        try:
            self.player.initialize()
        except Exception as e:
            self._teardown_mpv()
            self._show_error(f"Could not initialize video player: {e}")
            return

        if xid is not None:
            self.player.set_flag("fullscreen", self.fullscreen)
            self._status_lbl.set_text("Buffering stream…")
        else:
            self._status_lbl.set_text("Playing in external mpv window (Wayland)…")
        self.player.command_async("loadfile", self.feeder.url)
        self.video_area.grab_focus()

        if callable(self.on_playback_active):
            self.on_playback_active(True)
        self._mpris.start()
        self._mpris.update(
            title=title,
            duration_s=0.0,
            playing=True,
            can_next=self._has_next_episode(),
            can_prev=self._has_prev_episode(),
        )

        self.event_id = GLib.timeout_add(80, self._poll_mpv_events)
        self.save_id = GLib.timeout_add(5000, self._periodic_save)
        if self._renewal_token:
            self._claim_refresh_id = GLib.timeout_add(
                CLAIM_REFRESH_INTERVAL_MS, self._periodic_claim_refresh
            )

    def _attach_pending_subtitles(self):
        if not self.player or not self.player.handle or not self._pending_subs:
            return
        subs = self._pending_subs
        self._pending_subs = []
        pref_lang = (
            self._settings.get("sub_lang")
            or self._caption_prefs.get("language")
            or "id"
        ).lower()
        enabled = bool(
            self._settings.get("sub_enabled", True)
            and self._caption_prefs.get("enabled", True)
        )

        selected_idx = -1
        if enabled:
            id_candidates = ["id", "in", "ind", "indonesian", "bahasa"]
            pref_candidates = [pref_lang] + (
                id_candidates if pref_lang in id_candidates else []
            )
            for candidate_langs in (
                pref_candidates,
                id_candidates,
                ["en", "eng", "english"],
            ):
                for i, sub in enumerate(subs):
                    lang = str(sub.get("lang") or sub.get("language") or "").lower()
                    lbl = str(sub.get("label") or "").lower()
                    if any(lang == c or c in lbl for c in candidate_langs):
                        selected_idx = i
                        break
                if selected_idx >= 0:
                    break
            if selected_idx < 0:
                selected_idx = 0

        for i, sub in enumerate(subs):
            raw_path = sub.get("path") or sub.get("url")
            if not raw_path:
                continue
            sub_url = raw_path
            if self.feeder and raw_path.startswith(("http://", "https://")):
                sub_url = self.feeder.proxy_url(raw_path, inject_token=False)
            flag = "select" if i == selected_idx else "auto"
            label = sub.get("label") or sub.get("lang") or f"Subtitle {i + 1}"
            lang = sub.get("lang") or sub.get("language") or ""
            if lang:
                self.player.command_async("sub-add", sub_url, flag, label, lang)
            else:
                self.player.command_async("sub-add", sub_url, flag, label)

    def _reattach_imported_subtitles(self):
        if not self.player or not self.player.handle or not self._imported_sub_paths:
            return
        for filename, label in self._imported_sub_paths:
            if os.path.exists(filename):
                self.player.command_async("sub-add", filename, "auto", label)

    def _on_feeder_auth_expired(self, gen, status_code):
        def _recover():
            if gen != self._play_gen or not self._last_play_args:
                return False
            if self._recovery_count >= MAX_AUTO_RECOVERIES:
                return False
            pos = self.player.get_double("time-pos", 0.0) if (self.player and self.player.handle) else 0.0
            self._recovery_count += 1
            args = list(self._last_play_args)
            if pos > 1.0:
                args[6] = pos
            self._start_play(
                *args,
                is_recovery=True,
                status_message=f"Refreshing stream session (HTTP {status_code})…",
            )
            return False

        GLib.idle_add(_recover)

    def _try_auto_recover(self, pos, status_message, force_sw=False):
        if not self._last_play_args:
            return False
        if self._recovery_count >= MAX_AUTO_RECOVERIES:
            return False
        self._recovery_count += 1
        if force_sw:
            self._force_sw_decode = True
        args = list(self._last_play_args)
        if pos and pos > 1.0:
            args[6] = float(pos)
        self._start_play(
            *args,
            is_recovery=True,
            status_message=status_message,
        )
        return True

    def _poll_mpv_events(self):
        if self.player is None or self.player.handle is None:
            return False
        # Reset recovery budget after 45s of uninterrupted playback
        if self._has_loaded and self._recovery_count > 0 and self._loaded_at > 0:
            if (time.monotonic() - self._loaded_at) >= 45.0:
                self._recovery_count = 0
        for eid, payload in self.player.poll_events():
            if eid == MPV_EVENT_FILE_LOADED:
                self._has_loaded = True
                self._loaded_at = time.monotonic()
                self._hide_overlay()
                self._detect_chapters()
                if self._play_meta:
                    store.record_watched(self._play_meta)
                ass_override = str(self._settings.get("sub_ass_override") or "strip")
                self.player.set_string("sub-ass-override", ass_override)
                if self._qualities:
                    q_str = ",".join(str(q) for q in self._qualities)
                    self.player.command_async(
                        "script-message",
                        "idlix-osc-quality",
                        str(self._active_quality or self._qualities[-1]),
                        q_str,
                    )
                self._sync_osc_episode_state()
                self._sync_osc_autonext()
                self._attach_pending_subtitles()
                self._reattach_imported_subtitles()
                if self._pending_resume > 1.0:
                    target = self._pending_resume
                    self._pending_resume = 0.0
                    self.player.command_async("seek", str(target), "absolute")
                    self.player.command_async(
                        "show-text",
                        f"Resumed from {imaging.fmt_time(target)}",
                        "2500",
                    )
                self._sync_mpris()
            elif eid == MPV_EVENT_END_FILE and payload:
                reason = payload.get("reason")
                if reason == MPV_END_FILE_REASON_ERROR:
                    pos = self.player.get_double("time-pos", 0.0) if self.player else 0.0
                    if self._last_play_args and pos > 1.0:
                        args = list(self._last_play_args)
                        args[6] = pos
                        self._last_play_args = tuple(args)
                    msg = payload.get("error_string") or "Stream error"
                    self.event_id = None
                    # Mid-playback transient drop/error -> auto-recover at current pos
                    if pos > 2.0 and self._try_auto_recover(
                        pos, "Stream interrupted — reconnecting…"
                    ):
                        return False
                    # Startup failure -> retry once locally with software decoding (no re-verification)
                    if pos <= 2.0 and not self._force_sw_decode and self._last_redeemed:
                        redeemed = self._last_redeemed
                        gen = self._play_gen
                        self._force_sw_decode = True
                        self._teardown_mpv()
                        self._show_loading(
                            self._play_title,
                            "Retrying playback with software decoding…",
                        )
                        try:
                            self._start_playback(redeemed, self._play_title, gen)
                            return False
                        except Exception as exc:
                            self._teardown_mpv()
                            self._show_error(f"Could not start playback: {exc}")
                            return False
                    self._teardown_mpv()
                    self._show_error(f"Stream ended with error: {msg}")
                    return False
                elif reason == MPV_END_FILE_REASON_EOF:
                    pos = self.player.get_double("time-pos", 0.0) if self.player else 0.0
                    dur = self.player.get_double("duration", 0.0) if self.player else 0.0
                    self.event_id = None
                    if dur > 120 and pos < dur - 35 and self._try_auto_recover(
                        max(0.0, pos), "Reconnecting stream…"
                    ):
                        return False
                    self._save_current_progress(sync=True)
                    self._mark_current_finished(dur)
                    if self._settings.get("autoplay_next", True) and self._play_adjacent(1):
                        return False
                    self.leave()
                    return False
            elif eid == MPV_EVENT_SHUTDOWN:
                self.event_id = None
                self._teardown_mpv()
                self._show_error("Video player stopped unexpectedly.")
                return False
            elif eid == MPV_EVENT_CLIENT_MESSAGE and payload:
                self._handle_osc_message(payload)
        self._update_prompt_overlays()
        return True

    def _handle_osc_message(self, args):
        if not args:
            return
        cmd = args[0]
        if cmd == "idlix-back":
            self.leave()
        elif cmd == "idlix-fullscreen":
            if self._debounce("fullscreen", 0.14) and callable(self.on_toggle_fullscreen):
                self.on_toggle_fullscreen()
        elif cmd == "idlix-escape":
            if self._drawer_open:
                self._set_episodes_drawer(False)
            elif self.fullscreen:
                if callable(self.on_toggle_fullscreen):
                    self.on_toggle_fullscreen()
            else:
                self.leave()
        elif cmd == "idlix-episodes":
            self._toggle_episodes_drawer()
        elif cmd == "idlix-skip-intro":
            self._do_skip_intro()
        elif cmd == "idlix-skip-outro":
            self._do_skip_outro()
        elif cmd == "idlix-autonext-toggle":
            self._toggle_auto_next()
        elif cmd == "idlix-dismiss-upnext":
            self._up_next_dismissed = True
            self._push_osc_prompt("none")
        elif cmd == "idlix-bookmark-scene":
            self._bookmark_current_scene()
        elif cmd == "idlix-next":
            self._play_adjacent(1)
        elif cmd == "idlix-previous":
            self._play_adjacent(-1)
        elif cmd == "idlix-quality" and len(args) >= 2:
            self._switch_quality(args[1])
        elif cmd == "idlix-import-subtitle":
            self._import_subtitle_dialog()
        elif cmd == "idlix-caption" and len(args) >= 2:
            field = args[1]
            value = args[2] if len(args) >= 3 else ""
            self._caption_prefs = store.update_caption_pref(field, value)
            if field == "reset" and self.player and self.player.handle:
                c = self._caption_prefs
                self.player.command_async(
                    "script-message",
                    "idlix-remote-captions",
                    str(c["scale"]),
                    c["color"],
                    str(c["opacity"]),
                    str(c["position"]),
                    str(c["latency"]),
                    c["font"],
                    c["text"],
                )

    def _play_adjacent(self, step):
        if step > 0:
            item, idx, pl = self._next_episode_item()
            if item is not None:
                self.play(
                    item["content_type"],
                    item["content_id"],
                    item["title"],
                    meta=item["meta"],
                    playlist=list(pl) if pl else None,
                    playlist_index=idx,
                )
                return True
            return False

        if not self._playlist:
            return False
        nxt = self._playlist_index + step
        while 0 <= nxt < len(self._playlist):
            item = self._playlist[nxt]
            if item.get("has_video", True):
                self.play(
                    item["content_type"],
                    item["content_id"],
                    item["title"],
                    meta=item["meta"],
                    playlist=list(self._playlist),
                    playlist_index=nxt,
                )
                return True
            nxt += step
        return False

    def _switch_quality(self, height_str):
        if not (self.player and self.player.handle and self.feeder):
            return
        try:
            height = max(0, int(height_str))
        except Exception:
            return
        if height == self._active_quality:
            return
        self._active_quality = height
        self.feeder.set_quality(height)
        pos = self.player.get_double("time-pos", 0.0)
        if pos > 1.0:
            self._pending_resume = pos
        self._pending_subs = list(self._redeemed_subs)
        self.player.command_async("loadfile", self.feeder.url, "replace")
        q_str = ",".join(str(q) for q in self._qualities)
        self.player.command_async(
            "script-message", "idlix-osc-quality", str(height), q_str
        )
        label = f"{height}p" if height > 0 else "Auto"
        self.player.command_async("show-text", f"Quality: {label}", "2000")

    def _periodic_claim_refresh(self):
        token = self._renewal_token
        if not token or self.player is None or self.player.handle is None:
            return False
        gen = self._play_gen

        def ok(res):
            if gen == self._play_gen and isinstance(res, dict):
                new_tok = res.get("renewalToken")
                if new_tok:
                    self._renewal_token = new_tok

        def err(_msg):
            # Best-effort renewal; never interrupt active playback.
            pass

        self.run_bg(lambda: self.client.refresh_claim(token), ok, err)
        return True

    def _import_subtitle_dialog(self):
        if not self.player or not self.player.handle:
            return
        if self._imported_sub_count >= MAX_IMPORTED_SUBTITLES:
            self.player.command_async(
                "show-text",
                f"Subtitle limit reached (max {MAX_IMPORTED_SUBTITLES} files)",
                "3000",
            )
            return
        dialog = Gtk.FileChooserDialog(
            title="Import Subtitle",
            parent=self.window,
            action=Gtk.FileChooserAction.OPEN,
        )
        dialog.add_buttons(
            Gtk.STOCK_CANCEL,
            Gtk.ResponseType.CANCEL,
            Gtk.STOCK_OPEN,
            Gtk.ResponseType.OK,
        )
        flt = Gtk.FileFilter()
        flt.set_name("Subtitle files (*.srt, *.vtt, *.ass, *.ssa, *.sub)")
        for pat in ("*.srt", "*.vtt", "*.ass", "*.ssa", "*.sub"):
            flt.add_pattern(pat)
        dialog.add_filter(flt)
        resp = dialog.run()
        filename = dialog.get_filename()
        dialog.destroy()
        if (
            resp == Gtk.ResponseType.OK
            and filename
            and self.player
            and self.player.handle
        ):
            try:
                size = os.path.getsize(filename)
                if size <= 0:
                    self.player.command_async("show-text", "Invalid subtitle file (empty)", "3000")
                    return
                if size > MAX_SUBTITLE_BYTES:
                    self.player.command_async("show-text", "Subtitle file too large (max 2 MB)", "3000")
                    return
                with open(filename, "rb") as f:
                    sample = f.read(4096)
                if not sample or b"\x00" in sample[:512]:
                    self.player.command_async("show-text", "Invalid subtitle file", "3000")
                    return
            except OSError:
                self.player.command_async("show-text", "Could not read subtitle file", "3000")
                return
            label = os.path.basename(filename)
            self._imported_sub_count += 1
            self._imported_sub_paths.append((filename, label))
            self.player.command_async("sub-add", filename, "select", label)
            self.player.command_async("show-text", f"Loaded subtitle: {label}", "2500")

    def _save_current_progress(self, sync=False):
        if (
            self.player
            and self.player.handle
            and self._has_loaded
            and self._play_meta
        ):
            pos = self.player.get_double("time-pos", 0.0)
            dur = self.player.get_double("duration", 0.0)
            if dur > 60 and pos > 0:
                if sync:
                    store.save_progress(self._play_meta, pos, dur)
                else:
                    store.save_progress_async(self._play_meta, pos, dur)

    def _periodic_save(self):
        if self.player is None or self.player.handle is None:
            return False
        self._save_current_progress(sync=False)
        self._sync_mpris()
        return True

    def _teardown_mpv(self):
        if self.event_id:
            GLib.source_remove(self.event_id)
            self.event_id = None
        if self.save_id:
            GLib.source_remove(self.save_id)
            self.save_id = None
        if self._claim_refresh_id:
            GLib.source_remove(self._claim_refresh_id)
            self._claim_refresh_id = None
        self._renewal_token = None
        if callable(self.on_playback_active):
            try:
                self.on_playback_active(False)
            except Exception:
                pass
        self._mpris.stop()
        self._last_osc_prompt = ("none", "", "", "")
        # Stop feeder FIRST so any in-flight local HTTP read unblocks immediately.
        if self.feeder:
            self.feeder.stop()
            self.feeder = None
        if self.player:
            self.player.terminate()
            self.player = None
        self._has_loaded = False
