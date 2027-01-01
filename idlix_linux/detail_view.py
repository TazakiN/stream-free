"""Netflix + Disney+ + iQIYI-inspired detail view for movies and TV series."""

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk, Pango

from . import imaging, store

HERO_HEIGHT = 400
HERO_WIDTH = 1440
EP_THUMB_W = 184
EP_THUMB_H = 104
SIMILAR_W = 172
SIMILAR_H = 258
GRID_AUTO_THRESHOLD = 16


def _clear_box(box):
    for child in box.get_children():
        child.destroy()


def _extract_names(value, limit=None):
    """Extract clean display names from a list of dicts/strings or a single value."""
    if not value:
        return []
    if isinstance(value, str):
        return [value.strip()] if value.strip() else []
    if isinstance(value, dict):
        name = value.get("name") or value.get("title") or ""
        return [str(name).strip()] if str(name).strip() else []
    names = []
    if isinstance(value, (list, tuple)):
        for entry in value:
            if isinstance(entry, dict):
                n = entry.get("name") or entry.get("title") or ""
            else:
                n = str(entry) if entry is not None else ""
            n = str(n).strip()
            if n:
                names.append(n)
            if limit and len(names) >= limit:
                break
    return names


def _extract_saga_collections(obj):
    """Extract valid collection franchise descriptors from obj['collections']."""
    raw = obj.get("collections")
    if not raw or not isinstance(raw, list):
        return []
    result = []
    seen = set()
    for entry in raw:
        if not isinstance(entry, dict):
            continue
        slug = str(entry.get("slug") or "").strip()
        title = str(entry.get("title") or entry.get("name") or "").strip()
        if not slug or not title or slug in seen:
            continue
        seen.add(slug)
        result.append(
            {
                "slug": slug,
                "title": title,
                "kind": str(entry.get("kind") or "").strip(),
            }
        )
    return result


def _normalize_related_items(res, current_type, current_slug, current_id):
    """Normalize API related-title response into unique playable card dicts."""
    if isinstance(res, list):
        raw_items = res
    elif isinstance(res, dict):
        raw_items = res.get("data") or []
    else:
        raw_items = []
    if not isinstance(raw_items, list):
        return []

    results = []
    seen = set()
    for it in raw_items:
        if not isinstance(it, dict):
            continue
        slug = str(it.get("slug") or "").strip()
        title = str(it.get("title") or it.get("name") or "").strip()
        if not slug or not title:
            continue
        ctype = str(it.get("contentType") or it.get("type") or "").strip()
        if ctype in ("series", "tv"):
            ctype = "tv_series"
        if not ctype:
            ctype = (
                "tv_series"
                if it.get("numberOfSeasons") or it.get("firstAirDate")
                else current_type
            )
        it_id = it.get("id")
        if slug == current_slug and ctype == current_type:
            continue
        if (
            current_id is not None
            and it_id is not None
            and str(it_id) == str(current_id)
            and ctype == current_type
        ):
            continue
        key = (ctype, slug)
        if key in seen:
            continue
        seen.add(key)
        copy = dict(it)
        copy["contentType"] = ctype
        results.append(copy)
    return results


def _build_item_meta(obj, content_type):
    title = obj.get("title") or obj.get("name") or ""
    return {
        "contentType": content_type,
        "id": obj.get("id"),
        "slug": obj.get("slug"),
        "title": title,
        "posterPath": obj.get("posterPath"),
        "backdropPath": obj.get("backdropPath") or obj.get("posterPath"),
        "voteAverage": obj.get("voteAverage"),
        "releaseDate": obj.get("releaseDate") or obj.get("firstAirDate"),
        "firstAirDate": obj.get("firstAirDate"),
        "quality": obj.get("quality"),
        "hasVideo": obj.get("hasVideo", True),
        "numberOfSeasons": obj.get("numberOfSeasons"),
    }


def _make_skeleton_block(width=-1, height=16, radius=None):
    box = Gtk.Box()
    box.get_style_context().add_class("skeleton-box")
    box.set_size_request(width, height)
    if radius is not None:
        box.set_halign(Gtk.Align.START if width > 0 else Gtk.Align.FILL)
    return box


def _make_divider():
    divider = Gtk.Box()
    divider.get_style_context().add_class("detail-divider")
    divider.set_size_request(-1, 1)
    divider.set_margin_start(48)
    divider.set_margin_end(48)
    divider.set_margin_top(28)
    divider.set_margin_bottom(18)
    return divider


class DetailView:
    """Rich detail page for movies and TV series."""

    def __init__(
        self,
        client,
        on_back,
        on_play,
        on_open_movie,
        on_open_series,
        run_bg,
        on_open_collection=None,
    ):
        self.client = client
        self.on_back = on_back
        self.on_play = on_play
        self.on_open_movie = on_open_movie
        self.on_open_series = on_open_series
        self.run_bg = run_bg
        self.on_open_collection = on_open_collection

        self._detail_gen = 0
        self._season_gen = 0

        self._current_type = None
        self._current_slug = None
        self._current_data = None
        self._current_season_num = None
        self._current_season_data = None
        self._current_playlist = []
        self._ep_view_mode = None  # None = auto per season; "list" or "grid"

        self._movie_action_box = None
        self._series_play_box = None
        self._wishlist_btn = None
        self._bookmark_btn = None
        self._bookmark_label = None
        self._bookmark_popover = None
        self._bookmark_popover_box = None
        self._moments_container = None
        self._related_container = None
        self._season_buttons = {}
        self._ep_list_btn = None
        self._ep_grid_btn = None
        self._episodes_status = None
        self._episodes_box = None
        self._episodes_count_lbl = None
        self._retry_cb = None

        self.widget = self._build()

    # --- UI construction -------------------------------------------------

    def _build(self):
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        page.get_style_context().add_class("page")

        # Sleek top bar
        bar = Gtk.Box(spacing=12)
        bar.get_style_context().add_class("topbar-detail")

        back = Gtk.Button(label="←")
        back.get_style_context().add_class("nf-circle")
        back.set_size_request(36, 36)
        back.set_tooltip_text("Back")
        back.connect("clicked", lambda _b: self.on_back())
        bar.pack_start(back, False, False, 0)

        self._bar_title = Gtk.Label(xalign=0)
        self._bar_title.get_style_context().add_class("row-title")
        self._bar_title.set_ellipsize(Pango.EllipsizeMode.END)
        bar.pack_start(self._bar_title, True, True, 0)

        self._bar_tag = Gtk.Label(label="")
        self._bar_tag.get_style_context().add_class("maturity-box")
        self._bar_tag.set_no_show_all(True)
        self._bar_tag.hide()
        bar.pack_start(self._bar_tag, False, False, 0)

        page.pack_start(bar, False, False, 0)

        # Error / status banner (hidden unless needed, immune to show_all())
        self._status_box = Gtk.Box(spacing=12)
        self._status_box.set_halign(Gtk.Align.CENTER)
        self._status_box.set_margin_top(28)
        self._status_box.set_margin_bottom(12)
        self._status_box.set_no_show_all(True)

        self._spinner = Gtk.Spinner()
        self._spinner.set_no_show_all(True)
        self._status_lbl = Gtk.Label(label="")
        self._status_lbl.get_style_context().add_class("muted")
        self._status_lbl.set_line_wrap(True)
        self._status_lbl.set_max_width_chars(60)
        self._retry_btn = Gtk.Button(label="Retry")
        self._retry_btn.get_style_context().add_class("nf-info")
        self._retry_btn.set_no_show_all(True)
        self._retry_btn.connect("clicked", self._on_retry_clicked)

        self._status_box.pack_start(self._spinner, False, False, 0)
        self._status_box.pack_start(self._status_lbl, False, False, 0)
        self._status_box.pack_start(self._retry_btn, False, False, 0)
        self._status_box.hide()
        page.pack_start(self._status_box, False, False, 0)

        # Main scroll area
        self._scroll = Gtk.ScrolledWindow()
        self._scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self._body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        self._body.set_margin_bottom(48)
        self._scroll.add(self._body)
        page.pack_start(self._scroll, True, True, 0)
        return page

    def _on_retry_clicked(self, _btn):
        if callable(self._retry_cb):
            self._retry_cb()

    def _set_status(self, message, spinning=False, retry_cb=None):
        self._retry_cb = retry_cb
        if not message and not spinning and retry_cb is None:
            self._spinner.stop()
            self._spinner.hide()
            self._retry_btn.hide()
            self._status_box.hide()
            return
        self._status_lbl.set_text(message)
        self._status_lbl.show()
        if spinning:
            self._spinner.show()
            self._spinner.start()
        else:
            self._spinner.stop()
            self._spinner.hide()
        self._retry_btn.set_visible(retry_cb is not None)
        self._status_box.show()

    def _show_skeleton(self):
        _clear_box(self._body)
        hero = _make_skeleton_block(-1, HERO_HEIGHT)
        hero.set_hexpand(True)
        self._body.pack_start(hero, False, False, 0)

        info = Gtk.Box(spacing=40)
        info.set_margin_start(48)
        info.set_margin_end(48)
        info.set_margin_top(20)

        left = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        left.pack_start(_make_skeleton_block(220, 20), False, False, 0)
        left.pack_start(_make_skeleton_block(-1, 14), False, False, 0)
        left.pack_start(_make_skeleton_block(-1, 14), False, False, 0)
        left.pack_start(_make_skeleton_block(280, 14), False, False, 0)
        info.pack_start(left, True, True, 0)

        right = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        right.set_size_request(240, -1)
        right.pack_start(_make_skeleton_block(220, 14), False, False, 0)
        right.pack_start(_make_skeleton_block(180, 14), False, False, 0)
        right.pack_start(_make_skeleton_block(150, 14), False, False, 0)
        info.pack_start(right, False, False, 0)

        self._body.pack_start(info, False, False, 0)
        self._body.show_all()

    def _scroll_top(self):
        vadj = self._scroll.get_vadjustment()
        if vadj:
            vadj.set_value(0)

    # --- public API ------------------------------------------------------

    def open_movie(self, slug):
        self._detail_gen += 1
        self._season_gen += 1
        gen = self._detail_gen
        self._current_type = "movie"
        self._current_slug = slug
        self._current_data = None
        self._current_season_num = None
        self._current_season_data = None
        self._current_playlist = []
        self._ep_view_mode = None

        self._bar_title.set_text("Loading…")
        self._bar_tag.set_text("MOVIE")
        self._bar_tag.show()
        self._set_status("")
        self._show_skeleton()
        self._scroll_top()

        def ok(data):
            if gen != self._detail_gen:
                return
            self._show_movie(data, gen)

        def err(msg):
            if gen != self._detail_gen:
                return
            _clear_box(self._body)
            self._bar_title.set_text("Unavailable")
            self._set_status(
                f"Could not load movie details: {msg}",
                spinning=False,
                retry_cb=lambda: self.open_movie(slug),
            )

        self.run_bg(lambda: self.client.movie(slug), ok, err)

    def open_series(self, slug):
        self._detail_gen += 1
        self._season_gen += 1
        gen = self._detail_gen
        self._current_type = "tv_series"
        self._current_slug = slug
        self._current_data = None
        self._current_season_num = None
        self._current_season_data = None
        self._current_playlist = []
        self._ep_view_mode = None

        self._bar_title.set_text("Loading…")
        self._bar_tag.set_text("SERIES")
        self._bar_tag.show()
        self._set_status("")
        self._show_skeleton()
        self._scroll_top()

        def ok(data):
            if gen != self._detail_gen:
                return
            self._show_series(data, gen)

        def err(msg):
            if gen != self._detail_gen:
                return
            _clear_box(self._body)
            self._bar_title.set_text("Unavailable")
            self._set_status(
                f"Could not load series details: {msg}",
                spinning=False,
                retry_cb=lambda: self.open_series(slug),
            )

        self.run_bg(lambda: self.client.series(slug), ok, err)

    def refresh_current(self):
        """Update progress bars, resume buttons, wishlist/bookmarks, and saved moments."""
        if not self._current_data:
            return
        self._sync_wishlist_button()
        self._sync_bookmark_button()
        self._refresh_moments()
        if self._current_type == "movie":
            self._populate_movie_actions(self._current_data)
        elif self._current_type == "tv_series":
            if self._current_season_data is not None and self._current_season_num is not None:
                self._show_episodes(
                    self._current_season_data,
                    self._current_data,
                    self._current_season_num,
                )
            else:
                self._update_series_play_button()

    # --- hero action buttons (wishlist + bookmark w/ folder picker) ------

    def _make_wishlist_button(self, obj, content_type):
        btn = Gtk.Button(label="+")
        btn.get_style_context().add_class("nf-circle")
        btn.set_size_request(44, 44)
        self._wishlist_btn = btn
        self._sync_wishlist_button(obj, content_type)

        def on_toggle(_b):
            cid = obj.get("id")
            if not cid:
                return
            store.toggle_wishlist(_build_item_meta(obj, content_type))
            self._sync_wishlist_button(obj, content_type)

        btn.connect("clicked", on_toggle)
        return btn

    def _sync_wishlist_button(self, obj=None, content_type=None):
        btn = self._wishlist_btn
        if btn is None:
            return
        obj = obj if obj is not None else self._current_data
        content_type = content_type if content_type is not None else self._current_type
        if not obj:
            return
        cid = obj.get("id")
        in_list = bool(cid) and store.is_in_wishlist(content_type, cid)
        ctx = btn.get_style_context()
        if in_list:
            btn.set_label("✓")
            btn.set_tooltip_text("Remove from To Watch")
            ctx.add_class("active")
        else:
            btn.set_label("+")
            btn.set_tooltip_text("Add to To Watch")
            ctx.remove_class("active")
        btn.set_sensitive(bool(cid))

    def _make_bookmark_button(self, obj, content_type):
        btn = Gtk.MenuButton()
        btn.get_style_context().add_class("nf-circle")
        btn.set_size_request(44, 44)

        lbl = Gtk.Label(label="☆")
        btn.add(lbl)

        popover = Gtk.Popover()
        popover.set_relative_to(btn)
        popover.set_position(Gtk.PositionType.BOTTOM)
        popover.get_style_context().add_class("filter-popover")

        pop_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        pop_box.set_margin_top(6)
        pop_box.set_margin_bottom(6)
        pop_box.set_margin_start(6)
        pop_box.set_margin_end(6)
        popover.add(pop_box)
        btn.set_popover(popover)

        self._bookmark_btn = btn
        self._bookmark_label = lbl
        self._bookmark_popover = popover
        self._bookmark_popover_box = pop_box

        popover.connect("show", lambda _p: self._populate_bookmark_popover())
        self._sync_bookmark_button(obj, content_type)
        return btn

    def _sync_bookmark_button(self, obj=None, content_type=None):
        btn = self._bookmark_btn
        lbl = self._bookmark_label
        if btn is None or lbl is None:
            return
        obj = obj if obj is not None else self._current_data
        content_type = content_type if content_type is not None else self._current_type
        if not obj:
            return
        cid = obj.get("id")
        bm = store.get_bookmark(content_type, cid) if cid else None
        is_bm = bool(cid) and store.is_bookmarked(content_type, cid)
        ctx = btn.get_style_context()
        if is_bm:
            lbl.set_text("★")
            ctx.add_class("bookmarked")
            folder = (bm or {}).get("folder") or "Favorites"
            btn.set_tooltip_text(f"Bookmarked in {folder}")
        else:
            lbl.set_text("☆")
            ctx.remove_class("bookmarked")
            btn.set_tooltip_text("Bookmark to Folder")
        btn.set_sensitive(bool(cid))

    def _populate_bookmark_popover(self):
        box = self._bookmark_popover_box
        popover = self._bookmark_popover
        obj = self._current_data
        content_type = self._current_type
        if box is None or popover is None or not obj:
            return
        _clear_box(box)

        cid = obj.get("id")
        if not cid:
            return
        bm = store.get_bookmark(content_type, cid)
        is_bm = store.is_bookmarked(content_type, cid)
        active_folder = (bm or {}).get("folder") if is_bm else None
        meta = _build_item_meta(obj, content_type)

        hdr = Gtk.Label(label="Save to Folder", xalign=0)
        hdr.get_style_context().add_class("meta-text")
        hdr.set_margin_start(8)
        hdr.set_margin_end(8)
        hdr.set_margin_top(2)
        hdr.set_margin_bottom(4)
        box.pack_start(hdr, False, False, 0)

        folders = store.list_bookmark_folders() or ["Favorites", "Rewatch", "Weekend"]
        for folder in folders:
            is_active = folder == active_folder
            text = f"✓  {folder}" if is_active else f"    {folder}"
            item_lbl = Gtk.Label(label=text, xalign=0)
            item = Gtk.Button()
            item.add(item_lbl)
            item.get_style_context().add_class("popover-item")
            if is_active:
                item.get_style_context().add_class("active")

            def on_pick(_b, f=folder):
                store.set_bookmark_folder(meta, f)
                popover.popdown()
                self._sync_bookmark_button()

            item.connect("clicked", on_pick)
            box.pack_start(item, False, False, 0)

        if is_bm:
            sep = Gtk.Separator(orientation=Gtk.Orientation.HORIZONTAL)
            sep.set_margin_top(4)
            sep.set_margin_bottom(4)
            box.pack_start(sep, False, False, 0)

            rem_lbl = Gtk.Label(label="✕  Remove Bookmark", xalign=0)
            rem = Gtk.Button()
            rem.add(rem_lbl)
            rem.get_style_context().add_class("popover-item")

            def on_remove(_b):
                store.remove_bookmark(content_type, cid)
                popover.popdown()
                self._sync_bookmark_button()

            rem.connect("clicked", on_remove)
            box.pack_start(rem, False, False, 0)

        box.show_all()

    # --- shared hero & info builders -------------------------------------

    def _build_hero(self, obj, content_type, primary_actions):
        title = obj.get("title") or obj.get("name") or ""
        tagline = (obj.get("tagline") or "").strip()
        backdrop_path = obj.get("backdropPath") or obj.get("posterPath")
        logo_path = obj.get("logoPath")

        overlay = Gtk.Overlay()
        overlay.set_hexpand(True)
        overlay.set_size_request(-1, HERO_HEIGHT)

        bg_clip = Gtk.ScrolledWindow()
        bg_clip.set_policy(Gtk.PolicyType.EXTERNAL, Gtk.PolicyType.NEVER)
        bg_clip.set_size_request(-1, HERO_HEIGHT)
        bg_clip.set_hexpand(True)

        bg_img = Gtk.Image()
        bg_img.set_size_request(-1, HERO_HEIGHT)
        bg_img.set_hexpand(True)
        bg_img.set_halign(Gtk.Align.FILL)
        bg_img.set_valign(Gtk.Align.FILL)
        bg_img.get_style_context().add_class("skeleton-box")
        bg_clip.add(bg_img)
        overlay.add(bg_clip)

        imaging.load_backdrop_billboard(
            backdrop_path,
            HERO_WIDTH,
            HERO_HEIGHT,
            lambda pix, im=bg_img: im.set_from_pixbuf(pix) if pix else None,
            size=imaging.TMDB_BACKDROP,
            left_scrim=True,
            bottom_scrim=True,
            widget=bg_img,
        )

        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        content.set_valign(Gtk.Align.END)
        content.set_halign(Gtk.Align.START)
        content.set_margin_start(48)
        content.set_margin_end(48)
        content.set_margin_bottom(28)

        # Kicker: crimson I monogram + F I L M / S E R I E S
        kicker_row = Gtk.Box(spacing=8)
        kicker_row.set_halign(Gtk.Align.START)
        mono = Gtk.Label(label="I")
        mono.get_style_context().add_class("billboard-monogram")
        mono.set_valign(Gtk.Align.CENTER)
        kicker_row.pack_start(mono, False, False, 0)

        kicker_txt = "S E R I E S" if content_type == "tv_series" else "M O V I E"
        kicker = Gtk.Label(label=kicker_txt, xalign=0)
        kicker.get_style_context().add_class("billboard-kicker")
        kicker.set_valign(Gtk.Align.CENTER)
        kicker_row.pack_start(kicker, False, False, 0)
        content.pack_start(kicker_row, False, False, 0)

        # Title logo with crisp fallback heading (no_show_all prevents cache hit double-render)
        title_lbl = Gtk.Label(label=title, xalign=0)
        title_lbl.get_style_context().add_class("detail-hero-title")
        title_lbl.set_line_wrap(True)
        title_lbl.set_max_width_chars(32)
        title_lbl.set_lines(2)
        title_lbl.set_ellipsize(Pango.EllipsizeMode.END)
        title_lbl.set_no_show_all(True)
        title_lbl.show()
        content.pack_start(title_lbl, False, False, 0)

        logo_img = Gtk.Image()
        logo_img.set_halign(Gtk.Align.START)
        logo_img.set_no_show_all(True)
        logo_img.hide()
        content.pack_start(logo_img, False, False, 0)

        if logo_path:
            def on_logo(pix):
                if pix is not None:
                    logo_img.set_from_pixbuf(pix)
                    logo_img.show()
                    title_lbl.hide()

            imaging.load_logo(
                logo_path,
                380,
                105,
                on_logo,
                size=imaging.TMDB_LOGO,
                widget=logo_img,
            )

        if tagline:
            tg = Gtk.Label(label=tagline, xalign=0)
            tg.get_style_context().add_class("detail-tagline")
            tg.set_line_wrap(True)
            tg.set_max_width_chars(62)
            content.pack_start(tg, False, False, 0)

        # Action row: primary buttons + circular To Watch + circular Bookmark
        btn_row = Gtk.Box(spacing=10)
        btn_row.set_margin_top(6)
        btn_row.set_halign(Gtk.Align.START)
        if primary_actions is not None:
            btn_row.pack_start(primary_actions, False, False, 0)
        btn_row.pack_start(self._make_wishlist_button(obj, content_type), False, False, 0)
        btn_row.pack_start(self._make_bookmark_button(obj, content_type), False, False, 0)
        content.pack_start(btn_row, False, False, 0)

        overlay.add_overlay(content)
        return overlay

    def _build_info_section(self, obj, content_type):
        row = Gtk.Box(spacing=40)
        row.set_margin_start(48)
        row.set_margin_end(48)
        row.set_margin_top(12)

        # Left column: metadata strip + synopsis
        left = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        meta_bar = Gtk.Box(spacing=12)
        meta_bar.set_halign(Gtk.Align.START)

        match_txt = imaging.format_match_pct(obj.get("voteAverage"))
        if match_txt:
            ml = Gtk.Label(label=match_txt)
            ml.get_style_context().add_class("match-score")
            meta_bar.pack_start(ml, False, False, 0)

        rating = imaging.format_rating(obj.get("voteAverage"))
        if rating:
            rl = Gtk.Label(label=f"★ {rating}")
            rl.get_style_context().add_class("badge-rating")
            meta_bar.pack_start(rl, False, False, 0)

        year = imaging.format_year(obj.get("releaseDate") or obj.get("firstAirDate"))
        if year:
            yl = Gtk.Label(label=year)
            yl.get_style_context().add_class("meta-text")
            meta_bar.pack_start(yl, False, False, 0)

        if content_type == "movie":
            rt = imaging.format_runtime(obj.get("runtime"))
            if rt:
                rtl = Gtk.Label(label=rt)
                rtl.get_style_context().add_class("meta-text")
                meta_bar.pack_start(rtl, False, False, 0)
        else:
            ns = obj.get("numberOfSeasons")
            ne = obj.get("numberOfEpisodes")
            parts = []
            if ns:
                parts.append(f"{ns} Season{'s' if ns != 1 else ''}")
            if ne:
                parts.append(f"{ne} Episode{'s' if ne != 1 else ''}")
            if parts:
                sl = Gtk.Label(label=" · ".join(parts))
                sl.get_style_context().add_class("meta-text")
                meta_bar.pack_start(sl, False, False, 0)

        quality = imaging.short_quality(obj.get("quality"))
        if quality:
            ql = Gtk.Label(label=quality)
            ql.get_style_context().add_class("maturity-box")
            meta_bar.pack_start(ql, False, False, 0)

        if content_type == "tv_series" and obj.get("status"):
            stl = Gtk.Label(label=str(obj["status"]))
            stl.get_style_context().add_class("meta-text")
            meta_bar.pack_start(stl, False, False, 0)

        left.pack_start(meta_bar, False, False, 0)

        overview = (obj.get("overview") or "").strip()
        if overview:
            ov = Gtk.Label(label=overview, xalign=0)
            ov.get_style_context().add_class("subtle")
            ov.set_line_wrap(True)
            ov.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
            ov.set_max_width_chars(76)
            left.pack_start(ov, False, False, 0)

        row.pack_start(left, True, True, 0)

        # Right column: Netflix-style metadata pairs
        right = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        right.set_size_request(240, -1)
        right.set_valign(Gtk.Align.START)

        pairs = [
            ("Cast:", _extract_names(obj.get("cast"), limit=6)),
            ("Genres:", _extract_names(obj.get("genres"), limit=5)),
            ("Director:", _extract_names(obj.get("director"), limit=3)),
            ("Country:", _extract_names(obj.get("country"), limit=3)),
            (
                "Language:",
                _extract_names(
                    obj.get("language") or obj.get("originalLanguage"), limit=3
                ),
            ),
        ]
        for label_text, values in pairs:
            if not values:
                continue
            val_text = ", ".join(values)
            line = Gtk.Label(xalign=0)
            line.get_style_context().add_class("detail-meta-value")
            line.set_line_wrap(True)
            line.set_max_width_chars(40)
            line.set_markup(
                f'<span foreground="#777777">{GLib.markup_escape_text(label_text)}</span> '
                f'{GLib.markup_escape_text(val_text)}'
            )
            right.pack_start(line, False, False, 0)

        if right.get_children():
            row.pack_start(right, False, False, 0)

        return row

    def _maybe_append_saga_banners(self, obj):
        collections = _extract_saga_collections(obj)
        if not collections:
            return
        wrap = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        wrap.set_margin_start(48)
        wrap.set_margin_end(48)
        wrap.set_margin_top(18)
        for col in collections:
            slug = col["slug"]
            title = col["title"]
            btn = Gtk.Button(
                label=f"✦   Part of {title}   —   Explore Full Universe →"
            )
            btn.get_style_context().add_class("saga-banner")
            btn.set_halign(Gtk.Align.START)
            if callable(self.on_open_collection):
                btn.connect(
                    "clicked", lambda _b, s=slug: self.on_open_collection(s)
                )
            else:
                btn.set_sensitive(False)
            wrap.pack_start(btn, False, False, 0)
        self._body.pack_start(wrap, False, False, 0)

    def _refresh_moments(self):
        container = self._moments_container
        obj = self._current_data
        ctype = self._current_type
        if container is None or not obj:
            return
        cid = obj.get("id")
        if not cid:
            _clear_box(container)
            container.hide()
            return

        slug = obj.get("slug") or self._current_slug
        moments = (
            store.list_scene_bookmarks(
                content_type=ctype,
                content_id=cid,
                series_slug=slug if ctype == "tv_series" else None,
            )
            or []
        )
        _clear_box(container)
        if not moments:
            container.hide()
            return

        heading = Gtk.Label(label="Saved Moments", xalign=0)
        heading.get_style_context().add_class("row-title")
        heading.set_margin_start(48)
        heading.set_margin_end(48)
        container.pack_start(heading, False, False, 0)

        flow = Gtk.FlowBox()
        flow.set_selection_mode(Gtk.SelectionMode.NONE)
        flow.set_homogeneous(False)
        flow.set_column_spacing(8)
        flow.set_row_spacing(8)
        flow.set_min_children_per_line(1)
        flow.set_max_children_per_line(12)
        flow.set_margin_start(48)
        flow.set_margin_end(48)

        title = obj.get("title") or obj.get("name") or ""

        for bm in moments:
            if not isinstance(bm, dict):
                continue
            pos = float(bm.get("position") or 0.0)
            bm_label = str(bm.get("label") or "").strip()
            scene_id = bm.get("id")
            time_txt = imaging.fmt_time(pos)
            ep_tag = ""
            sn = bm.get("seasonNumber")
            en = bm.get("episodeNumber")
            if ctype == "tv_series" and sn is not None and en is not None:
                ep_tag = f"S{sn} E{en} · "
            chip_txt = (
                f"★ {ep_tag}{time_txt} · {bm_label}"
                if bm_label
                else f"★ {ep_tag}{time_txt}"
            )

            scene_meta = store.scene_to_play_meta(bm)
            target_ct = scene_meta.get("contentType") or ctype
            target_id = (
                scene_meta.get("id") if scene_meta.get("id") is not None else cid
            )
            target_title = scene_meta.get("title") or title

            pair = Gtk.Box(spacing=2)
            chip = Gtk.Button(label=chip_txt)
            chip.get_style_context().add_class("scene-chip")
            chip.set_tooltip_text(f"Jump to {ep_tag}{time_txt}")
            chip.connect(
                "clicked",
                lambda _b, ct=target_ct, i=target_id, t=target_title, m=scene_meta, p=pos: self.on_play(
                    ct, i, t, meta=m, resume_at=p
                ),
            )
            pair.pack_start(chip, False, False, 0)

            if scene_id is not None:
                rm = Gtk.Button(label="×")
                rm.get_style_context().add_class("scene-chip")
                rm.set_tooltip_text("Remove saved moment")

                def on_remove(_b, sid=scene_id):
                    store.remove_scene_bookmark(sid)
                    self._refresh_moments()

                rm.connect("clicked", on_remove)
                pair.pack_start(rm, False, False, 0)

            flow.add(pair)

        container.pack_start(flow, False, False, 0)
        container.show_all()
        container.show()

    # --- movie view ------------------------------------------------------

    def _show_movie(self, movie, gen):
        self._set_status("")
        _clear_box(self._body)
        self._current_data = movie
        title = movie.get("title") or movie.get("name") or ""
        slug = movie.get("slug") or self._current_slug
        self._bar_title.set_text(title)
        self._bar_tag.set_text("MOVIE")
        self._bar_tag.show()

        self._movie_action_box = Gtk.Box(spacing=10)
        self._populate_movie_actions(movie)

        self._body.pack_start(
            self._build_hero(movie, "movie", self._movie_action_box), False, False, 0
        )
        self._body.pack_start(self._build_info_section(movie, "movie"), False, False, 0)
        self._maybe_append_saga_banners(movie)

        self._moments_container = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL, spacing=10
        )
        self._moments_container.set_margin_top(22)
        self._moments_container.set_no_show_all(True)
        self._body.pack_start(self._moments_container, False, False, 0)

        self._related_container = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL, spacing=0
        )
        self._related_container.set_no_show_all(True)
        self._body.pack_start(self._related_container, False, False, 0)

        self._body.show_all()
        self._refresh_moments()
        self._load_related(slug, "movie", movie.get("id"), gen)

    def _populate_movie_actions(self, movie):
        box = self._movie_action_box
        if box is None:
            return
        _clear_box(box)

        title = movie.get("title") or movie.get("name") or ""
        movie_id = movie.get("id")
        has_video = bool(movie_id) and movie.get("hasVideo", True)
        saved = store.get_progress("movie", movie_id) if movie_id else None
        meta = {
            "contentType": "movie",
            "id": movie_id,
            "title": title,
            "slug": movie.get("slug"),
            "posterPath": movie.get("posterPath"),
            "backdropPath": movie.get("backdropPath") or movie.get("posterPath"),
            "stillPath": movie.get("backdropPath") or movie.get("posterPath"),
            "voteAverage": movie.get("voteAverage"),
            "releaseDate": movie.get("releaseDate"),
            "quality": movie.get("quality"),
        }

        if not has_video:
            soon_btn = Gtk.Button(label="Coming Soon")
            soon_btn.get_style_context().add_class("nf-info")
            soon_btn.set_sensitive(False)
            box.pack_start(soon_btn, False, False, 0)
        elif saved:
            pos = float(saved.get("position") or 0)
            resume_btn = Gtk.Button(label=f"▶  Resume {imaging.fmt_time(pos)}")
            resume_btn.get_style_context().add_class("nf-play")
            resume_btn.connect(
                "clicked",
                lambda _b: self.on_play(
                    "movie", movie_id, title, meta=meta, resume_at=pos
                ),
            )
            box.pack_start(resume_btn, False, False, 0)

            restart_btn = Gtk.Button(label="↺  Restart")
            restart_btn.get_style_context().add_class("nf-info")
            restart_btn.connect(
                "clicked",
                lambda _b: self.on_play(
                    "movie", movie_id, title, meta=meta, resume_at=0.0
                ),
            )
            box.pack_start(restart_btn, False, False, 0)
        else:
            play_btn = Gtk.Button(label="▶  Play")
            play_btn.get_style_context().add_class("nf-play")
            play_btn.connect(
                "clicked",
                lambda _b: self.on_play("movie", movie_id, title, meta=meta),
            )
            box.pack_start(play_btn, False, False, 0)

        box.show_all()

    # --- series view -----------------------------------------------------

    def _show_series(self, series, gen):
        self._set_status("")
        _clear_box(self._body)
        self._current_data = series
        title = series.get("title") or series.get("name") or ""
        slug = series.get("slug") or self._current_slug
        seasons = series.get("seasons") or []

        self._bar_title.set_text(title)
        self._bar_tag.set_text("SERIES")
        self._bar_tag.show()

        self._series_play_box = Gtk.Box(spacing=10)
        self._series_play_box.set_no_show_all(True)
        self._series_play_box.hide()

        self._body.pack_start(
            self._build_hero(series, "tv_series", self._series_play_box), False, False, 0
        )
        self._body.pack_start(
            self._build_info_section(series, "tv_series"), False, False, 0
        )
        self._maybe_append_saga_banners(series)

        self._moments_container = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL, spacing=10
        )
        self._moments_container.set_margin_top(22)
        self._moments_container.set_no_show_all(True)
        self._body.pack_start(self._moments_container, False, False, 0)

        # Episodes section
        if seasons:
            self._body.pack_start(_make_divider(), False, False, 0)

            ep_header = Gtk.Box(spacing=14)
            ep_header.set_margin_start(48)
            ep_header.set_margin_end(48)
            ep_header.set_margin_bottom(14)

            left_hdr = Gtk.Box(spacing=10)
            left_hdr.set_valign(Gtk.Align.CENTER)
            ep_heading = Gtk.Label(label="Episodes", xalign=0)
            ep_heading.get_style_context().add_class("row-title")
            left_hdr.pack_start(ep_heading, False, False, 0)

            self._episodes_count_lbl = Gtk.Label(label="", xalign=0)
            self._episodes_count_lbl.get_style_context().add_class("muted")
            self._episodes_count_lbl.set_valign(Gtk.Align.CENTER)
            left_hdr.pack_start(self._episodes_count_lbl, False, False, 0)
            ep_header.pack_start(left_hdr, False, False, 0)

            spacer = Gtk.Box()
            ep_header.pack_start(spacer, True, True, 0)

            # iQIYI-style segmented List / Grid toggle
            toggle_box = Gtk.Box(spacing=4)
            toggle_box.set_valign(Gtk.Align.CENTER)

            self._ep_list_btn = Gtk.Button(label="☰ List")
            self._ep_list_btn.get_style_context().add_class("view-toggle")
            self._ep_list_btn.set_tooltip_text("Detailed list view")
            self._ep_list_btn.connect("clicked", self._on_ep_view_toggle, "list")
            toggle_box.pack_start(self._ep_list_btn, False, False, 0)

            self._ep_grid_btn = Gtk.Button(label="⊞ Grid")
            self._ep_grid_btn.get_style_context().add_class("view-toggle")
            self._ep_grid_btn.set_tooltip_text("Compact episode grid")
            self._ep_grid_btn.connect("clicked", self._on_ep_view_toggle, "grid")
            toggle_box.pack_start(self._ep_grid_btn, False, False, 0)
            ep_header.pack_start(toggle_box, False, False, 0)

            # Netflix-style Season dropdown popover (never squishes next to Grid toggle)
            self._season_buttons = {}
            self._season_menu_lbl = None
            self._season_popover_box = None
            self._seasons_list = list(seasons)
            if len(seasons) >= 1:
                season_btn = Gtk.MenuButton()
                season_btn.get_style_context().add_class("filter-btn")
                season_btn.set_valign(Gtk.Align.CENTER)

                sbtn_inner = Gtk.Box(spacing=8)
                self._season_menu_lbl = Gtk.Label(
                    label=f"Season {seasons[0].get('seasonNumber')}"
                )
                sbtn_inner.pack_start(self._season_menu_lbl, False, False, 0)
                if len(seasons) > 1:
                    s_arrow = Gtk.Label(label="▾")
                    s_arrow.get_style_context().add_class("muted")
                    sbtn_inner.pack_start(s_arrow, False, False, 0)
                season_btn.add(sbtn_inner)

                if len(seasons) > 1:
                    spop = Gtk.Popover.new(season_btn)
                    spop.get_style_context().add_class("filter-popover")
                    spop.set_position(Gtk.PositionType.BOTTOM)

                    ssc = Gtk.ScrolledWindow()
                    ssc.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
                    ssc.set_propagate_natural_height(True)
                    ssc.set_max_content_height(300)
                    ssc.set_min_content_width(210)

                    slist = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
                    self._season_popover_box = slist
                    for season in seasons:
                        num = season.get("seasonNumber")
                        ep_cnt = season.get("episodeCount")
                        sname = (season.get("name") or "").strip()
                        base_lbl = f"Season {num}"
                        if sname and sname.lower() != base_lbl.lower() and len(sname) <= 26:
                            row_lbl = f"{base_lbl} · {sname}"
                        elif ep_cnt:
                            row_lbl = f"{base_lbl} ({ep_cnt} eps)"
                        else:
                            row_lbl = base_lbl
                        item_btn = Gtk.Button()
                        item_btn.set_relief(Gtk.ReliefStyle.NONE)
                        item_btn.get_style_context().add_class("popover-item")
                        rbox = Gtk.Box(spacing=8)
                        rlbl = Gtk.Label(label=row_lbl, xalign=0)
                        rbox.pack_start(rlbl, True, True, 0)
                        chk = Gtk.Label(label="✓")
                        chk.set_no_show_all(True)
                        rbox.pack_start(chk, False, False, 0)
                        item_btn._chk = chk
                        item_btn.add(rbox)

                        def on_pick_season(_b, n=num, p=spop):
                            p.popdown()
                            self._load_season(slug, n, series)

                        item_btn.connect("clicked", on_pick_season)
                        self._season_buttons[num] = item_btn
                        slist.pack_start(item_btn, False, False, 0)

                    ssc.add(slist)
                    ssc.show_all()
                    spop.add(ssc)
                    season_btn.set_popover(spop)
                else:
                    season_btn.set_sensitive(False)
                    self._season_buttons[seasons[0].get("seasonNumber")] = season_btn

                ep_header.pack_start(season_btn, False, False, 6)

            self._body.pack_start(ep_header, False, False, 0)

            self._episodes_status = Gtk.Label(label="", xalign=0)
            self._episodes_status.get_style_context().add_class("muted")
            self._episodes_status.set_margin_start(48)
            self._episodes_status.set_margin_end(48)
            self._episodes_status.set_margin_bottom(10)
            self._episodes_status.set_no_show_all(True)
            self._episodes_status.hide()
            self._body.pack_start(self._episodes_status, False, False, 0)

            self._episodes_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
            self._episodes_box.set_margin_start(48)
            self._episodes_box.set_margin_end(48)
            self._body.pack_start(self._episodes_box, False, False, 0)
        else:
            self._season_buttons = {}
            self._ep_list_btn = None
            self._ep_grid_btn = None
            self._episodes_status = None
            self._episodes_box = None
            self._episodes_count_lbl = None

        self._related_container = Gtk.Box(
            orientation=Gtk.Orientation.VERTICAL, spacing=0
        )
        self._related_container.set_no_show_all(True)
        self._body.pack_start(self._related_container, False, False, 0)

        self._body.show_all()
        self._refresh_moments()
        self._load_related(slug, "tv_series", series.get("id"), gen)

        if seasons:
            default_num = (series.get("defaultSeason") or {}).get("seasonNumber")
            if default_num not in self._season_buttons:
                default_num = seasons[0].get("seasonNumber")
            self._load_season(slug, default_num, series)

    def _on_ep_view_toggle(self, _btn, mode):
        self._ep_view_mode = mode
        self._sync_ep_toggle_buttons(mode)
        if (
            self._current_season_data is not None
            and self._current_data is not None
            and self._current_season_num is not None
        ):
            self._show_episodes(
                self._current_season_data,
                self._current_data,
                self._current_season_num,
            )

    def _sync_ep_toggle_buttons(self, active_mode):
        if self._ep_list_btn is not None:
            ctx = self._ep_list_btn.get_style_context()
            if active_mode == "list":
                ctx.add_class("active")
            else:
                ctx.remove_class("active")
        if self._ep_grid_btn is not None:
            ctx = self._ep_grid_btn.get_style_context()
            if active_mode == "grid":
                ctx.add_class("active")
            else:
                ctx.remove_class("active")

    def _on_season_clicked(self, _btn, slug, number, series):
        self._load_season(slug, number, series)

    def _load_season(self, slug, number, series):
        self._season_gen += 1
        gen = self._season_gen
        self._current_season_num = number
        self._current_season_data = None
        if self._season_menu_lbl is not None:
            self._season_menu_lbl.set_text(f"Season {number}")
        for num, btn in self._season_buttons.items():
            ctx = btn.get_style_context()
            chk = getattr(btn, "_chk", None)
            if num == number:
                ctx.add_class("active")
                if chk is not None:
                    chk.show()
            else:
                ctx.remove_class("active")
                if chk is not None:
                    chk.hide()

        if self._episodes_count_lbl is not None:
            self._episodes_count_lbl.set_text("")
        if self._episodes_box is not None:
            _clear_box(self._episodes_box)
            for _ in range(3):
                skel = Gtk.Box(spacing=16)
                skel.set_margin_top(8)
                skel.set_margin_bottom(8)
                skel.pack_start(_make_skeleton_block(36, 20), False, False, 0)
                skel.pack_start(_make_skeleton_block(EP_THUMB_W, EP_THUMB_H), False, False, 0)
                txt = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
                txt.set_valign(Gtk.Align.CENTER)
                txt.pack_start(_make_skeleton_block(240, 16), False, False, 0)
                txt.pack_start(_make_skeleton_block(420, 12), False, False, 0)
                skel.pack_start(txt, True, True, 0)
                self._episodes_box.pack_start(skel, False, False, 0)
            self._episodes_box.show_all()
        if self._episodes_status is not None:
            self._episodes_status.set_text(f"Loading Season {number}…")
            self._episodes_status.show()

        def ok(data):
            if gen != self._season_gen:
                return
            self._current_season_data = data
            self._show_episodes(data, series, number)

        def err(msg):
            if gen != self._season_gen:
                return
            if self._episodes_box is not None:
                _clear_box(self._episodes_box)
            if self._episodes_status is not None:
                self._episodes_status.set_text(f"Could not load Season {number}: {msg}")
                self._episodes_status.show()
            self._update_series_play_button()

        self.run_bg(lambda: self.client.season(slug, number), ok, err)

    def _update_series_play_button(self):
        box = self._series_play_box
        if box is None:
            return
        _clear_box(box)

        series_slug = (self._current_data or {}).get("slug") or self._current_slug
        playable = [
            (i, entry)
            for i, entry in enumerate(self._current_playlist)
            if entry.get("has_video", True) and entry.get("content_id")
        ]

        # 1. Scan watch history across ALL seasons for this series.
        best_hist = None
        best_hist_ts = -1
        if series_slug:
            history = store.load_history() or {}
            for entry in history.values():
                if not isinstance(entry, dict):
                    continue
                if entry.get("contentType") != "episode":
                    continue
                if entry.get("seriesSlug") != series_slug:
                    continue
                cid = entry.get("id")
                pos = float(entry.get("position") or 0.0)
                dur = float(entry.get("duration") or 0.0)
                if not cid or dur <= 60 or pos < 15:
                    continue
                if pos / dur >= 0.94 or (dur - pos) <= 45:
                    continue
                ts = int(entry.get("updatedAt") or 0)
                if ts > best_hist_ts:
                    best_hist_ts = ts
                    best_hist = entry

        if best_hist is not None:
            hist_id = best_hist.get("id")
            hist_pos = float(best_hist.get("position") or 0.0)
            sn = best_hist.get("seasonNumber")
            en = best_hist.get("episodeNumber")
            tag = f"S{sn} E{en}" if (sn is not None and en is not None) else ""
            label = f"▶  Continue {tag}".strip()

            match = next(
                ((i, e) for i, e in playable if str(e["content_id"]) == str(hist_id)),
                None,
            )
            btn = Gtk.Button(label=label)
            btn.get_style_context().add_class("nf-play")
            if match is not None:
                m_idx, m_entry = match
                btn.connect(
                    "clicked",
                    lambda _b, e=m_entry, i=m_idx, pl=list(self._current_playlist), ra=hist_pos: self.on_play(
                        e["content_type"],
                        e["content_id"],
                        e["title"],
                        meta=e["meta"],
                        playlist=pl,
                        playlist_index=i,
                        resume_at=ra,
                    ),
                )
            else:
                hist_meta = dict(best_hist)
                hist_title = hist_meta.get("title") or label
                btn.connect(
                    "clicked",
                    lambda _b, eid=hist_id, t=hist_title, m=hist_meta, ra=hist_pos: self.on_play(
                        "episode",
                        eid,
                        t,
                        meta=m,
                        resume_at=ra,
                    ),
                )
            box.pack_start(btn, False, False, 0)
            box.show_all()
            return

        if not playable:
            box.hide()
            return

        # 2. Fall back to first unwatched episode in current season -> first playable episode.
        chosen_idx, chosen_entry = playable[0]
        for i, entry in playable:
            if not store.is_watched("episode", entry["content_id"]):
                chosen_idx, chosen_entry = i, entry
                break

        meta = chosen_entry["meta"]
        sn = meta.get("seasonNumber")
        en = meta.get("episodeNumber")
        tag = f"S{sn} E{en}" if (sn is not None and en is not None) else ""
        label = f"▶  Play {tag}".strip()

        btn = Gtk.Button(label=label)
        btn.get_style_context().add_class("nf-play")
        btn.connect(
            "clicked",
            lambda _b, e=chosen_entry, i=chosen_idx, pl=list(self._current_playlist): self.on_play(
                e["content_type"],
                e["content_id"],
                e["title"],
                meta=e["meta"],
                playlist=pl,
                playlist_index=i,
                resume_at=0.0,
            ),
        )
        box.pack_start(btn, False, False, 0)
        box.show_all()

    def _show_episodes(self, data, series, season_num):
        if self._episodes_box is None:
            return
        if self._episodes_status is not None:
            self._episodes_status.hide()
        _clear_box(self._episodes_box)

        series_title = series.get("title") or series.get("name") or ""
        series_slug = series.get("slug")
        series_poster = series.get("posterPath")
        series_backdrop = series.get("backdropPath")
        season = data.get("season") or {}
        episodes = season.get("episodes") or []

        if self._episodes_count_lbl is not None:
            cnt = len(episodes)
            self._episodes_count_lbl.set_text(
                f"{cnt} Episode{'s' if cnt != 1 else ''}" if cnt else ""
            )

        if not episodes:
            self._current_playlist = []
            self._update_series_play_button()
            if self._episodes_status is not None:
                self._episodes_status.set_text("No episodes available in this season yet.")
                self._episodes_status.show()
            return

        playlist = []
        for ep in episodes:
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
        self._current_playlist = playlist
        self._update_series_play_button()

        # Auto-select grid mode for long seasons unless user explicitly chose a mode
        if self._ep_view_mode in ("list", "grid"):
            mode = self._ep_view_mode
        else:
            mode = "grid" if len(episodes) >= GRID_AUTO_THRESHOLD else "list"
        self._sync_ep_toggle_buttons(mode)

        if mode == "grid":
            self._render_episodes_grid(episodes, playlist)
        else:
            self._render_episodes_list(
                episodes,
                playlist,
                series_backdrop,
                series_poster,
                series_slug=series_slug,
                season_num=season_num,
            )

        self._episodes_box.show_all()

    def _render_episodes_grid(self, episodes, playlist):
        flow = Gtk.FlowBox()
        flow.set_selection_mode(Gtk.SelectionMode.NONE)
        flow.set_homogeneous(True)
        flow.set_min_children_per_line(8)
        flow.set_max_children_per_line(16)
        flow.set_column_spacing(8)
        flow.set_row_spacing(8)
        flow.set_valign(Gtk.Align.START)

        for idx, (ep, entry) in enumerate(zip(episodes, playlist)):
            ep_id = ep.get("id")
            has_video = bool(ep_id) and ep.get("hasVideo", True)
            saved = store.get_progress("episode", ep_id) if ep_id else None
            watched = bool(ep_id) and store.is_watched("episode", ep_id)
            ep_num = ep.get("episodeNumber")
            num_txt = str(ep_num if ep_num is not None else idx + 1)
            ep_name = ep.get("name") or f"Episode {num_txt}"

            btn = Gtk.Button(label=f"{num_txt} ✓" if watched else num_txt)
            btn.get_style_context().add_class("ep-grid-btn")
            btn.set_size_request(48, 42)

            if not has_video:
                btn.set_tooltip_text("Coming soon")
                btn.set_sensitive(False)
            else:
                if watched:
                    btn.get_style_context().add_class("watched")
                if saved:
                    btn.get_style_context().add_class("in-progress")
                rt = imaging.format_runtime(ep.get("runtime"))
                head = f"E{num_txt} · {ep_name}"
                if rt:
                    head = f"{head} ({rt})"
                tip_lines = [head]
                ov_text = (ep.get("overview") or "").strip()
                if ov_text:
                    tip_lines.append(ov_text[:140])
                if watched:
                    tip_lines.append("Watched")
                if saved:
                    tip_lines.append(f"Resume {imaging.fmt_time(saved['position'])}")
                btn.set_tooltip_text("\n".join(tip_lines))

                resume_at = float(saved["position"]) if saved else 0.0
                btn.connect(
                    "clicked",
                    lambda _b, e=entry, i=idx, pl=playlist, ra=resume_at: self.on_play(
                        e["content_type"],
                        e["content_id"],
                        e["title"],
                        meta=e["meta"],
                        playlist=pl,
                        playlist_index=i,
                        resume_at=ra,
                    ),
                )
            flow.add(btn)

        self._episodes_box.pack_start(flow, False, False, 0)

    def _render_episodes_list(
        self,
        episodes,
        playlist,
        series_backdrop,
        series_poster,
        series_slug=None,
        season_num=None,
    ):
        for idx, (ep, entry) in enumerate(zip(episodes, playlist)):
            ep_id = ep.get("id")
            has_video = bool(ep_id) and ep.get("hasVideo", True)
            saved = store.get_progress("episode", ep_id) if ep_id else None
            watched = bool(ep_id) and store.is_watched("episode", ep_id)

            row_wrap = Gtk.Box(spacing=6)

            row_btn = Gtk.Button()
            row_btn.get_style_context().add_class("nf-episode")
            if watched:
                row_btn.get_style_context().add_class("watched")

            hbox = Gtk.Box(spacing=18)

            # Episode index number
            ep_num = ep.get("episodeNumber")
            index_lbl = Gtk.Label(label=str(ep_num if ep_num is not None else idx + 1))
            index_lbl.get_style_context().add_class("ep-index")
            index_lbl.set_size_request(36, -1)
            index_lbl.set_valign(Gtk.Align.CENTER)
            index_lbl.set_halign(Gtk.Align.CENTER)
            hbox.pack_start(index_lbl, False, False, 0)

            # 16:9 thumbnail with play glyph / SOON badge / progress bar
            img_overlay = Gtk.Overlay()
            img_overlay.set_valign(Gtk.Align.CENTER)
            thumb = Gtk.Image()
            thumb.set_size_request(EP_THUMB_W, EP_THUMB_H)
            thumb.get_style_context().add_class("skeleton-box")
            img_overlay.add(thumb)

            if has_video:
                play_glyph = Gtk.Label(label="▶")
                play_glyph.get_style_context().add_class("ep-play-glyph")
                play_glyph.set_halign(Gtk.Align.CENTER)
                play_glyph.set_valign(Gtk.Align.CENTER)
                img_overlay.add_overlay(play_glyph)
                img_overlay.set_overlay_pass_through(play_glyph, True)
            else:
                soon = Gtk.Label(label="SOON")
                soon.get_style_context().add_class("badge-soon")
                soon.set_halign(Gtk.Align.START)
                soon.set_valign(Gtk.Align.START)
                soon.set_margin_top(6)
                soon.set_margin_start(6)
                img_overlay.add_overlay(soon)

            if saved:
                pos = float(saved.get("position") or 0)
                dur = max(1.0, float(saved.get("duration") or 1))
                pbar = imaging.make_progress_bar(pos / dur, EP_THUMB_W - 16)
                pbar.set_valign(Gtk.Align.END)
                pbar.set_halign(Gtk.Align.CENTER)
                pbar.set_margin_bottom(6)
                img_overlay.add_overlay(pbar)

            hbox.pack_start(img_overlay, False, False, 0)

            # Episode text details
            vbox = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
            vbox.set_valign(Gtk.Align.CENTER)

            top_line = Gtk.Box(spacing=12)
            ep_title = Gtk.Label(
                label=ep.get("name") or f"Episode {ep_num or idx + 1}",
                xalign=0,
            )
            ep_title.get_style_context().add_class("ep-title")
            ep_title.set_ellipsize(Pango.EllipsizeMode.END)
            top_line.pack_start(ep_title, True, True, 0)

            if watched:
                wb = Gtk.Label(label="✓ Watched")
                wb.get_style_context().add_class("ep-watched-badge")
                wb.set_valign(Gtk.Align.CENTER)
                top_line.pack_start(wb, False, False, 0)

            rt = imaging.format_runtime(ep.get("runtime"))
            if rt:
                rt_lbl = Gtk.Label(label=rt, xalign=1)
                rt_lbl.get_style_context().add_class("ep-runtime")
                top_line.pack_start(rt_lbl, False, False, 0)
            vbox.pack_start(top_line, False, False, 0)

            # Micro meta row (air date, rating, resume marker)
            micro = Gtk.Box(spacing=10)
            air = ep.get("airDate")
            if air:
                al = Gtk.Label(label=str(air)[:10], xalign=0)
                al.get_style_context().add_class("meta-text")
                micro.pack_start(al, False, False, 0)
            rating = imaging.format_rating(ep.get("voteAverage"))
            if rating:
                rl = Gtk.Label(label=f"★ {rating}", xalign=0)
                rl.get_style_context().add_class("meta-text")
                micro.pack_start(rl, False, False, 0)
            if saved:
                res_lbl = Gtk.Label(
                    label=f"Resume {imaging.fmt_time(saved['position'])}", xalign=0
                )
                res_lbl.get_style_context().add_class("match-score")
                micro.pack_start(res_lbl, False, False, 0)
            if micro.get_children():
                vbox.pack_start(micro, False, False, 0)

            ov_text = (ep.get("overview") or "").strip()
            if ov_text:
                ov = Gtk.Label(label=ov_text, xalign=0)
                ov.get_style_context().add_class("ep-overview")
                ov.set_line_wrap(True)
                ov.set_lines(2)
                ov.set_ellipsize(Pango.EllipsizeMode.END)
                vbox.pack_start(ov, False, False, 0)

            hbox.pack_start(vbox, True, True, 0)
            row_btn.add(hbox)

            if has_video:
                resume_at = float(saved["position"]) if saved else 0.0
                row_btn.connect(
                    "clicked",
                    lambda _b, e=entry, i=idx, pl=playlist, ra=resume_at: self.on_play(
                        e["content_type"],
                        e["content_id"],
                        e["title"],
                        meta=e["meta"],
                        playlist=pl,
                        playlist_index=i,
                        resume_at=ra,
                    ),
                )
            else:
                row_btn.set_sensitive(False)

            row_wrap.pack_start(row_btn, True, True, 0)

            # Right-side manual watched toggle button (sibling, never nested in row_btn)
            watch_btn = Gtk.Button(label="✓" if watched else "○")
            watch_btn.get_style_context().add_class("ep-watch-toggle")
            if watched:
                watch_btn.get_style_context().add_class("watched")
            watch_btn.set_valign(Gtk.Align.CENTER)
            watch_btn.set_tooltip_text(
                "Mark as unwatched" if watched else "Mark as watched"
            )
            if ep_id and has_video:
                def on_toggle_watched(_b, eid=ep_id, sslug=series_slug, snum=season_num, enum=ep_num):
                    store.toggle_watched(
                        "episode",
                        eid,
                        series_slug=sslug,
                        season_number=snum,
                        episode_number=enum,
                    )
                    if (
                        self._current_season_data is not None
                        and self._current_data is not None
                        and self._current_season_num is not None
                    ):
                        self._show_episodes(
                            self._current_season_data,
                            self._current_data,
                            self._current_season_num,
                        )
                    else:
                        self._update_series_play_button()

                watch_btn.connect("clicked", on_toggle_watched)
            else:
                watch_btn.set_sensitive(False)
            row_wrap.pack_start(watch_btn, False, False, 0)

            still = ep.get("stillPath") or series_backdrop or series_poster
            imaging.load_card_image(
                still,
                EP_THUMB_W,
                EP_THUMB_H,
                lambda pix, im=thumb: im.set_from_pixbuf(pix) if pix else None,
                size=imaging.TMDB_STILL,
                radius=6,
                bottom_fade=False,
                widget=thumb,
            )
            self._episodes_box.pack_start(row_wrap, False, False, 0)

    # --- more like this (real API endpoint, zero 404 collection bugs) ----

    def _show_related_skeleton(self, container):
        _clear_box(container)
        container.pack_start(_make_divider(), False, False, 0)

        heading = Gtk.Label(label="More Like This", xalign=0)
        heading.get_style_context().add_class("row-title")
        heading.set_margin_start(48)
        heading.set_margin_end(48)
        heading.set_margin_bottom(14)
        container.pack_start(heading, False, False, 0)

        flow = Gtk.FlowBox()
        flow.set_valign(Gtk.Align.START)
        flow.set_halign(Gtk.Align.FILL)
        flow.set_selection_mode(Gtk.SelectionMode.NONE)
        flow.set_homogeneous(True)
        flow.set_column_spacing(16)
        flow.set_row_spacing(22)
        flow.set_min_children_per_line(3)
        flow.set_max_children_per_line(8)
        flow.set_margin_start(44)
        flow.set_margin_end(44)

        for _ in range(6):
            sk = _make_skeleton_block(SIMILAR_W, SIMILAR_H)
            sk.set_halign(Gtk.Align.CENTER)
            sk.set_hexpand(False)
            flow.add(sk)

        container.pack_start(flow, False, False, 0)
        container.show_all()
        container.show()

    def _load_related(self, slug, content_type, current_id, gen):
        container = self._related_container
        if container is None or not slug:
            if container is not None:
                container.hide()
            return

        self._show_related_skeleton(container)

        def fetch():
            if content_type == "tv_series":
                return self.client.series_related(slug)
            return self.client.movie_related(slug)

        def ok(res):
            if gen != self._detail_gen or container is not self._related_container:
                return
            items = _normalize_related_items(res, content_type, slug, current_id)
            if not items:
                _clear_box(container)
                container.hide()
                return
            self._render_related(container, items)

        def err(_msg):
            if gen != self._detail_gen or container is not self._related_container:
                return
            _clear_box(container)
            container.hide()

        self.run_bg(fetch, ok, err)

    def _render_related(self, container, items):
        _clear_box(container)
        container.pack_start(_make_divider(), False, False, 0)

        heading = Gtk.Label(label="More Like This", xalign=0)
        heading.get_style_context().add_class("row-title")
        heading.set_margin_start(48)
        heading.set_margin_end(48)
        heading.set_margin_bottom(14)
        container.pack_start(heading, False, False, 0)

        flow = Gtk.FlowBox()
        flow.set_valign(Gtk.Align.START)
        flow.set_halign(Gtk.Align.FILL)
        flow.set_selection_mode(Gtk.SelectionMode.NONE)
        flow.set_homogeneous(True)
        flow.set_column_spacing(16)
        flow.set_row_spacing(22)
        flow.set_min_children_per_line(3)
        flow.set_max_children_per_line(8)
        flow.set_margin_start(44)
        flow.set_margin_end(44)

        for it in items[:18]:
            card = self._make_similar_card(it)
            if card:
                flow.add(card)

        container.pack_start(flow, False, False, 0)
        container.show_all()
        container.show()

    def _make_similar_card(self, item):
        slug = item.get("slug")
        title = item.get("title") or item.get("name") or ""
        ctype = item.get("contentType") or "movie"
        if not slug or not title:
            return None

        poster = item.get("posterPath") or item.get("backdropPath")
        quality = imaging.short_quality(item.get("quality"))
        rating = imaging.format_rating(item.get("voteAverage"))
        year = imaging.format_year(item.get("releaseDate") or item.get("firstAirDate"))
        has_video = item.get("hasVideo", True)

        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        box.set_halign(Gtk.Align.CENTER)
        box.set_hexpand(False)

        img_box = Gtk.Overlay()
        img_box.get_style_context().add_class("card-img-box")
        img_box.set_size_request(SIMILAR_W, SIMILAR_H)
        img_box.set_halign(Gtk.Align.CENTER)
        img_box.set_hexpand(False)
        image = Gtk.Image()
        image.set_size_request(SIMILAR_W, SIMILAR_H)
        image.get_style_context().add_class("skeleton-box")
        img_box.add(image)

        if has_video is False:
            soon = Gtk.Label(label="SOON")
            soon.get_style_context().add_class("badge-soon")
            soon.set_halign(Gtk.Align.START)
            soon.set_valign(Gtk.Align.START)
            soon.set_margin_top(6)
            soon.set_margin_start(6)
            img_box.add_overlay(soon)
        elif quality:
            qb = Gtk.Label(label=quality)
            qb.get_style_context().add_class("badge-hd")
            qb.set_halign(Gtk.Align.START)
            qb.set_valign(Gtk.Align.START)
            qb.set_margin_top(6)
            qb.set_margin_start(6)
            img_box.add_overlay(qb)

        if rating:
            rb = Gtk.Label(label=f"★ {rating}")
            rb.get_style_context().add_class("badge-rating")
            rb.set_halign(Gtk.Align.END)
            rb.set_valign(Gtk.Align.START)
            rb.set_margin_top(6)
            rb.set_margin_end(6)
            img_box.add_overlay(rb)

        box.pack_start(img_box, False, False, 0)

        t_lbl = Gtk.Label(label=title, xalign=0)
        t_lbl.get_style_context().add_class("card-title")
        t_lbl.set_line_wrap(True)
        t_lbl.set_lines(2)
        t_lbl.set_ellipsize(Pango.EllipsizeMode.END)
        t_lbl.set_size_request(SIMILAR_W, -1)
        box.pack_start(t_lbl, False, False, 0)

        sub_parts = []
        if year:
            sub_parts.append(year)
        sub_parts.append("Series" if ctype == "tv_series" else "Movie")
        s_lbl = Gtk.Label(label=" · ".join(sub_parts), xalign=0)
        s_lbl.get_style_context().add_class("card-sub")
        s_lbl.set_ellipsize(Pango.EllipsizeMode.END)
        s_lbl.set_size_request(SIMILAR_W, -1)
        box.pack_start(s_lbl, False, False, 0)

        btn = Gtk.Button()
        btn.get_style_context().add_class("nf-card")
        btn.set_valign(Gtk.Align.START)
        btn.set_halign(Gtk.Align.CENTER)
        btn.set_hexpand(False)
        btn.set_tooltip_text(title)
        btn.add(box)

        if ctype == "tv_series":
            btn.connect("clicked", lambda _b, s=slug: self.on_open_series(s))
        else:
            btn.connect("clicked", lambda _b, s=slug: self.on_open_movie(s))

        imaging.load_card_image(
            poster,
            SIMILAR_W,
            SIMILAR_H,
            lambda pix, im=image: im.set_from_pixbuf(pix) if pix else None,
            size=imaging.TMDB_POSTER,
            radius=6,
            bottom_fade=True,
            widget=image,
        )
        return btn
