# YTM Rust (`ytm-rust`)

A lightweight, pure-Rust native desktop client for YouTube Music — built for low memory usage and reliable native audio playback without Chromium, Electron, or WebView2.

> **Unofficial.** This is a personal hobby project. It is not affiliated with, endorsed by, or
> connected to YouTube or Google. It only streams (nothing is downloaded or saved) and uses your
> own YouTube Music sign-in; 256 kbps audio requires your own YouTube Music Premium subscription.
> Using unofficial clients may be against YouTube's Terms of Service. Use at your own risk.

![Home](docs/screenshot-home.png)
![Now playing, with the queue open](docs/screenshot-playing.png)

## Features

- **Native Rust UI (`eframe` / `egui`)**: Custom dark interface (hand-drawn vector icons, Segoe UI) with Home, Explore, Search (with suggestions and filters), Library, Album/Artist/Playlist detail views, Queue, and Lyrics drawer.
- **Native Streaming Audio Engine (`rodio` + `symphonia`)**:
  - Buffered HTTP byte-range streaming (`HttpRangeAudioSource`) with proactive chunk prefetching and a bounded 8 MiB in-memory LRU block cache.
  - Opus decoded with libopus (YouTube's best formats), AAC with symphonia; band-limited resampling (rubato) straight to the device rate.
  - Multi-client InnerTube stream resolver (`VISIONOS`, then `ANDROID_VR` / `IOS`) that verifies each URL serves the whole file, with a `yt-dlp` fallback (using your sign-in cookie) for login-gated tracks.
  - **Premium audio**: signed-in Premium accounts get 256 kbps Opus via yt-dlp. The next track is prefetched; a cold-started track plays the standard stream and switches to Premium mid-track at an exact sample with a 25 ms crossfade.
  - Audio quality selection (`High`, `Medium`, `Low`), exponential volume curve, loudness normalization (`loudnessDb`), and automatic SponsorBlock segment skipping.
- **Music videos (libmpv)**: a Video button in the player bar shows the song's music video in the main area (double-click or the corner button for full screen, Esc to leave). mpv decodes the picture only; the audio engine stays the clock and the video is kept in step with it, following YouTube's song-to-video timing map. Synced lyrics in the Lyrics drawer follow the song too.
- **YouTube Music Account Sync**:
  - Sign in using your `music.youtube.com` browser `Cookie` header (`SAPISIDHASH` authentication) to access Liked Music, Playlists, History, Like/Dislike syncing, and adding tracks to playlists.
- **Desktop Integration**:
  - System tray icon and menu (`Show / Hide`, `Play / Pause`, `Next`, `Previous`, `Quit`) with close-to-tray and minimize-to-tray background playback.
  - Windows System Media Transport Controls (SMTC) & hardware media key support via `souvlaki`.
  - Bounded thumbnail cache (max 80 downscaled textures) to keep RAM usage low.

## Building & Running

Prebuilt release binary:

```powershell
.\target\release\ytm-rust.exe
```

To rebuild from source:

```powershell
cargo build --release
cargo test
```

libopus is built from source with CMake, so CMake and the MSVC build tools must be installed. If
your toolchain needs explicit paths (linker, SDK, CMake), copy `.cargo/config.example.toml` to
`.cargo/config.toml` (git-ignored) and adjust it for your machine.

Live network tests (stream resolving, decoding + seeking) are ignored by default:

```powershell
cargo test --release -- --include-ignored
```

### Login-gated tracks (yt-dlp)

About 95% of tracks play directly. The rest refuse anonymous players and are fetched through
[yt-dlp](https://github.com/yt-dlp/yt-dlp) using your sign-in cookie. yt-dlp needs a JavaScript
runtime for YouTube; [Deno](https://deno.com) is its default. Put `yt-dlp.exe` and `deno.exe` on
your `PATH` (or `yt-dlp.exe` next to `ytm-rust.exe`).

### Music videos (libmpv)

Video needs `libmpv-2.dll` (from the `mpv-dev-x86_64-*.7z` builds at
[shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake/releases), linked
from mpv.io) next to `ytm-rust.exe` or on your `PATH`. Without it everything else works and the
Video button says video is unavailable. Videos are fetched with yt-dlp, and songs only link to
their music video when you are signed in.

### Scripted screenshots (development)

Set `YTM_SHOT_DIR` to make the app run a UI script and save PNGs there, without touching your
config (see `src/app/devshot.rs` for the steps):

```powershell
$env:YTM_SHOT_DIR = "$PWD\shots"; $env:YTM_SHOT_SCRIPT = "wait:6;shot:home;search:daft punk;wait:4;shot:search;quit"; .\target\release\ytm-rust.exe
```

## Signing In (Account Sync)

1. Open [music.youtube.com](https://music.youtube.com) in your browser while signed in.
2. Open DevTools (`F12`) → **Network** tab → click any request to `music.youtube.com`.
3. Copy the `cookie:` request header value (must include `SAPISID` or `__Secure-3PAPISID`).
4. In **YTM Rust**, click **Sign in with Cookie** (or go to **Settings**), paste it, and click **Verify & Save**.

## Keyboard Shortcuts

- `Space`: Play / Pause
- `Left` / `Right`: Seek ±5s (`Ctrl + Left/Right`: Previous / Next track)
- `M`: Mute / Unmute
- `/`: Jump to Search
