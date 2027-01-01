"""Dark-themed Settings and Keyboard Shortcuts modal dialogs."""

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

from . import imaging, store

_HWDEC_OPTIONS = [
    ("auto", "Auto"),
    ("vaapi", "VA-API"),
    ("vaapi-copy", "VA-API Copy"),
    ("auto-safe", "Auto-Safe"),
    ("no", "Software"),
]

_QUALITY_OPTIONS = [
    ("720", "720p (Recommended)"),
    ("480", "480p"),
    ("360", "360p"),
    ("0", "Auto / Max"),
]

_SKIP_INTRO_OPTIONS = [
    ("0", "Off"),
    ("60", "60s"),
    ("85", "85s (Default)"),
    ("90", "90s"),
]

_SKIP_OUTRO_OPTIONS = [
    ("0", "Off"),
    ("60", "Last 60s"),
    ("90", "Last 90s (Default)"),
    ("120", "Last 120s"),
]

_SUB_LANG_OPTIONS = [
    ("id", "Indonesian"),
    ("en", "English"),
    ("off", "Off"),
]

_AUDIO_LANG_OPTIONS = [
    ("en", "English"),
    ("id", "Indonesian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
]

_SUB_STYLE_OPTIONS = [
    ("strip", "Strip / Preserve ASS"),
    ("force", "Force Uniform Style"),
    ("no", "Unmodified"),
]

_SHORTCUT_GROUPS = [
    (
        "Browse & Navigation",
        [
            ("Ctrl+K / /", "Search catalog"),
            ("Alt+← / Mouse Back", "Navigate back"),
            ("F5 / Ctrl+R", "Refresh current view"),
            ("? / Ctrl+/", "Show keyboard shortcuts"),
            ("Ctrl+,", "Open settings"),
            ("Ctrl+Q", "Quit application"),
        ],
    ),
    (
        "Player",
        [
            ("Space", "Play / Pause"),
            ("← / →", "Seek backward / forward (10s)"),
            ("↑ / ↓", "Volume up / down"),
            ("M", "Mute / Unmute"),
            ("E", "Toggle Episodes drawer (switch episode / season)"),
            ("S", "Skip Intro"),
            ("N", "Skip Outro / Next Episode"),
            ("A", "Toggle Auto-Next Episode (ON / OFF)"),
            ("B", "Bookmark current scene"),
            ("F11 / F", "Toggle fullscreen"),
            ("Esc", "Close Episodes drawer / exit fullscreen / go back"),
        ],
    ),
]


def _format_cache_stats():
    count, total_bytes = imaging.get_poster_cache_stats()
    mb = total_bytes / (1024.0 * 1024.0)
    unit = "file" if count == 1 else "files"
    return f"{count} {unit} · {mb:.1f} MB"


def _make_card(heading_text):
    card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
    card.get_style_context().add_class("settings-card")

    heading = Gtk.Label(label=heading_text, xalign=0)
    heading.get_style_context().add_class("settings-heading")
    card.pack_start(heading, False, False, 0)
    return card


def _make_setting_row(label_text, desc_text, control):
    row = Gtk.Box(spacing=16)
    row.set_margin_top(2)
    row.set_margin_bottom(2)

    txt = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
    txt.set_valign(Gtk.Align.CENTER)

    lbl = Gtk.Label(label=label_text, xalign=0)
    lbl.get_style_context().add_class("settings-label")
    txt.pack_start(lbl, False, False, 0)

    if desc_text:
        desc = Gtk.Label(label=desc_text, xalign=0)
        desc.get_style_context().add_class("settings-desc")
        desc.set_line_wrap(True)
        txt.pack_start(desc, False, False, 0)

    row.pack_start(txt, True, True, 0)
    control.set_valign(Gtk.Align.CENTER)
    control.set_halign(Gtk.Align.END)
    row.pack_start(control, False, False, 0)
    return row


def _make_combo(options):
    combo = Gtk.ComboBoxText()
    for opt_id, opt_label in options:
        combo.append(str(opt_id), opt_label)
    combo.set_size_request(196, -1)
    return combo


def _set_combo_value(combo, options, value):
    target = str(value)
    valid_ids = {str(opt_id) for opt_id, _ in options}
    if target not in valid_ids:
        target = str(options[0][0])
    combo.set_active_id(target)


def _make_json_filter():
    flt = Gtk.FileFilter()
    flt.set_name("JSON backup (*.json)")
    flt.add_pattern("*.json")
    flt.add_mime_type("application/json")
    return flt


def show_settings_dialog(parent_window, on_settings_changed=None):
    """Display the modal Settings & Guest Backup dialog."""
    dialog = Gtk.Dialog(
        title="Settings",
        transient_for=parent_window,
        modal=True,
        destroy_with_parent=True,
    )
    dialog.get_style_context().add_class("settings-dialog")
    dialog.set_default_size(540, 620)
    dialog.set_border_width(0)
    dialog.add_button("Close", Gtk.ResponseType.CLOSE)

    content_area = dialog.get_content_area()
    content_area.set_spacing(0)

    scroll = Gtk.ScrolledWindow()
    scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
    scroll.set_hexpand(True)
    scroll.set_vexpand(True)

    body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16)
    body.set_margin_start(20)
    body.set_margin_end(20)
    body.set_margin_top(18)
    body.set_margin_bottom(18)

    # Status confirmation banner (hidden until an action occurs)
    status_box = Gtk.Box(spacing=10)
    status_box.get_style_context().add_class("callout-card")
    status_box.set_no_show_all(True)
    status_lbl = Gtk.Label(label="", xalign=0)
    status_lbl.get_style_context().add_class("settings-label")
    status_lbl.set_line_wrap(True)
    status_box.pack_start(status_lbl, True, True, 0)
    status_box.hide()
    body.pack_start(status_box, False, False, 0)

    def show_status(msg):
        status_lbl.set_text(msg)
        status_lbl.show()
        status_box.show()

    def notify_changed():
        if callable(on_settings_changed):
            on_settings_changed()

    syncing = {"active": False}

    def apply_setting(key, value):
        if syncing["active"]:
            return
        store.update_setting(key, value)
        notify_changed()

    # --- Section 1: Playback ---
    playback_card = _make_card("Playback")

    hwdec_combo = _make_combo(_HWDEC_OPTIONS)
    hwdec_combo.connect(
        "changed",
        lambda c: apply_setting("hwdec", c.get_active_id()) if c.get_active_id() else None,
    )
    playback_card.pack_start(
        _make_setting_row(
            "Hardware Decoding",
            "GPU video acceleration mode for mpv playback",
            hwdec_combo,
        ),
        False,
        False,
        0,
    )

    quality_combo = _make_combo(_QUALITY_OPTIONS)
    quality_combo.connect(
        "changed",
        lambda c: apply_setting("max_quality", int(c.get_active_id()))
        if c.get_active_id() is not None
        else None,
    )
    playback_card.pack_start(
        _make_setting_row(
            "Preferred Max Quality",
            "Limit maximum stream resolution to save bandwidth or CPU",
            quality_combo,
        ),
        False,
        False,
        0,
    )

    volume_boost_sw = Gtk.Switch()
    volume_boost_sw.connect(
        "notify::active",
        lambda sw, _p: apply_setting("volume_boost", bool(sw.get_active())),
    )
    playback_card.pack_start(
        _make_setting_row(
            "Volume Boost (+6 dB)",
            "Boost quieter movies and streams above normal loudness",
            volume_boost_sw,
        ),
        False,
        False,
        0,
    )

    autoplay_sw = Gtk.Switch()
    autoplay_sw.connect(
        "notify::active",
        lambda sw, _p: apply_setting("autoplay_next", bool(sw.get_active())),
    )
    playback_card.pack_start(
        _make_setting_row(
            "Autoplay Next Episode",
            "Automatically start the next episode when one finishes",
            autoplay_sw,
        ),
        False,
        False,
        0,
    )

    skip_intro_combo = _make_combo(_SKIP_INTRO_OPTIONS)
    skip_intro_combo.connect(
        "changed",
        lambda c: apply_setting("skip_intro_secs", int(c.get_active_id()))
        if c.get_active_id() is not None
        else None,
    )
    playback_card.pack_start(
        _make_setting_row(
            "Skip Intro Fallback",
            "Jump length when a stream has no embedded intro chapter",
            skip_intro_combo,
        ),
        False,
        False,
        0,
    )

    skip_outro_combo = _make_combo(_SKIP_OUTRO_OPTIONS)
    skip_outro_combo.connect(
        "changed",
        lambda c: apply_setting("skip_outro_secs", int(c.get_active_id()))
        if c.get_active_id() is not None
        else None,
    )
    playback_card.pack_start(
        _make_setting_row(
            "Skip Outro Window",
            "Show Skip Outro near episode end when no outro chapter exists",
            skip_outro_combo,
        ),
        False,
        False,
        0,
    )

    body.pack_start(playback_card, False, False, 0)

    # --- Section 2: Subtitles & Audio ---
    subs_card = _make_card("Subtitles & Audio")

    sub_lang_combo = _make_combo(_SUB_LANG_OPTIONS)
    sub_lang_combo.connect(
        "changed",
        lambda c: apply_setting("sub_lang", c.get_active_id()) if c.get_active_id() else None,
    )
    subs_card.pack_start(
        _make_setting_row(
            "Preferred Subtitle Language",
            "Automatically select this subtitle track when available",
            sub_lang_combo,
        ),
        False,
        False,
        0,
    )

    audio_lang_combo = _make_combo(_AUDIO_LANG_OPTIONS)
    audio_lang_combo.connect(
        "changed",
        lambda c: apply_setting("audio_lang", c.get_active_id()) if c.get_active_id() else None,
    )
    subs_card.pack_start(
        _make_setting_row(
            "Preferred Audio Language",
            "Preferred soundtrack language for multi-audio releases",
            audio_lang_combo,
        ),
        False,
        False,
        0,
    )

    sub_style_combo = _make_combo(_SUB_STYLE_OPTIONS)
    sub_style_combo.connect(
        "changed",
        lambda c: apply_setting("sub_ass_override", c.get_active_id())
        if c.get_active_id()
        else None,
    )
    subs_card.pack_start(
        _make_setting_row(
            "Subtitle Styling",
            "Control how embedded ASS subtitle styling is rendered",
            sub_style_combo,
        ),
        False,
        False,
        0,
    )

    body.pack_start(subs_card, False, False, 0)

    # --- Section 3: Storage & Guest Backup ---
    storage_card = _make_card("Storage & Guest Backup")

    cache_stats_lbl = Gtk.Label(label=_format_cache_stats(), xalign=0)
    cache_stats_lbl.get_style_context().add_class("settings-desc")

    clear_cache_btn = Gtk.Button(label="Clear Cache")

    def on_clear_cache(_btn):
        removed = imaging.clear_poster_cache()
        cache_stats_lbl.set_text(_format_cache_stats())
        unit = "file" if removed == 1 else "files"
        show_status(f"Cleared {removed} cached poster {unit}.")

    clear_cache_btn.connect("clicked", on_clear_cache)

    cache_row = Gtk.Box(spacing=16)
    cache_txt = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
    cache_title = Gtk.Label(label="Poster Cache", xalign=0)
    cache_title.get_style_context().add_class("settings-label")
    cache_txt.pack_start(cache_title, False, False, 0)
    cache_txt.pack_start(cache_stats_lbl, False, False, 0)
    cache_row.pack_start(cache_txt, True, True, 0)
    clear_cache_btn.set_valign(Gtk.Align.CENTER)
    cache_row.pack_start(clear_cache_btn, False, False, 0)
    storage_card.pack_start(cache_row, False, False, 0)

    sep = Gtk.Separator(orientation=Gtk.Orientation.HORIZONTAL)
    storage_card.pack_start(sep, False, False, 0)

    backup_desc = Gtk.Label(
        label="Back up or restore your watch history, watched badges, bookmarks, and saved scenes.",
        xalign=0,
    )
    backup_desc.get_style_context().add_class("settings-desc")
    backup_desc.set_line_wrap(True)
    storage_card.pack_start(backup_desc, False, False, 0)

    backup_btns = Gtk.Box(spacing=10)

    export_btn = Gtk.Button(label="Export Library (.json)")

    def on_export(_btn):
        chooser = Gtk.FileChooserDialog(
            title="Export Library Bundle",
            parent=dialog,
            action=Gtk.FileChooserAction.SAVE,
        )
        chooser.add_buttons(
            Gtk.STOCK_CANCEL,
            Gtk.ResponseType.CANCEL,
            "Export",
            Gtk.ResponseType.ACCEPT,
        )
        chooser.set_do_overwrite_confirmation(True)
        chooser.set_current_name("idlix-library-backup.json")
        chooser.add_filter(_make_json_filter())
        resp = chooser.run()
        path = chooser.get_filename()
        chooser.destroy()
        if resp != Gtk.ResponseType.ACCEPT or not path:
            return
        if not path.lower().endswith(".json"):
            path += ".json"
        try:
            store.export_library_bundle(path)
            show_status(f"Exported library backup to {path}")
        except Exception as exc:
            show_status(f"Export failed: {exc}")

    export_btn.connect("clicked", on_export)
    backup_btns.pack_start(export_btn, False, False, 0)

    import_btn = Gtk.Button(label="Import Library (.json)")

    def on_import(_btn):
        chooser = Gtk.FileChooserDialog(
            title="Import Library Bundle",
            parent=dialog,
            action=Gtk.FileChooserAction.OPEN,
        )
        chooser.add_buttons(
            Gtk.STOCK_CANCEL,
            Gtk.ResponseType.CANCEL,
            "Import",
            Gtk.ResponseType.ACCEPT,
        )
        chooser.add_filter(_make_json_filter())
        resp = chooser.run()
        path = chooser.get_filename()
        chooser.destroy()
        if resp != Gtk.ResponseType.ACCEPT or not path:
            return
        try:
            store.import_library_bundle(path)
            sync_controls(store.load_settings())
            cache_stats_lbl.set_text(_format_cache_stats())
            show_status(f"Imported library backup from {path}")
            notify_changed()
        except Exception as exc:
            show_status(f"Import failed: {exc}")

    import_btn.connect("clicked", on_import)
    backup_btns.pack_start(import_btn, False, False, 0)

    storage_card.pack_start(backup_btns, False, False, 0)

    reset_row = Gtk.Box(spacing=16)
    reset_row.set_margin_top(6)
    reset_spacer = Gtk.Box()
    reset_row.pack_start(reset_spacer, True, True, 0)
    reset_btn = Gtk.Button(label="Reset Defaults")

    def on_reset(_btn):
        defaults = store.reset_settings()
        sync_controls(defaults)
        show_status("All settings reset to defaults.")
        notify_changed()

    reset_btn.connect("clicked", on_reset)
    reset_row.pack_start(reset_btn, False, False, 0)
    storage_card.pack_start(reset_row, False, False, 0)

    body.pack_start(storage_card, False, False, 0)

    def sync_controls(settings):
        if not isinstance(settings, dict):
            settings = {}
        syncing["active"] = True
        try:
            _set_combo_value(hwdec_combo, _HWDEC_OPTIONS, settings.get("hwdec", "auto"))
            _set_combo_value(
                quality_combo, _QUALITY_OPTIONS, settings.get("max_quality", 720)
            )
            volume_boost_sw.set_active(bool(settings.get("volume_boost", False)))
            autoplay_sw.set_active(bool(settings.get("autoplay_next", True)))
            _set_combo_value(
                skip_intro_combo,
                _SKIP_INTRO_OPTIONS,
                settings.get("skip_intro_secs", 85),
            )
            _set_combo_value(
                skip_outro_combo,
                _SKIP_OUTRO_OPTIONS,
                settings.get("skip_outro_secs", 90),
            )
            _set_combo_value(
                sub_lang_combo, _SUB_LANG_OPTIONS, settings.get("sub_lang", "id")
            )
            _set_combo_value(
                audio_lang_combo, _AUDIO_LANG_OPTIONS, settings.get("audio_lang", "en")
            )
            _set_combo_value(
                sub_style_combo,
                _SUB_STYLE_OPTIONS,
                settings.get("sub_ass_override", "strip"),
            )
        finally:
            syncing["active"] = False

    sync_controls(store.load_settings())

    scroll.add(body)
    content_area.pack_start(scroll, True, True, 0)

    dialog.show_all()
    dialog.run()
    dialog.destroy()


def show_shortcuts_dialog(parent_window):
    """Display the modal Keyboard Shortcuts reference dialog."""
    dialog = Gtk.Dialog(
        title="Keyboard Shortcuts",
        transient_for=parent_window,
        modal=True,
        destroy_with_parent=True,
    )
    dialog.get_style_context().add_class("settings-dialog")
    dialog.set_default_size(500, 580)
    dialog.set_border_width(0)
    dialog.add_button("Close", Gtk.ResponseType.CLOSE)

    content_area = dialog.get_content_area()
    content_area.set_spacing(0)

    scroll = Gtk.ScrolledWindow()
    scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
    scroll.set_hexpand(True)
    scroll.set_vexpand(True)

    body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16)
    body.set_margin_start(20)
    body.set_margin_end(20)
    body.set_margin_top(18)
    body.set_margin_bottom(18)

    for group_title, items in _SHORTCUT_GROUPS:
        card = _make_card(group_title)
        for keys, desc in items:
            row = Gtk.Box(spacing=16)
            row.get_style_context().add_class("shortcut-row")

            desc_lbl = Gtk.Label(label=desc, xalign=0)
            desc_lbl.get_style_context().add_class("settings-label")
            desc_lbl.set_valign(Gtk.Align.CENTER)
            row.pack_start(desc_lbl, True, True, 0)

            key_lbl = Gtk.Label(label=keys)
            key_lbl.get_style_context().add_class("shortcut-key")
            key_lbl.set_valign(Gtk.Align.CENTER)
            key_lbl.set_halign(Gtk.Align.END)
            row.pack_start(key_lbl, False, False, 0)

            card.pack_start(row, False, False, 0)
        body.pack_start(card, False, False, 0)

    scroll.add(body)
    content_area.pack_start(scroll, True, True, 0)

    dialog.show_all()
    dialog.run()
    dialog.destroy()
