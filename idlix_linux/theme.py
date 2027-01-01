"""Authentic Netflix-inspired GTK3 theme, font registration, and color palette."""

import ctypes
import os

from .imaging import FONT_DIR

IDLIX_RED = "#D50032"
IDLIX_RED_HOVER = "#EE1749"
NETFLIX_RED = IDLIX_RED
BG = "#141414"
SURFACE = "#181818"
SURFACE_2 = "#232323"
BORDER = "#2F2F2F"
TEXT = "#FFFFFF"
TEXT_2 = "#D2D2D2"
MUTED = "#8C8C8C"
MATCH_GREEN = "#46D369"


def register_fonts():
    """Make the bundled Plus Jakarta Sans weights available to Pango."""
    if not os.path.isdir(FONT_DIR):
        return
    try:
        fc = ctypes.CDLL("libfontconfig.so.1")
        fc.FcConfigAppFontAddFile.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
        fc.FcConfigAppFontAddFile.restype = ctypes.c_int
        for name in os.listdir(FONT_DIR):
            if name.lower().endswith(".ttf"):
                fc.FcConfigAppFontAddFile(None, os.path.join(FONT_DIR, name).encode())
    except Exception:
        pass


def css():
    """Return a GTK3-valid Netflix-style stylesheet."""
    return f"""
    * {{
        font-family: "Plus Jakarta Sans", "Cantarell", sans-serif;
    }}

    window {{
        background: {BG};
        color: {TEXT};
    }}

    scrolledwindow,
    viewport {{
        background: transparent;
        border: none;
    }}

    .page {{
        background: {BG};
    }}

    /* --- top navigation bar ------------------------------------------------ */

    .topbar {{
        background-image: linear-gradient(
            to bottom,
            rgba(0, 0, 0, 0.86) 0%,
            rgba(0, 0, 0, 0.56) 62%,
            rgba(0, 0, 0, 0.0) 100%
        );
        background-color: transparent;
        padding: 12px 32px;
        border: none;
    }}

    .topbar-detail {{
        background-color: rgba(20, 20, 20, 0.94);
        border-bottom: 1px solid rgba(255, 255, 255, 0.08);
        padding: 12px 32px;
    }}

    .topbar.scrolled {{
        background-color: rgba(20, 20, 20, 0.96);
        background-image: none;
        border-bottom: 1px solid rgba(255, 255, 255, 0.08);
    }}

    .netflix-brand {{
        color: {NETFLIX_RED};
        background: transparent;
        border: none;
        padding: 2px 6px 2px 0;
        font-size: 24px;
        font-weight: 800;
        letter-spacing: 0.08em;
        box-shadow: none;
    }}

    .netflix-brand:hover {{
        background: transparent;
        color: {IDLIX_RED_HOVER};
    }}

    .netflix-brand:focus {{
        outline: none;
    }}

    .nav-tab {{
        background: transparent;
        border: none;
        border-bottom: 2px solid transparent;
        box-shadow: none;
        color: {TEXT_2};
        font-size: 13.5px;
        font-weight: 500;
        padding: 7px 12px 6px 12px;
        border-radius: 0;
        transition: color 140ms ease, border-color 140ms ease;
    }}

    .nav-tab:hover {{
        background: transparent;
        border: none;
        border-bottom: 2px solid rgba(255, 255, 255, 0.25);
        color: #FFFFFF;
    }}

    .nav-tab:focus {{
        outline: none;
    }}

    .nav-tab.active {{
        color: {TEXT};
        font-weight: 700;
        background: transparent;
        border: none;
        border-bottom: 2px solid {NETFLIX_RED};
    }}

    .profile-badge {{
        background-color: rgba(255, 255, 255, 0.08);
        color: #E5E5E5;
        border: 1px solid rgba(255, 255, 255, 0.16);
        border-radius: 999px;
        min-height: 26px;
        padding: 2px 12px;
        font-size: 12px;
        font-weight: 600;
    }}

    entry.search {{
        background-color: rgba(14, 14, 14, 0.85);
        color: {TEXT};
        border: 1px solid rgba(255, 255, 255, 0.32);
        border-radius: 3px;
        padding: 6px 12px;
        font-size: 13px;
        caret-color: {TEXT};
        box-shadow: none;
    }}

    entry.search:focus {{
        border-color: {TEXT};
        background-color: rgba(0, 0, 0, 0.94);
    }}

    entry.search selection {{
        background: {NETFLIX_RED};
        color: #FFFFFF;
    }}

    button.icon-btn {{
        background: transparent;
        border: 1px solid transparent;
        box-shadow: none;
        color: {TEXT};
        padding: 6px 10px;
        border-radius: 4px;
        transition: background-color 140ms ease, color 140ms ease;
    }}

    button.icon-btn:hover {{
        background-color: rgba(255, 255, 255, 0.14);
        border-color: transparent;
    }}

    /* --- default controls -------------------------------------------------- */

    button {{
        background: {SURFACE_2};
        color: {TEXT};
        border: 1px solid {BORDER};
        border-radius: 4px;
        padding: 7px 14px;
        font-weight: 600;
        box-shadow: none;
        transition: background-color 140ms ease, border-color 140ms ease;
    }}

    button:hover {{
        background: #303030;
        border-color: #4A4A4A;
    }}

    button:focus {{
        outline-style: solid;
        outline-width: 2px;
        outline-color: {TEXT};
        outline-offset: 2px;
    }}

    button:disabled {{
        opacity: 0.48;
    }}

    .muted {{
        color: {MUTED};
    }}

    .subtle {{
        color: {TEXT_2};
        font-size: 13px;
    }}

    /* --- billboard hero ---------------------------------------------------- */

    .billboard-kicker {{
        color: {TEXT_2};
        font-size: 12px;
        font-weight: 700;
        letter-spacing: 0.28em;
    }}

    .billboard-monogram {{
        color: {NETFLIX_RED};
        font-size: 20px;
        font-weight: 800;
    }}

    .billboard-title {{
        color: {TEXT};
        font-size: 42px;
        font-weight: 800;
        letter-spacing: -0.02em;
    }}

    .billboard-overview {{
        color: #E5E5E5;
        font-size: 14.5px;
        font-weight: 400;
    }}

    .match-score {{
        color: {MATCH_GREEN};
        font-size: 13.5px;
        font-weight: 700;
    }}

    .maturity-box {{
        color: {TEXT};
        border: 1px solid rgba(255, 255, 255, 0.45);
        border-radius: 2px;
        padding: 1px 6px;
        font-size: 11px;
        font-weight: 600;
        background-color: rgba(20, 20, 20, 0.45);
    }}

    .meta-text {{
        color: {TEXT_2};
        font-size: 13.5px;
        font-weight: 500;
    }}

    .genre-dot {{
        color: {MUTED};
        font-size: 13px;
    }}

    button.nf-play {{
        background-color: #FFFFFF;
        color: #000000;
        border: none;
        border-radius: 4px;
        padding: 10px 26px;
        font-size: 15px;
        font-weight: 700;
        box-shadow: 0 2px 10px rgba(0, 0, 0, 0.35);
        transition: background-color 140ms ease;
    }}

    button.nf-play:hover {{
        background-color: rgba(255, 255, 255, 0.82);
        color: #000000;
    }}

    button.nf-play:focus {{
        outline: none;
        box-shadow: inset 0 0 0 2px rgba(20, 20, 20, 0.65), 0 0 0 2px rgba(255, 255, 255, 0.72);
    }}

    button.nf-info:focus,
    button.nf-circle:focus,
    button.pill:focus,
    button.icon-btn:focus {{
        outline: none;
        box-shadow: inset 0 0 0 2px rgba(255, 255, 255, 0.55);
        border-color: rgba(255, 255, 255, 0.65);
    }}

    button.nf-play:active {{
        background-color: rgba(255, 255, 255, 0.68);
        color: #000000;
    }}

    button.nf-info {{
        background-color: rgba(109, 109, 110, 0.72);
        color: #FFFFFF;
        border: none;
        border-radius: 4px;
        padding: 10px 24px;
        font-size: 15px;
        font-weight: 700;
        transition: background-color 140ms ease;
    }}

    button.nf-info:hover {{
        background-color: rgba(109, 109, 110, 0.50);
        color: #FFFFFF;
    }}

    button.nf-circle {{
        background-color: rgba(42, 42, 42, 0.68);
        color: #FFFFFF;
        border: 2px solid rgba(255, 255, 255, 0.52);
        border-radius: 999px;
        min-width: 40px;
        min-height: 40px;
        padding: 0;
        font-size: 16px;
        font-weight: 700;
        transition: background-color 140ms ease, border-color 140ms ease;
    }}

    button.nf-circle:hover {{
        background-color: rgba(68, 68, 68, 0.88);
        border-color: #FFFFFF;
    }}

    button.nf-circle.active {{
        background-color: rgba(255, 255, 255, 0.16);
        border-color: #FFFFFF;
        color: #FFFFFF;
    }}

    .billboard-dash,
    button.billboard-dash {{
        background-color: rgba(255, 255, 255, 0.32);
        border: none;
        border-radius: 1px;
        min-width: 16px;
        min-height: 3px;
        padding: 0;
        box-shadow: none;
        transition: background-color 160ms ease;
    }}

    button.billboard-dash:hover {{
        background-color: rgba(255, 255, 255, 0.65);
    }}

    .billboard-dash.active,
    button.billboard-dash.active {{
        background-color: #FFFFFF;
    }}

    /* --- content rows & carousels ------------------------------------------ */

    .row-header {{
        margin: 22px 42px 8px 42px;
    }}

    .row-title {{
        color: #E5E5E5;
        font-size: 19px;
        font-weight: 700;
    }}

    .row-explore {{
        color: {MUTED};
        font-size: 12.5px;
        font-weight: 600;
    }}

    button.edge-paddle {{
        background-color: rgba(20, 20, 20, 0.35);
        border: none;
        border-radius: 0;
        color: rgba(255, 255, 255, 0.72);
        font-size: 28px;
        font-weight: 400;
        min-width: 44px;
        padding: 0;
        box-shadow: none;
        transition: background-color 150ms ease, color 150ms ease;
    }}

    button.edge-paddle:hover {{
        background-color: rgba(20, 20, 20, 0.88);
        border: none;
        color: #FFFFFF;
    }}

    button.edge-paddle:focus {{
        outline: none;
    }}

    button.nf-card {{
        background: transparent;
        border: 2px solid transparent;
        border-radius: 8px;
        padding: 2px;
        box-shadow: none;
        transition: background-color 160ms ease, border-color 160ms ease, box-shadow 160ms ease;
    }}

    button.nf-card:hover {{
        background-color: #222228;
        border-color: rgba(255, 255, 255, 0.40);
        box-shadow: 0 10px 26px rgba(0, 0, 0, 0.75);
    }}

    button.nf-card:focus {{
        outline: none;
        border-color: rgba(255, 255, 255, 0.65);
        box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.35);
    }}

    .card-img-box {{
        background-color: #1B1B1F;
        border-radius: 7px;
    }}

    .card-overlay-title {{
        color: #FFFFFF;
        font-size: 13px;
        font-weight: 700;
        text-shadow: 0 1px 4px rgba(0, 0, 0, 0.92);
    }}

    .card-title {{
        color: {TEXT};
        font-size: 13px;
        font-weight: 600;
    }}

    .card-sub {{
        color: {MUTED};
        font-size: 11.5px;
        font-weight: 500;
    }}

    .top10-card,
    button.top10-card {{
        background: transparent;
        background-color: transparent;
        border: 2px solid transparent;
        border-radius: 8px;
        padding: 3px;
        box-shadow: none;
    }}

    .top10-card:hover,
    button.top10-card:hover {{
        background-color: transparent;
        border-color: rgba(255, 255, 255, 0.22);
        box-shadow: none;
    }}

    button.top10-card:focus {{
        outline: none;
        background-color: transparent;
        border-color: rgba(255, 255, 255, 0.65);
        box-shadow: none;
    }}

    .top10-badge {{
        background-color: {NETFLIX_RED};
        color: #FFFFFF;
        border-radius: 0 6px 0 6px;
        padding: 2px 6px;
        font-size: 9px;
        font-weight: 800;
        letter-spacing: 0.05em;
    }}

    /* --- sleek filter dropdown popovers ------------------------------------ */

    button.filter-btn {{
        background-color: rgba(28, 28, 32, 0.92);
        color: {TEXT};
        border: 1px solid rgba(255, 255, 255, 0.18);
        border-radius: 6px;
        padding: 6px 12px;
        font-size: 12.5px;
        font-weight: 600;
        box-shadow: none;
    }}

    button.filter-btn:hover {{
        background-color: rgba(46, 46, 52, 0.96);
        border-color: rgba(255, 255, 255, 0.40);
    }}

    button.filter-btn:focus {{
        outline: none;
        border-color: rgba(255, 255, 255, 0.65);
        box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.35);
    }}

    button.filter-btn.has-filter {{
        border-color: {NETFLIX_RED};
        background-color: rgba(213, 0, 50, 0.16);
    }}

    popover.filter-popover {{
        background-color: #1B1B20;
        border: 1px solid rgba(255, 255, 255, 0.16);
        border-radius: 8px;
        padding: 6px;
        box-shadow: 0 12px 32px rgba(0, 0, 0, 0.8);
    }}

    button.popover-item {{
        background: transparent;
        border: none;
        border-radius: 5px;
        padding: 7px 12px;
        font-size: 13px;
        font-weight: 500;
        color: {TEXT_2};
        box-shadow: none;
    }}

    button.popover-item:hover {{
        background-color: rgba(255, 255, 255, 0.10);
        color: #FFFFFF;
    }}

    button.popover-item:focus {{
        outline: none;
    }}

    button.popover-item.active {{
        background-color: rgba(213, 0, 50, 0.22);
        color: #FFFFFF;
        font-weight: 700;
    }}

    /* --- badges & pills ---------------------------------------------------- */

    .badge-hd {{
        background-color: rgba(20, 20, 20, 0.76);
        color: #E5E5E5;
        border: 1px solid rgba(255, 255, 255, 0.42);
        border-radius: 2px;
        padding: 1px 5px;
        font-size: 10px;
        font-weight: 700;
    }}

    .badge-red {{
        background-color: {NETFLIX_RED};
        color: #FFFFFF;
        border-radius: 2px;
        padding: 1px 6px;
        font-size: 10px;
        font-weight: 700;
    }}

    .badge-rating {{
        background-color: rgba(20, 20, 20, 0.82);
        color: {MATCH_GREEN};
        border: 1px solid rgba(70, 211, 105, 0.35);
        border-radius: 2px;
        padding: 1px 5px;
        font-size: 10px;
        font-weight: 700;
    }}

    .badge-soon {{
        background-color: rgba(255, 255, 255, 0.92);
        color: #141414;
        border-radius: 2px;
        padding: 1px 6px;
        font-size: 10px;
        font-weight: 800;
    }}

    .badge-ep {{
        background-color: rgba(20, 20, 20, 0.86);
        color: #FFFFFF;
        border: 1px solid rgba(255, 255, 255, 0.25);
        border-radius: 2px;
        padding: 1px 6px;
        font-size: 10px;
        font-weight: 700;
    }}

    button.remove-btn {{
        background-color: rgba(20, 20, 20, 0.88);
        border: 1px solid rgba(255, 255, 255, 0.38);
        border-radius: 999px;
        min-width: 24px;
        min-height: 24px;
        padding: 0;
        font-size: 12px;
        color: #FFFFFF;
    }}

    button.remove-btn:hover {{
        background-color: {NETFLIX_RED};
        border-color: {NETFLIX_RED};
    }}

    button.pill {{
        border-radius: 999px;
        padding: 5px 15px;
        font-size: 12.5px;
        font-weight: 600;
        background-color: rgba(42, 42, 42, 0.72);
        border: 1px solid rgba(255, 255, 255, 0.16);
        color: {TEXT_2};
    }}

    button.pill:hover {{
        background-color: rgba(70, 70, 70, 0.85);
        color: #FFFFFF;
        border-color: rgba(255, 255, 255, 0.38);
    }}

    button.pill.active {{
        background-color: #FFFFFF;
        border-color: #FFFFFF;
        color: #141414;
    }}

    combobox button.combo {{
        background-color: rgba(24, 24, 24, 0.9);
        color: {TEXT};
        border: 1px solid rgba(255, 255, 255, 0.22);
        border-radius: 4px;
        padding: 4px 10px;
        font-size: 12.5px;
        font-weight: 600;
        box-shadow: none;
    }}

    combobox button.combo:hover {{
        border-color: rgba(255, 255, 255, 0.48);
        background-color: rgba(42, 42, 42, 0.95);
    }}

    .trending-label {{
        color: {MUTED};
        font-size: 12px;
        font-weight: 600;
    }}

    .skeleton-box {{
        background-color: #202020;
        border-radius: 6px;
    }}

    /* --- detail view ------------------------------------------------------- */

    .detail-hero-title {{
        color: #FFFFFF;
        font-size: 36px;
        font-weight: 800;
        letter-spacing: -0.015em;
    }}

    .detail-tagline {{
        color: {TEXT_2};
        font-size: 14px;
        font-style: italic;
    }}

    .detail-meta-label {{
        color: #777777;
        font-size: 12.5px;
        font-weight: 600;
    }}

    .detail-meta-value {{
        color: #E5E5E5;
        font-size: 12.5px;
        font-weight: 400;
    }}

    .detail-divider {{
        background-color: #2A2A2A;
        min-height: 1px;
    }}

    button.nf-episode {{
        background-color: transparent;
        border: none;
        border-bottom: 1px solid #2A2A2A;
        border-radius: 4px;
        padding: 14px 16px;
        box-shadow: none;
        transition: background-color 140ms ease;
    }}

    button.nf-episode:hover {{
        background-color: #242424;
        border-bottom-color: #2A2A2A;
    }}

    button.nf-episode.active {{
        background-color: #2A2A2A;
        border-bottom-color: #3A3A3A;
    }}

    button.nf-episode.watched {{
        opacity: 0.76;
    }}

    button.nf-episode:focus {{
        outline: none;
        box-shadow: inset 0 0 0 2px rgba(255, 255, 255, 0.55);
    }}

    .ep-watched-badge {{
        background-color: rgba(70, 211, 105, 0.16);
        color: #46D369;
        border: 1px solid rgba(70, 211, 105, 0.45);
        border-radius: 999px;
        padding: 1px 8px;
        font-size: 10.5px;
        font-weight: 700;
    }}

    button.ep-watch-toggle {{
        background-color: rgba(255, 255, 255, 0.06);
        color: {TEXT_2};
        border: 1px solid rgba(255, 255, 255, 0.18);
        border-radius: 999px;
        min-width: 30px;
        min-height: 30px;
        padding: 0;
        font-size: 13px;
        font-weight: 700;
        box-shadow: none;
        transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease;
    }}

    button.ep-watch-toggle:hover {{
        background-color: rgba(70, 211, 105, 0.18);
        border-color: rgba(70, 211, 105, 0.55);
        color: #8CE8A4;
    }}

    button.ep-watch-toggle.watched {{
        background-color: rgba(70, 211, 105, 0.16);
        border-color: rgba(70, 211, 105, 0.50);
        color: #46D369;
    }}

    button.ep-watch-toggle:focus {{
        outline: none;
        box-shadow: inset 0 0 0 2px rgba(255, 255, 255, 0.55);
    }}

    .ep-index {{
        color: #B3B3B3;
        font-size: 22px;
        font-weight: 600;
        min-width: 34px;
    }}

    .ep-play-glyph {{
        color: #FFFFFF;
        font-size: 20px;
        font-weight: 700;
    }}

    .ep-title {{
        color: #FFFFFF;
        font-size: 14.5px;
        font-weight: 700;
    }}

    .ep-runtime {{
        color: {TEXT_2};
        font-size: 13px;
        font-weight: 500;
    }}

    .ep-overview {{
        color: #B3B3B3;
        font-size: 12.5px;
        font-weight: 400;
    }}

    /* --- player view ------------------------------------------------------- */

    .player-bg {{
        background-color: #000000;
    }}

    .player-overlay-card {{
        background-color: rgba(24, 24, 24, 0.94);
        border: 1px solid {BORDER};
        border-radius: 8px;
        padding: 28px 34px;
    }}

    .progress-track {{
        background-color: rgba(255, 255, 255, 0.28);
        border-radius: 999px;
    }}

    .progress-fill {{
        background-color: {NETFLIX_RED};
        border-radius: 999px;
    }}

    /* --- scrollbars & misc ------------------------------------------------- */

    scrollbar {{
        background: transparent;
        border: none;
    }}

    scrollbar trough {{
        background: transparent;
        border: none;
    }}

    scrollbar slider {{
        background-color: rgba(255, 255, 255, 0.18);
        border-radius: 999px;
        min-width: 6px;
        min-height: 6px;
        margin: 2px;
        border: none;
    }}

    scrollbar slider:hover {{
        background-color: rgba(255, 255, 255, 0.36);
    }}

    flowboxchild {{
        background: transparent;
        padding: 0;
        border: none;
    }}

    /* --- Disney+ brand / franchise hub cards ------------------------------- */

    button.hub-card {{
        background-color: #1A1A20;
        border: 1px solid rgba(255, 255, 255, 0.12);
        border-radius: 10px;
        padding: 0;
        box-shadow: none;
        transition: all 160ms ease;
    }}

    button.hub-card:hover {{
        border-color: rgba(255, 255, 255, 0.52);
        background-color: #24242D;
        box-shadow: 0 12px 28px rgba(0, 0, 0, 0.78);
    }}

    button.hub-card:focus {{
        outline: none;
        border-color: rgba(255, 255, 255, 0.65);
        box-shadow: inset 0 0 0 2px rgba(255, 255, 255, 0.45);
    }}

    .hub-title {{
        color: #FFFFFF;
        font-size: 15px;
        font-weight: 800;
        text-shadow: 0 2px 6px rgba(0, 0, 0, 0.90);
    }}

    .hub-kind {{
        background-color: rgba(213, 0, 50, 0.24);
        color: #F2F2F2;
        border: 1px solid rgba(213, 0, 50, 0.58);
        border-radius: 999px;
        padding: 2px 8px;
        font-size: 9.5px;
        font-weight: 800;
        letter-spacing: 0.10em;
    }}

    /* --- iQIYI quick genre / mood strip ------------------------------------ */

    button.mood-chip {{
        background-color: rgba(255, 255, 255, 0.07);
        color: {TEXT_2};
        border: 1px solid rgba(255, 255, 255, 0.14);
        border-radius: 999px;
        padding: 6px 16px;
        font-size: 12.5px;
        font-weight: 600;
        box-shadow: none;
        transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease;
    }}

    button.mood-chip:hover {{
        background-color: rgba(213, 0, 50, 0.22);
        border-color: {NETFLIX_RED};
        color: #FFFFFF;
    }}

    button.mood-chip.active {{
        background-color: {NETFLIX_RED};
        border-color: {NETFLIX_RED};
        color: #FFFFFF;
    }}

    popover.search-popover {{
        background-color: #18181E;
        border: 1px solid rgba(255, 255, 255, 0.18);
        border-radius: 10px;
        padding: 8px;
        box-shadow: 0 16px 40px rgba(0, 0, 0, 0.88);
    }}

    button.search-result-row {{
        background: transparent;
        border: none;
        border-radius: 7px;
        padding: 6px 8px;
        box-shadow: none;
        transition: background-color 120ms ease;
    }}

    button.search-result-row:hover {{
        background-color: rgba(255, 255, 255, 0.10);
    }}

    button.search-result-row:focus {{
        outline: none;
        background-color: rgba(255, 255, 255, 0.12);
    }}

    button.search-footer-btn {{
        background-color: rgba(213, 0, 50, 0.18);
        color: #FFFFFF;
        border: 1px solid rgba(213, 0, 50, 0.45);
        border-radius: 6px;
        padding: 8px 12px;
        font-size: 12.5px;
        font-weight: 700;
        box-shadow: none;
    }}

    button.search-footer-btn:hover {{
        background-color: {NETFLIX_RED};
        border-color: {NETFLIX_RED};
    }}

    button.search-footer-btn:focus {{
        outline: none;
    }}

    button.mood-chip:focus {{
        outline: none;
        border-color: rgba(255, 255, 255, 0.65);
        box-shadow: inset 0 0 0 2px rgba(255, 255, 255, 0.45);
    }}

    /* --- gold bookmark button & scene bookmark chips ----------------------- */

    button.nf-circle.bookmarked {{
        background-color: rgba(245, 197, 24, 0.20);
        border-color: #F5C518;
        color: #F5C518;
    }}

    button.nf-circle.bookmarked:hover {{
        background-color: rgba(245, 197, 24, 0.30);
        border-color: #F5C518;
        color: #F5C518;
    }}

    button.scene-chip {{
        background-color: rgba(28, 26, 20, 0.88);
        color: #F5E6B3;
        border: 1px solid rgba(245, 197, 24, 0.35);
        border-radius: 999px;
        padding: 5px 12px;
        font-size: 12px;
        font-weight: 600;
        box-shadow: none;
        transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease;
    }}

    button.scene-chip:hover {{
        background-color: rgba(245, 197, 24, 0.18);
        border-color: #F5C518;
        color: #FFFFFF;
    }}

    button.scene-chip:focus {{
        outline: none;
    }}

    /* --- iQIYI compact episode grid ---------------------------------------- */

    button.ep-grid-btn {{
        min-width: 54px;
        min-height: 44px;
        padding: 0;
        background-color: #1E1E24;
        color: {TEXT};
        border: 1px solid rgba(255, 255, 255, 0.12);
        border-radius: 6px;
        font-weight: 700;
        font-size: 14px;
        box-shadow: none;
        transition: background-color 140ms ease, border-color 140ms ease;
    }}

    button.ep-grid-btn:hover {{
        background-color: #2C2C36;
        border-color: rgba(255, 255, 255, 0.45);
    }}

    button.ep-grid-btn:focus {{
        outline: none;
        border-color: rgba(255, 255, 255, 0.65);
        box-shadow: inset 0 0 0 2px rgba(255, 255, 255, 0.45);
    }}

    button.ep-grid-btn.in-progress {{
        border-color: {NETFLIX_RED};
        background-color: rgba(213, 0, 50, 0.18);
    }}

    button.ep-grid-btn.watched {{
        border-color: rgba(70, 211, 105, 0.55);
        background-color: rgba(70, 211, 105, 0.14);
        color: #8CE8A4;
    }}

    button.ep-grid-btn:disabled {{
        opacity: 0.38;
    }}

    button.view-toggle {{
        background-color: rgba(255, 255, 255, 0.05);
        color: {TEXT_2};
        border: 1px solid rgba(255, 255, 255, 0.14);
        border-radius: 6px;
        padding: 5px 12px;
        font-size: 12px;
        font-weight: 600;
        box-shadow: none;
        transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease;
    }}

    button.view-toggle:hover {{
        background-color: rgba(255, 255, 255, 0.12);
        border-color: rgba(255, 255, 255, 0.32);
        color: #FFFFFF;
    }}

    button.view-toggle:focus {{
        outline: none;
    }}

    button.view-toggle.active {{
        background-color: rgba(255, 255, 255, 0.18);
        border-color: rgba(255, 255, 255, 0.48);
        color: #FFFFFF;
        font-weight: 700;
    }}

    /* --- detail franchise banner ------------------------------------------- */

    button.saga-banner {{
        background-color: rgba(255, 255, 255, 0.06);
        color: {TEXT};
        border: 1px solid rgba(255, 255, 255, 0.14);
        border-radius: 8px;
        padding: 10px 16px;
        box-shadow: none;
        transition: background-color 150ms ease, border-color 150ms ease;
    }}

    button.saga-banner:hover {{
        background-color: rgba(213, 0, 50, 0.14);
        border-color: {NETFLIX_RED};
    }}

    button.saga-banner:focus {{
        outline: none;
        border-color: {NETFLIX_RED};
    }}

    /* --- library sub-tabs & missing / request cards ------------------------ */

    button.lib-tab {{
        background-color: rgba(255, 255, 255, 0.06);
        color: {TEXT_2};
        border: 1px solid rgba(255, 255, 255, 0.12);
        border-radius: 999px;
        padding: 6px 16px;
        font-size: 13px;
        font-weight: 600;
        box-shadow: none;
        transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease;
    }}

    button.lib-tab:hover {{
        background-color: rgba(255, 255, 255, 0.14);
        border-color: rgba(255, 255, 255, 0.30);
        color: #FFFFFF;
    }}

    button.lib-tab:focus {{
        outline: none;
        border-color: rgba(255, 255, 255, 0.65);
        box-shadow: inset 0 0 0 2px rgba(255, 255, 255, 0.45);
    }}

    button.lib-tab.active {{
        background-color: {NETFLIX_RED};
        border-color: {NETFLIX_RED};
        color: #FFFFFF;
        font-weight: 700;
    }}

    .request-card {{
        background-color: #1B1B20;
        border: 1px solid rgba(255, 255, 255, 0.10);
        border-radius: 10px;
        padding: 14px 18px;
    }}

    .badge-found {{
        background-color: rgba(70, 211, 105, 0.18);
        color: #46D369;
        border: 1px solid #46D369;
        border-radius: 999px;
        padding: 2px 9px;
        font-size: 10.5px;
        font-weight: 700;
    }}

    .badge-waiting {{
        background-color: rgba(245, 197, 24, 0.14);
        color: #F5C518;
        border: 1px solid rgba(245, 197, 24, 0.4);
        border-radius: 999px;
        padding: 2px 9px;
        font-size: 10.5px;
        font-weight: 700;
    }}

    .callout-card {{
        background-color: rgba(255, 255, 255, 0.05);
        border: 1px solid rgba(255, 255, 255, 0.12);
        border-radius: 10px;
        padding: 14px 18px;
    }}

    /* --- player overlays & floating controls ------------------------------- */

    .up-next-card {{
        background-color: rgba(20, 20, 24, 0.94);
        border: 1px solid rgba(255, 255, 255, 0.18);
        border-radius: 10px;
        padding: 16px 20px;
        box-shadow: 0 14px 36px rgba(0, 0, 0, 0.85);
    }}

    button.skip-intro-btn {{
        background-color: rgba(20, 20, 24, 0.86);
        color: #FFFFFF;
        border: 1px solid rgba(255, 255, 255, 0.45);
        border-radius: 6px;
        padding: 9px 18px;
        font-size: 13.5px;
        font-weight: 700;
        box-shadow: 0 8px 24px rgba(0, 0, 0, 0.65);
        transition: background-color 140ms ease, color 140ms ease, border-color 140ms ease;
    }}

    button.skip-intro-btn:hover {{
        background-color: #FFFFFF;
        color: #000000;
        border-color: #FFFFFF;
    }}

    button.skip-intro-btn:focus {{
        outline: none;
        box-shadow: inset 0 0 0 2px rgba(255, 255, 255, 0.65);
    }}

    /* --- in-player episodes drawer ----------------------------------------- */

    .player-ep-drawer {{
        background-color: #111116;
        border-left: 1px solid rgba(255, 255, 255, 0.12);
    }}

    .player-drawer-header {{
        background-color: #16161D;
        border-bottom: 1px solid rgba(255, 255, 255, 0.08);
        padding: 14px 16px 12px 16px;
    }}

    .player-drawer-title {{
        color: #FFFFFF;
        font-size: 15px;
        font-weight: 700;
    }}

    .player-drawer-bar {{
        background-color: rgba(255, 255, 255, 0.03);
        border-bottom: 1px solid rgba(255, 255, 255, 0.08);
        padding: 10px 16px;
    }}

    button.player-drawer-close {{
        background-color: rgba(255, 255, 255, 0.06);
        color: #E0E0E0;
        border: 1px solid rgba(255, 255, 255, 0.14);
        border-radius: 999px;
        min-width: 30px;
        min-height: 30px;
        padding: 0;
        font-size: 15px;
        font-weight: 700;
        box-shadow: none;
    }}

    button.player-drawer-close:hover {{
        background-color: rgba(255, 255, 255, 0.18);
        border-color: rgba(255, 255, 255, 0.42);
        color: #FFFFFF;
    }}

    button.player-drawer-close:focus {{
        outline: none;
    }}

    button.drawer-ep-row {{
        background-color: rgba(255, 255, 255, 0.03);
        border: 1px solid rgba(255, 255, 255, 0.07);
        border-radius: 8px;
        padding: 8px 10px;
        box-shadow: none;
        transition: background-color 130ms ease, border-color 130ms ease;
    }}

    button.drawer-ep-row:hover {{
        background-color: rgba(255, 255, 255, 0.09);
        border-color: rgba(255, 255, 255, 0.24);
    }}

    button.drawer-ep-row:focus {{
        outline: none;
        border-color: rgba(255, 255, 255, 0.55);
    }}

    button.drawer-ep-row.playing {{
        background-color: rgba(213, 0, 50, 0.18);
        border-color: {IDLIX_RED};
    }}

    button.drawer-ep-row.playing:hover {{
        background-color: rgba(213, 0, 50, 0.26);
        border-color: {IDLIX_RED};
    }}

    button.drawer-ep-row:disabled {{
        opacity: 0.45;
    }}

    .badge-playing {{
        background-color: {IDLIX_RED};
        color: #FFFFFF;
        border-radius: 4px;
        padding: 1px 6px;
        font-size: 9.5px;
        font-weight: 800;
        letter-spacing: 0.06em;
    }}

    .badge-upnext {{
        background-color: rgba(255, 255, 255, 0.14);
        color: #F0F0F0;
        border: 1px solid rgba(255, 255, 255, 0.22);
        border-radius: 4px;
        padding: 1px 6px;
        font-size: 9.5px;
        font-weight: 700;
        letter-spacing: 0.04em;
    }}

    .drawer-ep-title {{
        color: #FFFFFF;
        font-size: 13px;
        font-weight: 700;
    }}

    .drawer-ep-meta {{
        color: {TEXT_2};
        font-size: 11.5px;
        font-weight: 500;
    }}

    button.back-to-top {{
        background-color: rgba(24, 24, 30, 0.90);
        color: #FFFFFF;
        border: 1px solid rgba(255, 255, 255, 0.24);
        border-radius: 999px;
        min-width: 44px;
        min-height: 44px;
        padding: 0;
        font-size: 18px;
        font-weight: 700;
        box-shadow: 0 8px 24px rgba(0, 0, 0, 0.72);
        transition: background-color 150ms ease, border-color 150ms ease;
    }}

    button.back-to-top:hover {{
        background-color: {IDLIX_RED};
        border-color: {IDLIX_RED};
        color: #FFFFFF;
    }}

    button.back-to-top:focus {{
        outline: none;
        box-shadow: inset 0 0 0 2px rgba(255, 255, 255, 0.65), 0 8px 24px rgba(0, 0, 0, 0.72);
    }}

    /* --- settings & keyboard shortcuts dialogs ----------------------------- */

    dialog.settings-dialog,
    .settings-dialog {{
        background-color: {BG};
        color: {TEXT};
    }}

    .settings-card {{
        background-color: #1B1B20;
        border: 1px solid rgba(255, 255, 255, 0.10);
        border-radius: 10px;
        padding: 16px 18px;
    }}

    .settings-heading {{
        color: #FFFFFF;
        font-size: 14.5px;
        font-weight: 700;
        margin-bottom: 4px;
    }}

    .settings-label {{
        color: #F0F0F0;
        font-size: 13px;
        font-weight: 600;
    }}

    .settings-desc {{
        color: {MUTED};
        font-size: 11.5px;
        font-weight: 400;
    }}

    .shortcut-row {{
        padding: 6px 2px;
        border-bottom: 1px solid rgba(255, 255, 255, 0.06);
    }}

    .shortcut-key {{
        font-family: "JetBrains Mono", "DejaVu Sans Mono", "Monospace", monospace;
        background-color: #25252C;
        color: #FFFFFF;
        border: 1px solid rgba(255, 255, 255, 0.22);
        border-radius: 5px;
        padding: 3px 9px;
        font-size: 11.5px;
        font-weight: 600;
    }}
    """
