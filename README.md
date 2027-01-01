# IDLIX for Linux (`stream-free`)

Native Linux desktop streaming client built with **GTK 3**, **Pillow**, and **libmpv** — featuring a cinema-first interface inspired by **Netflix**, **Disney+**, and **iQIYI**, with local library management, custom `mpv` OSD controls, and native Debian/Ubuntu `.deb` packaging.

---

## Features

- **Streaming Discovery & UI**
  - Edge-to-edge **Billboard Hero** with transparent TMDB title logos (`logoPath`), match score, quick Play/Resume, Wishlist, and Bookmark folder picker.
  - **Top 10 Trending** carousel with overlapping outlined rank numerals.
  - **Disney+-style Universes & Franchises** hub (68+ curated sagas & full collection views).
  - **iQIYI-style Quick Mood/Genre Strip** (*Anime, Action, Sci-Fi, Horror, Comedy, Drama, Romance*, etc.) and compact **Episode Number Grid** (`☰ List` / `⊞ Grid`) for long TV series & anime.
  - **Catalog Filters & Infinite Scroll** in *Movies* and *TV Shows* (*Sort, Genre, Country, Year, Quality*, plus quick presets like *Anime*, *Korean*, *Indonesian*, *2026*, *2025*).
  - **Instant Live Search Dropdown** while typing (with poster thumbnails, arrow-key navigation, local search history, and trending pills).
  - **Personalized Recommendations** (*"Because you watched …"*) and **More Like This** powered by related-title endpoints.

- **Personal Guest Library (100% Local)**
  - **Continue Watching** with live resume progress bars and cross-season *Continue Sx Ey* detection.
  - **To Watch (Wishlist)** and **Personal Bookmarks** with custom user folders (*Favorites, Rewatch, Weekend*, or create your own).
  - **Saved Scene Moments:** press `B` while watching to bookmark exact timestamps and jump straight back from the Detail page or Library.
  - **Episode Watched Badges (`✓`)** with automatic completion tracking and manual toggle.
  - **Missing / Request Tracker:** save titles not yet on the catalog and run **Check Availability** to automatically detect when they appear.
  - **Settings & JSON Backup (`Ctrl+,`):** configure hardware decoding (`hwdec`), max quality, subtitle/audio languages, ASS styling, volume boost, autoplay next, skip intro duration, poster cache cleanup, and full JSON Export/Import backup.

- **Playback & Linux Desktop Integration**
  - Embedded **libmpv** (`X11`/`XWayland` `wid` with automatic Wayland fallback) + bundled `idlix_osc.lua` and `Plus Jakarta Sans` fonts.
  - Local loopback **HLS Feeder** with bounded keep-alive connection pooling, chunked streaming, HTTP `Range` passthrough, quality normalization & switching (defaults to highest available, e.g. `720p`), and automatic premature-EOF recovery.
  - **In-Player Episodes Drawer (`E`):** view all episodes and switch seasons without leaving the player, complete with thumbnails, watched checkmarks, `NOW PLAYING` / `UP NEXT` badges, and cross-season handoff.
  - **Skip Intro (`S`), Skip Outro (`N`), & Up Next:** rendered directly inside mpv's OpenGL OSD (never occluded on X11/Wayland), with automatic chapter detection (`Opening`/`Ending`/`Credits`) and configurable fallback windows.
  - **Toggleable Auto-Next Episode (`A`):** turn Auto-Next ON or OFF anytime from the Episodes Drawer, OSC Settings menu, Up Next card, or App Settings.
  - **MPRIS2 D-Bus** media-key integration, **Idle Inhibit** during playback, single-instance `Gtk.Application`, persisted window geometry, CLI flags, and `idlix://` URI support.

---

## Requirements (Ubuntu / Debian)

```bash
sudo apt install \
  python3 python3-gi gir1.2-gtk-3.0 gir1.2-webkit2-4.1 \
  python3-pil libmpv2 fontconfig ca-certificates
```

Recommended for hardware video decoding on Intel/AMD GPUs:

```bash
sudo apt install libva2 mesa-va-drivers intel-media-va-driver
```

---

## Build & Install (`.deb`)

Build the Debian/Ubuntu package from the repository root:

```bash
./build.sh
```

This creates `dist/idlix-linux_<version>_all.deb` (including `/usr/bin/idlix`, desktop launcher, `idlix://` URI handler, pre-compiled Python bytecode, and multi-resolution hicolor icons).

Install it with:

```bash
sudo apt install ./dist/idlix-linux_*.deb
```

Then launch **IDLIX** from your application menu or run:

```bash
idlix
```

### Run Directly Without Installing

```bash
python3 run.py
```

---

## CLI & `idlix://` URI Usage

```bash
idlix --search "dune"
idlix --movie dune-part-two-2024
idlix --series harry-potter-2026
idlix "idlix://movie/dune-part-two-2024"
```

---

## Keyboard Shortcuts

| Context | Shortcut | Action |
|---|---|---|
| Browse / Detail | `Ctrl+K` or `/` | Focus live search |
| Browse / Detail | `Alt+←` / Mouse Back | Navigate back |
| Browse / Detail | `F5` or `Ctrl+R` | Refresh current view |
| Browse / Detail | `Ctrl+,` | Open Settings & Backup |
| Browse / Detail | `?` or `Ctrl+/` | Show Keyboard Shortcuts |
| Player | `Space` | Play / Pause |
| Player | `←` / `→` | Seek -10s / +10s |
| Player | `↑` / `↓` / `M` | Volume ±5% / Mute |
| Player | `E` | Toggle Episodes drawer (view/pick episode & season) |
| Player | `S` | Skip Intro |
| Player | `N` | Skip Outro / Next Episode |
| Player | `A` | Toggle Auto-Next Episode (ON / OFF) |
| Player | `B` | Bookmark current scene timestamp |
| Player | `F` or `F11` | Toggle Fullscreen |
| Player | `Esc` / `BackSpace` | Close drawer / Exit fullscreen / Leave player |
| Global | `Ctrl+Q` | Quit |

---

## Local Data Locations (XDG)

- **Library & History:** `~/.local/share/idlix-linux/`
- **Preferences & Settings:** `~/.config/idlix-linux/prefs.json`
- **Poster Cache & Logs:** `~/.cache/idlix-linux/`

---

## Project Structure

```text
├── build.sh                  # Root build entry point (.deb)
├── run.py                    # Direct Python launcher
├── scripts/build_deb.sh      # Debian package builder
├── assets/
│   ├── idlix.png             # Application icon
│   ├── idlix_osc.lua         # Custom mpv on-screen controller
│   └── fonts/                # Bundled Plus Jakarta Sans TTFs
└── idlix_linux/
    ├── api.py                # Guest catalog & stream session client
    ├── app.py                # Gtk.Application, back-stack, CLI/URI, idle inhibit
    ├── browse_view.py        # Home, TV/Movies, Popular, Universes, Library, live search
    ├── detail_view.py        # Title details, Saga banner, Episodes List/Grid, More Like This
    ├── feeder.py             # Loopback HLS proxy, keep-alive pool, quality switcher
    ├── imaging.py            # Pillow image compositor, HiDPI & bounded disk cache
    ├── mpris.py              # MPRIS2 D-Bus media controls
    ├── mpv.py                # ctypes wrapper around libmpv.so.2
    ├── player_view.py        # Embedded libmpv surface, Up Next, Skip Intro, recovery
    ├── settings_dialog.py    # Settings, JSON Backup/Restore & Shortcuts modal
    ├── store.py              # XDG local persistence (wishlist, bookmarks, scenes, history)
    ├── theme.py              # GTK3 dark cinema stylesheet
    └── turnstile.py          # Visible WebKitGTK verification dialog
```
