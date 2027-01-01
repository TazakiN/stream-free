"""IDLIX for Linux: Netflix-inspired desktop client with libmpv playback."""

import locale
import os
import sys
import threading
from urllib.parse import parse_qs, unquote, urlparse

if os.environ.get("DISPLAY"):
    os.environ.setdefault("GDK_BACKEND", "x11")

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import Gdk, GdkPixbuf, Gio, GLib, Gtk

from . import api, imaging, store, theme
from .browse_view import BrowseView
from .detail_view import DetailView
from .player_view import PlayerView
from .settings_dialog import show_settings_dialog, show_shortcuts_dialog


def run_bg(fn, done, error, cancelled=None):
    def work():
        try:
            result = fn()
        except api.CancelledError:
            if cancelled:
                GLib.idle_add(cancelled)
        except api.ApiError as e:
            msg = f"{e.message} (HTTP {e.status})" if e.status else e.message
            GLib.idle_add(error, msg)
        except Exception as e:
            GLib.idle_add(error, str(e))
        else:
            GLib.idle_add(done, result)

    threading.Thread(target=work, daemon=True).start()


def _load_app_icon_list():
    """Load multi-resolution pixbufs for crisp taskbar/dock/Alt-Tab icons."""
    icon_path = os.path.join(imaging.APP_DIR, "assets", "idlix.png")
    if not os.path.exists(icon_path):
        return []
    try:
        base = GdkPixbuf.Pixbuf.new_from_file(icon_path)
    except Exception:
        return []
    icons = []
    for sz in (16, 24, 32, 48, 64, 128, 256):
        try:
            icons.append(
                base.scale_simple(sz, sz, GdkPixbuf.InterpType.BILINEAR)
            )
        except Exception:
            pass
    return icons or [base]


def _parse_idlix_uri(uri):
    """Parse idlix://movie/<slug>, idlix://series/<slug>, or idlix://search/<query>."""
    if not uri or not isinstance(uri, str):
        return None
    parsed = urlparse(uri.strip())
    if parsed.scheme.lower() != "idlix":
        return None
    action = (parsed.netloc or "").strip().lower()
    raw_path = unquote(parsed.path or "").strip("/")
    if not action and raw_path:
        parts = raw_path.split("/", 1)
        action = parts[0].strip().lower()
        raw_path = parts[1].strip("/") if len(parts) > 1 else ""
    if action in ("movie", "series") and raw_path:
        return (action, raw_path)
    if action == "search":
        query = raw_path
        if not query and parsed.query:
            qs = parse_qs(parsed.query)
            vals = qs.get("q") or qs.get("query") or []
            if vals:
                query = unquote(vals[0]).strip()
        if query:
            return ("search", query)
    return None


class App:
    MAX_NAV_STACK = 40

    def __init__(self, application=None):
        self.application = application
        self.client = api.GuestClient()
        self.fullscreen = False
        self._prev_page = "browse"
        self._nav_stack = [("browse", None)]
        self._inhibit_cookie = 0

        self._win_save_timer_id = None
        self._win_width = 0
        self._win_height = 0
        self._win_maximized = False

        GLib.set_prgname("idlix")
        GLib.set_application_name("IDLIX")

        icons = _load_app_icon_list()
        if icons:
            Gtk.Window.set_default_icon_list(icons)

        if application is not None:
            self.window = Gtk.ApplicationWindow(application=application, title="IDLIX")
        else:
            self.window = Gtk.Window(title="IDLIX")
        try:
            self.window.set_wmclass("idlix", "idlix")
        except Exception:
            pass
        if icons:
            self.window.set_icon_list(icons)
        self.window.set_icon_name("idlix")
        self.window.connect("destroy", self.on_destroy)
        self.window.connect("key-press-event", self.on_key)
        self.window.connect("window-state-event", self.on_window_state)
        self.window.connect("configure-event", self.on_configure)
        self.window.connect("button-press-event", self.on_button_press)

        display = Gdk.Display.get_default()
        monitor = display.get_primary_monitor() or display.get_monitor(0)
        geo = monitor.get_geometry()
        default_w = min(1360, int(geo.width * 0.92))
        default_h = min(860, int(geo.height * 0.90))

        settings = store.load_settings() or {}
        try:
            saved_w = int(settings.get("window_width") or 0)
        except Exception:
            saved_w = 0
        try:
            saved_h = int(settings.get("window_height") or 0)
        except Exception:
            saved_h = 0

        width = max(760, min(int(geo.width), saved_w)) if saved_w >= 760 else default_w
        height = max(480, min(int(geo.height), saved_h)) if saved_h >= 480 else default_h
        self._win_width = width
        self._win_height = height
        self._win_maximized = bool(settings.get("window_maximized"))

        self.window.set_default_size(width, height)
        self.window.set_size_request(760, 480)
        if self._win_maximized:
            self.window.maximize()

        self.stack = Gtk.Stack()
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_transition_duration(200)
        self.window.add(self.stack)

        self.browse_view = BrowseView(
            client=self.client,
            on_open_movie=self.open_movie,
            on_open_series=self.open_series,
            on_play=self.play,
            run_bg=run_bg,
            on_open_settings=self.open_settings,
            on_open_shortcuts=self.open_shortcuts,
        )
        self.detail_view = DetailView(
            client=self.client,
            on_back=self.go_back,
            on_play=self.play,
            on_open_movie=self.open_movie,
            on_open_series=self.open_series,
            run_bg=run_bg,
            on_open_collection=self.open_collection,
        )
        self.player_view = PlayerView(
            window=self.window,
            client=self.client,
            on_leave=self.on_player_left,
            on_toggle_fullscreen=self.toggle_fullscreen,
            run_bg=run_bg,
            on_playback_active=self._on_playback_active,
        )

        self.stack.add_named(self.browse_view.widget, "browse")
        self.stack.add_named(self.detail_view.widget, "detail")
        self.stack.add_named(self.player_view.widget, "player")
        self.stack.set_visible_child_name("browse")
        self.browse_view.load_home()

    # --- dialogs ---------------------------------------------------------

    def open_settings(self):
        show_settings_dialog(
            self.window,
            on_settings_changed=self._on_settings_changed,
        )

    def _on_settings_changed(self, *_args):
        self.player_view.refresh_settings()
        page = self.stack.get_visible_child_name()
        if page == "browse":
            self.browse_view.refresh_home_rows()
        elif page == "detail":
            self.detail_view.refresh_current()

    def open_shortcuts(self):
        show_shortcuts_dialog(self.window)

    # --- navigation & back-stack -----------------------------------------

    def _push_nav(self, route, arg=None):
        entry = (route, arg)
        if self._nav_stack and self._nav_stack[-1] == entry:
            return
        self._nav_stack.append(entry)
        if len(self._nav_stack) > self.MAX_NAV_STACK:
            del self._nav_stack[:-self.MAX_NAV_STACK]

    def open_movie(self, slug, _push=True):
        if _push:
            self._push_nav("movie", slug)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_visible_child_name("detail")
        self.detail_view.open_movie(slug)

    def open_series(self, slug, _push=True):
        if _push:
            self._push_nav("series", slug)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_visible_child_name("detail")
        self.detail_view.open_series(slug)

    def open_collection(self, slug, _push=True):
        if _push:
            self._push_nav("collection", slug)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_visible_child_name("browse")
        self.browse_view.open_collection(slug)

    def search_for(self, query):
        self._push_nav("browse", None)
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        self.stack.set_visible_child_name("browse")
        self.browse_view.search_for(query)

    def go_browse(self):
        self.go_back()

    def go_back(self):
        if len(self._nav_stack) > 1:
            self._nav_stack.pop()
        route, arg = self._nav_stack[-1] if self._nav_stack else ("browse", None)
        if route == "movie" and arg:
            self.open_movie(arg, _push=False)
        elif route == "series" and arg:
            self.open_series(arg, _push=False)
        elif route == "collection" and arg:
            self.open_collection(arg, _push=False)
        else:
            self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
            self.stack.set_visible_child_name("browse")
            if self.browse_view.is_in_collection():
                self.browse_view.close_collection()
            else:
                self.browse_view.refresh_home_rows()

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
        current = self.stack.get_visible_child_name()
        if current in ("browse", "detail"):
            self._prev_page = current
        self.stack.set_transition_type(Gtk.StackTransitionType.NONE)
        self.stack.set_visible_child_name("player")
        self.player_view.play(
            content_type,
            content_id,
            title,
            meta=meta,
            playlist=playlist,
            playlist_index=playlist_index,
            resume_at=resume_at,
        )

    def on_player_left(self):
        self._on_playback_active(False)
        target = self._prev_page or "browse"
        self.stack.set_transition_type(Gtk.StackTransitionType.NONE)
        self.stack.set_visible_child_name(target)
        if target == "detail":
            self.detail_view.refresh_current()
        else:
            self.browse_view.refresh_home_rows()

    # --- idle inhibit ----------------------------------------------------

    def _on_playback_active(self, active):
        if self.application is None:
            return
        if active:
            if not self._inhibit_cookie:
                try:
                    self._inhibit_cookie = self.application.inhibit(
                        self.window,
                        Gtk.ApplicationInhibitFlags.IDLE,
                        "Playing video",
                    )
                except Exception:
                    self._inhibit_cookie = 0
        else:
            if self._inhibit_cookie:
                try:
                    self.application.uninhibit(self._inhibit_cookie)
                except Exception:
                    pass
                self._inhibit_cookie = 0

    # --- window geometry persistence ------------------------------------

    def _schedule_save_geometry(self):
        if self._win_save_timer_id:
            GLib.source_remove(self._win_save_timer_id)
        self._win_save_timer_id = GLib.timeout_add(450, self._flush_geometry)

    def _flush_geometry(self):
        self._win_save_timer_id = None
        try:
            if self._win_width >= 760:
                store.update_setting("window_width", int(self._win_width))
            if self._win_height >= 480:
                store.update_setting("window_height", int(self._win_height))
            store.update_setting("window_maximized", bool(self._win_maximized))
        except Exception:
            pass
        return False

    def on_configure(self, _w, event):
        if not self._win_maximized and not self.fullscreen:
            w = int(getattr(event, "width", 0) or 0)
            h = int(getattr(event, "height", 0) or 0)
            if w >= 760 and h >= 480 and (w != self._win_width or h != self._win_height):
                self._win_width = w
                self._win_height = h
                self._schedule_save_geometry()
        return False

    # --- window & keyboard events ---------------------------------------

    def on_destroy(self, _w):
        if self._win_save_timer_id:
            GLib.source_remove(self._win_save_timer_id)
            self._win_save_timer_id = None
        self._flush_geometry()
        self._on_playback_active(False)
        self.player_view.stop()
        imaging.shutdown_executor()
        if self.application is None:
            Gtk.main_quit()

    def on_window_state(self, _w, event):
        is_fs = bool(event.new_window_state & Gdk.WindowState.FULLSCREEN)
        is_max = bool(event.new_window_state & Gdk.WindowState.MAXIMIZED)
        self.fullscreen = is_fs
        if is_max != self._win_maximized:
            self._win_maximized = is_max
            self._schedule_save_geometry()
        self.player_view.sync_fullscreen(is_fs)
        return False

    def toggle_fullscreen(self):
        if self.fullscreen:
            self.window.unfullscreen()
        else:
            self.window.fullscreen()

    def on_button_press(self, _w, event):
        # Mouse side Back button (button 8).
        if getattr(event, "button", 0) == 8:
            page = self.stack.get_visible_child_name()
            if page != "player":
                if page == "detail" or self.browse_view.is_in_collection():
                    self.go_back()
                    return True
        return False

    def _refresh_current_view(self):
        page = self.stack.get_visible_child_name()
        if page == "detail":
            self.detail_view.refresh_current()
        elif page == "browse":
            self.browse_view.refresh_current()

    def on_key(self, _w, event):
        key = event.keyval
        ctrl = bool(event.state & Gdk.ModifierType.CONTROL_MASK)
        alt = bool(event.state & Gdk.ModifierType.MOD1_MASK)
        page = self.stack.get_visible_child_name()
        search_focused = self.browse_view.search_entry.has_focus()

        if ctrl and key in (Gdk.KEY_q, Gdk.KEY_Q):
            self.window.destroy()
            return True

        if key == Gdk.KEY_F11:
            self.toggle_fullscreen()
            return True

        if ctrl and key == Gdk.KEY_comma:
            self.open_settings()
            return True

        if ctrl and key == Gdk.KEY_slash:
            self.open_shortcuts()
            return True

        if page == "player":
            return self.player_view.handle_key(key)

        if key == Gdk.KEY_question and not search_focused:
            self.open_shortcuts()
            return True

        if key == Gdk.KEY_F5 or (ctrl and key in (Gdk.KEY_r, Gdk.KEY_R)):
            self._refresh_current_view()
            return True

        if alt and key == Gdk.KEY_Left:
            if page == "detail" or self.browse_view.is_in_collection():
                self.go_back()
                return True

        if (ctrl and key in (Gdk.KEY_k, Gdk.KEY_K)) or (
            key == Gdk.KEY_slash and not search_focused
        ):
            self.stack.set_visible_child_name("browse")
            self.browse_view.focus_search()
            return True

        if key == Gdk.KEY_Escape:
            if self.browse_view.has_active_suggestions():
                self.browse_view.dismiss_suggestions()
                return True
            if page == "detail":
                self.go_back()
                return True
            if self.browse_view.is_in_collection():
                self.go_back()
                return True
            if (
                self.browse_view.is_searching()
                or self.browse_view.search_entry.get_text()
            ):
                self.browse_view.clear_search()
                return True
            if self.fullscreen:
                self.toggle_fullscreen()
                return True

        return False


class IdlixApplication(Gtk.Application):
    def __init__(self):
        super().__init__(
            application_id="com.idlix.linux",
            flags=(
                Gio.ApplicationFlags.HANDLES_COMMAND_LINE
                | Gio.ApplicationFlags.HANDLES_OPEN
            ),
        )
        self.app_ui = None
        self._css_loaded = False

        self.add_main_option(
            "search",
            0,
            GLib.OptionFlags.NONE,
            GLib.OptionArg.STRING,
            "Search IDLIX for a title or keyword",
            "QUERY",
        )
        self.add_main_option(
            "movie",
            0,
            GLib.OptionFlags.NONE,
            GLib.OptionArg.STRING,
            "Open a movie detail page by slug",
            "SLUG",
        )
        self.add_main_option(
            "series",
            0,
            GLib.OptionFlags.NONE,
            GLib.OptionArg.STRING,
            "Open a TV series detail page by slug",
            "SLUG",
        )

    def _ensure_css(self):
        if self._css_loaded:
            return
        self._css_loaded = True
        theme.register_fonts()
        provider = Gtk.CssProvider()
        provider.connect(
            "parsing-error",
            lambda _p, _s, err: print(f"CSS parsing error: {err.message}"),
        )
        provider.load_from_data(theme.css().encode("utf-8"))
        screen = Gdk.Screen.get_default()
        if screen is not None:
            Gtk.StyleContext.add_provider_for_screen(
                screen, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
            )

    def _ensure_app(self):
        self._ensure_css()
        if self.app_ui is None:
            self.app_ui = App(application=self)
        return self.app_ui

    def do_startup(self):
        Gtk.Application.do_startup(self)
        GLib.set_prgname("idlix")
        GLib.set_application_name("IDLIX")
        self._ensure_css()

    def do_activate(self):
        ui = self._ensure_app()
        ui.window.show_all()
        ui.window.present()

    def _dispatch_uri(self, uri):
        parsed = _parse_idlix_uri(uri)
        if not parsed:
            return False
        ui = self._ensure_app()
        action, value = parsed
        if action == "movie":
            ui.open_movie(value)
            return True
        if action == "series":
            ui.open_series(value)
            return True
        if action == "search":
            ui.search_for(value)
            return True
        return False

    def do_open(self, files, _n_files, _hint):
        self.do_activate()
        for f in files:
            try:
                uri = f.get_uri()
            except Exception:
                uri = None
            if uri:
                self._dispatch_uri(uri)

    def do_command_line(self, command_line):
        opts = command_line.get_options_dict().end().unpack()
        self.do_activate()
        ui = self._ensure_app()

        movie_slug = opts.get("movie")
        series_slug = opts.get("series")
        search_q = opts.get("search")

        if movie_slug:
            ui.open_movie(str(movie_slug).strip())
        elif series_slug:
            ui.open_series(str(series_slug).strip())
        elif search_q:
            ui.search_for(str(search_q).strip())
        else:
            args = command_line.get_arguments() or []
            for arg in args[1:]:
                if isinstance(arg, str) and arg.lower().startswith("idlix://"):
                    if self._dispatch_uri(arg):
                        break
        return 0


def main(argv=None):
    locale.setlocale(locale.LC_ALL, "C")
    if os.environ.get("DISPLAY"):
        os.environ.setdefault("GDK_BACKEND", "x11")
    GLib.set_prgname("idlix")
    GLib.set_application_name("IDLIX")
    application = IdlixApplication()
    return application.run(sys.argv if argv is None else argv)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
