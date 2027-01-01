# IDLIX for Windows

A native Windows streaming client built in Rust for x64 MSVC. The UI uses Win32, Direct2D, DirectWrite, and WIC; network requests use WinHTTP. Playback is provided by dynamically loaded `libmpv-2.dll`. A separate `idlix_turnstile.exe` helper uses WebView2 only when a Turnstile challenge needs to be solved.

## Build

Prerequisites: Windows x64, the Rust MSVC toolchain with `x86_64-pc-windows-msvc`, PowerShell, and the .NET 8 SDK. The Turnstile helper is framework-dependent (`--self-contained false`), so the target machine needs the .NET 8 Windows Desktop Runtime and WebView2 Runtime for that flow.

Fetch the pinned x64 mpv DLL. The script verifies the archive SHA-256 before extracting `libmpv-2.dll`:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\fetch_mpv.ps1
```

Build and stage the portable distribution:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build.ps1
```

After fetching mpv once, `-SkipMpvDownload` uses the existing `runtime\libmpv-2.dll`:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build.ps1 -SkipMpvDownload
```

The script stages `dist\` with `idlix_windows.exe` (about 1.03 MiB / 1,077,248 bytes), `idlix_turnstile.exe`, `libmpv-2.dll`, and `assets\`. Register the optional `idlix://` protocol for the current user with:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\register_uri.ps1
```

## Run

Launch `dist\idlix_windows.exe`. The app accepts one of these startup requests:

```text
idlix_windows.exe --movie <slug>
idlix_windows.exe --series <slug>
idlix_windows.exe --search <query>
```

Deep links use `idlix://movie/<slug>`, `idlix://series/<slug>`, and `idlix://search/<query>`. When the app is already running, new CLI arguments or a deep link are forwarded to the existing single instance.

## Keyboard shortcuts

| Context | Key | Action |
| --- | --- | --- |
| Global | Ctrl+K or `/` | Search |
| Global | Alt+Left | Navigate back |
| Global | F5 or Ctrl+R | Refresh |
| Global | Ctrl+, | Settings |
| Global | `?` | Show keyboard shortcuts |
| Global | Ctrl+Q | Quit |
| Player | Space | Play / pause |
| Player | Left / Right | Seek −10 / +10 seconds |
| Player | Up / Down | Volume +5 / −5 |
| Player | M | Mute / unmute |
| Player | E | Toggle the in-player Episodes drawer |
| Player | N | Skip outro / jump to the next episode |
| Player | A | Toggle Auto-Next episode |
| Player | F or F11 | Toggle fullscreen |
| Player | S | Skip intro |
| Player | B | Bookmark scene |
| Player | Esc / Backspace | Close drawer, exit fullscreen, or leave player |

## Low-RAM design and measurements

Low-RAM Mode uses a Direct2D software render target to avoid the roughly 65 MB Optimus/D3D11 driver commit seen on the hardware target. It also reduces media decode resources and image-cache budgets, loads poster images on demand, and releases caches and the render target when minimized. Images are decoded to display size through WIC. The on-disk poster cache is capped at 100 MiB.

Measured on Windows x64 at 1360×860 and 120 DPI, with Low-RAM Mode enabled:

| State | Working set | Private bytes |
| --- | ---: | ---: |
| Earlier baseline (hardware D2D, 70 eager images) | ~86.9 MB | ~101.4 MB |
| Final build, settled Home | 0.35 MB | 33.1 MB |
| Final build, browsing TV / Movies / Universes / Library | 34.9–43.3 MB | 38.0–41.1 MB |
| Final build, minimized | 2.15 MB | — |

The final app executable is 1.03 MiB (1,077,248 bytes). Working-set figures are OS-reported measurements and vary with Windows memory trimming.

## Data and cache locations

- `%APPDATA%\idlix-windows` stores the JSON library and `prefs.json`. Their schema is compatible with `idlix_linux` backup v1.
- `%LOCALAPPDATA%\idlix-windows\cache` stores the capped poster cache and application logs.
