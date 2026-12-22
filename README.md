<div align="center">

<img src="app/assets/icon.png" alt="ytmusic-rs logo" width="84" height="84" />

# ytmusic-rs

**Native Rust + Slint YouTube Music desktop client — zero Electron, zero Chromium, zero WebView2.**

[![Rust](https://img.shields.io/badge/Rust-1.96%2B-orange?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Slint](https://img.shields.io/badge/UI-Slint%201.19%20(OpenGL%20%2B%20CPU)-2379F4?style=flat-square)](https://slint.dev/)
[![Languages](https://img.shields.io/badge/i18n-12%20Languages-8A2BE2?style=flat-square)](#feature-matrix)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20Linux%20%7C%20macOS-555555?style=flat-square)](#installation)
[![License: MIT](https://img.shields.io/badge/License-MIT-2ea44f?style=flat-square)](Cargo.toml)

Stream, equalize, karaoke, scrobble, and download YouTube Music with a studio-grade pure-Rust DSP engine — in **~50 MB RAM** (CPU mode) or **144 Hz Liquid Glass** (GPU mode).

[Benchmarks](#dual-mode-renderer-benchmark) · [Features](#feature-matrix) · [Installation](#installation) · [Shortcuts](#keyboard-shortcuts) · [Architecture](#architecture) · [Configuration](#configuration--environment-variables) · [Türkçe Özet](#-türkçe-özet)

</div>

---

<table>
  <tr>
    <td><img src="app/screenshots/home-dark.png" alt="Apple Liquid Glass / Dark Theme" /></td>
    <td><img src="app/screenshots/home.png" alt="Warm Paper Light Theme" /></td>
  </tr>
  <tr>
    <td align="center"><em>Dark Mode — Music-reactive Liquid Glass ambience</em></td>
    <td align="center"><em>Warm Paper — Crisp editorial light preset</em></td>
  </tr>
</table>

---

## Dual-Mode Renderer Benchmark

Unlike Electron or WebView2 wrappers that bundle an entire browser engine just to play audio, `ytmusic-rs` renders natively via **Slint 1.19** and decodes audio directly in pure Rust (`symphonia` + `rodio`). You get **two built-in rendering modes** in the exact same binary:

- **GPU 144 Hz Mode (default — OpenGL / `femtovg`):** Butter-smooth native-refresh scrolling, music-reactive ambient backdrop, Liquid Glass panels, and 20-band live FFT spectrum.
- **CPU 50 MB Mode (`YTM_CPU=1` or `SLINT_BACKEND=winit-software`):** Zero OpenGL context overhead for ultra-low memory usage on laptops, VMs, or background listening.

| Client | Memory (Playing) | Embedded Browser / WebView | Audio Engine & DSP | UI Languages | Package Size |
| :--- | :---: | :---: | :--- | :---: | :---: |
| **`ytmusic-rs` (CPU 50 MB mode)** | **~45–55 MB** | **None (Pure Rust + Slint CPU)** | Pure Rust (`symphonia` + `rodio`): 15-band ISO EQ, limiter, speed/pitch/stereo reverb, gapless, crossfade, skip silence, A-B loop, SponsorBlock | **12 (live switch)** | **~10–15 MB** |
| **`ytmusic-rs` (GPU 144Hz mode)** | **~90–140 MB** *(incl. GL driver)* | **None (Pure Rust + Slint OpenGL)** | Same pure-Rust DSP + 144 Hz GPU reactive backdrop & 20-band FFT spectrum (zero WebView2) | **12 (live switch)** | **~10–15 MB** |
| **`Aeri` (`ytm-rs`)** *(Rust + egui)* | ~130 MB | Native UI *(WebView2 / WebKitGTK for sign-in)* | Pure Rust (`rodio`): 10-band EQ, speed/pitch/transpose, gapless, crossfade, A-B loop, SponsorBlock | 21 | ~11 MB installer (~36 MB installed) |
| **`Pear Desktop`** *(Electron)* | ~350–650 MB | Chromium + Node.js (Electron) | Browser `<audio>` + plugin ecosystem | Multi (web UI) | ~107 MB installer (~397 MB installed) |
| **`YouTube Music in Chrome`** | ~450–900+ MB *(browser + tab)* | Full Chromium Browser | Browser `<audio>` (no native DSP/EQ/reverb) | Multi (web UI) | ~300+ MB |

> [!TIP]
> Launch in ultra-low-RAM CPU mode anytime with `YTM_CPU=1 ytmusic-rs` (Windows PowerShell: `$env:YTM_CPU=1; .\ytmusic-rs.exe`).

---

## Feature Matrix

| Category | Capabilities |
| :--- | :--- |
| **12-Language Live i18n** | Instant runtime language switching (zero restart) across **12 languages**: Türkçe, English, Español, Deutsch, Français, Português, Русский, 日本語, 한국어, 简体中文, Italiano, العربية. |
| **5 Curated Theme Presets** | **Apple Liquid Glass**, **Obsidian OLED**, **Midnight**, **Warm Paper**, and **Sunset Rose** — 100% custom glass UI controls (zero OS/Fluent widget artifacts), adaptive cover-color accents, and a resizable sidebar. |
| **GPU Reactive Visuals & FFT** | Shared music-reactive ambient color backdrop behind the stage, Liquid Glass right panel, Focus Mode, and Mini Player + **20-band real-time FFT live audio spectrum** with configurable quality and motion intensity. |
| **Lyrics & Karaoke (`F11`)** | Synced lyrics from InnerTube + **LRCLib** automatic fallback, direct letter-by-letter luminous white glow sweep, **live lyric translation** into your chosen language, click-to-seek lines, `±0.25s` nudges, and **custom exact offset entry** (`±60s`, seconds or `ms`). |
| **Studio-Grade Pure-Rust DSP** | **15-band ISO Biquad Equalizer** (Flat / Bass / Vocal / Rock / Electronic + custom bands) with **soft-knee limiter**; **Playback Speed, Pitch & Stereo Reverb** with 1-click **Normal**, **Slowed + Reverb**, and **Nightcore** presets; **Gapless playback**, **Crossfade** (2s–8s), **Loudness normalization**, **Skip Silence**, **A-B Loop** (visual markers on the scrubber), and true Low / Normal / High quality selection. |
| **Integrations & Importer** | **Discord Rich Presence** (cover art + timestamps), **ListenBrainz** & **Last.fm** real-time scrobbling, and **Zero-Auth Spotify Playlist Importer** (import any public `open.spotify.com/playlist/…` URL straight into YouTube Music — no Spotify API credentials needed). |
| **Desktop & Mini Player** | **Launch at OS startup** (Windows / Linux / macOS, toggleable in Settings), **Liquid Glass Mini Player (`Ctrl+M`)** with **Always-on-Top** pin, **Global Media Hotkeys** (`Ctrl+Alt+…` on Windows), **Windows SMTC** media overlay, **System Tray** background playback, and **Hover-to-Prefetch** stream resolution. |
| **SponsorBlock & Discovery** | Privacy-preserving **SponsorBlock** (skip non-music segments, intros, outros, and sponsor reads), Home/Explore/Charts by country (`Global`, `TR`, `US`, `GB`, `DE`), instant search suggestions, categorized filters, **Song Comments**, and **In-List Filter Bar** inside playlists, albums, liked songs, history, downloads, and local files. |
| **Offline Library & Analytics** | 1-click **tagged `.m4a` offline downloads** (embedded cover art & tags via `lofty`), **Local Files** playback (`mp3`, `m4a`, `flac`, `wav`, `ogg`, `opus`), **Listening Stats** (both *My YouTube Account* & *This App* Wrapped-style views), **Sleep Timer**, **Stats for Nerds**, live **Logs & Startup Timing**, and **GitHub Releases Auto-Update** alerts. |
| **Security & Packaging** | 2-stage zero-detection **Google Sign-In** with automatic background cookie refresh and **ChaCha20-Poly1305** encrypted cookie storage backed by the OS credential store (Windows Credential Manager, macOS Keychain, Linux Secret Service). Automated **1-click Windows Inno Setup `.exe` installer**, portable `.zip`, Linux & macOS tarballs, and SHA-256 checksums on every GitHub Release. |

See [FEATURES.md](FEATURES.md) for the full feature breakdown.

---

## Installation

### Windows — 1-Click Installer (Recommended)

1. Download **`ytmusic-rs-setup-<tag>-windows-x86_64.exe`** from [GitHub Releases](https://github.com/mahirburaktekin/ytmusic-rs/releases).
2. Run the Inno Setup installer (per-user install, no administrator rights required, clean Start Menu & uninstaller integration).
3. Optional: install [`yt-dlp`](https://github.com/yt-dlp/yt-dlp) on your `PATH` (or set `YTM_YT_DLP`) for fallback stream extraction and offline `.m4a` downloads.

### Windows — Portable `.zip`

1. Download **`ytmusic-rs-portable-<tag>-windows-x86_64.zip`** from [GitHub Releases](https://github.com/mahirburaktekin/ytmusic-rs/releases).
2. Extract anywhere and launch `ytmusic-rs.exe`.

### Linux (`x86_64`)

1. Download **`ytmusic-rs-<tag>-linux-x86_64.tar.gz`** from [GitHub Releases](https://github.com/mahirburaktekin/ytmusic-rs/releases).
2. Extract and run:
   ```sh
   tar -xzf ytmusic-rs-*-linux-x86_64.tar.gz
   ./ytmusic-rs
   ```

### macOS (`aarch64` / Apple Silicon)

1. Download **`ytmusic-rs-<tag>-macos-aarch64.tar.gz`** from [GitHub Releases](https://github.com/mahirburaktekin/ytmusic-rs/releases).
2. Extract and run:
   ```sh
   tar -xzf ytmusic-rs-*-macos-aarch64.tar.gz
   ./ytmusic-rs
   ```

### Building from Source (Windows / Linux / macOS)

**Prerequisites:**
- **Rust 1.96+** (`rustup update stable`)
- Optional (fallback stream resolver & `.m4a` offline downloads): [`yt-dlp`](https://github.com/yt-dlp/yt-dlp) on `PATH`
- **Linux (Debian / Ubuntu)** build dependencies:
  ```sh
  sudo apt-get install -y \
    libasound2-dev \
    libwayland-dev \
    libxkbcommon-dev \
    libdbus-1-dev \
    libfontconfig1-dev \
    pkg-config
  ```

**Build & run:**
```sh
git clone https://github.com/mahirburaktekin/ytmusic-rs.git
cd ytmusic-rs
cargo run --release
```

**Useful launch modes:**
```sh
# Ultra-low-RAM (~50 MB) CPU software renderer mode:
YTM_CPU=1 cargo run --release

# Fully offline mock backend for UI testing without network access:
YTM_BACKEND=mock cargo run --release

# Explicit software renderer selection via Slint:
SLINT_BACKEND=winit-software cargo run --release
```

### Signing In with Google

Open **Settings → Account** or click **Sign in with Google** in any Library view:

1. **Sign in with Google (Recommended):** Opens an isolated 2-stage zero-detection browser window directly to `music.youtube.com`. Once signed in, the session cookie is captured automatically, the window closes, and cookies refresh automatically in the background.
2. **Manual Cookie Header:** Optionally paste a `Cookie` header from browser DevTools in Settings → Account.

> [!NOTE]
> Your Google password is never seen or stored by `ytmusic-rs`. Session cookies are encrypted on disk with ChaCha20-Poly1305 using a key stored in your OS credential store (Windows Credential Manager, macOS Keychain, or Linux Secret Service) and wiped immediately when you click **Sign out**.

---

## Keyboard Shortcuts

Press `?` anywhere inside the app to view the interactive shortcut overlay.

### In-App Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Space` | Play / Pause |
| `←` / `→` | Seek backward / forward 5 seconds |
| `Ctrl` + `←` / `→` | Previous / Next track |
| `↑` / `↓` | Volume +5% / −5% |
| `M` | Mute / Unmute |
| `Ctrl` + `M` | Toggle Liquid Glass Mini Player |
| `L` | Like / Unlike current track |
| `Ctrl` + `K` or `Ctrl` + `F` | Focus Search |
| `Alt` + `←` | Navigate back |
| `F11` | Toggle Fullscreen Karaoke / Focus Mode |
| `?` | Toggle Keyboard Shortcuts overlay |
| `Esc` | Close active overlay / Detail View / Focus Mode |

### Global Media Hotkeys *(Windows — toggleable in Settings)*

| Global Shortcut | Action |
| :--- | :--- |
| `Ctrl` + `Alt` + `Space` | Play / Pause (works while minimized or in games) |
| `Ctrl` + `Alt` + `→` | Next track |
| `Ctrl` + `Alt` + `←` | Previous track |
| `Ctrl` + `Alt` + `L` | Like / Unlike current track |

---

## Architecture

`ytmusic-rs` is organized as a clean 4-crate Cargo workspace so UI rendering, InnerTube networking, and real-time audio DSP stay strictly decoupled:

| Crate | Path | Responsibility |
| :--- | :--- | :--- |
| **`ytm-core`** | `crates/core` | Domain models (tracks, albums, artists, playlists, lyrics, comments), queue logic, and typed cross-thread messaging protocol |
| **`ytm-api`** | `crates/api` | YouTube Music InnerTube client (home, explore, search, library, lyrics, comments, radio, likes, playlists), 2-stage Google browser auth, and warm `yt-dlp` worker pool |
| **`ytm-player`** | `crates/player` | Pure-Rust audio engine (`symphonia` + `rodio`): streaming range cache, seeking, gapless playback, crossfade, 15-band ISO Biquad EQ + soft-knee limiter, speed/pitch/stereo reverb DSP, skip silence, A-B loop, loudness normalization, and 20-band FFT spectrum analysis |
| **`ytmusic-rs`** | `app` | Slint 1.19 GPU/CPU UI (5 theme presets, 12-language live i18n, Liquid Glass Mini Player, Focus Mode), modular controller, 8-worker disk-cached art manager, LRCLib + translation, SponsorBlock, Discord RPC, ListenBrainz/Last.fm scrobbling, Spotify importer, tagged `.m4a` downloader, local files, listening stats, OS startup management, Windows SMTC, global hotkeys, and system tray |

The UI thread only handles layout, rendering, and input; all networking, decoding, artwork fetching, scrobbling, and prefetching run asynchronously on dedicated worker threads over bounded channels.

---

## Configuration & Environment Variables

User preferences, session state, encrypted cookies, and local listening stats (`stats.json`) are stored in:

- **Windows:** `%APPDATA%\ytmusic-rs`
- **Linux / macOS:** `~/.config/ytmusic-rs`

| Variable | Default | Description |
| :--- | :--- | :--- |
| `YTM_CPU` | *(unset)* | Set to `1` to opt into the ultra-low-RAM (~50 MB) `winit-software` CPU renderer |
| `SLINT_BACKEND` | *(auto)* | Override the Slint renderer/backend directly (e.g., `winit-software`) |
| `YTM_COOKIE` | *(none)* | Raw `music.youtube.com` `Cookie` header (overrides saved session) |
| `YTM_LANG` | `tr` | InnerTube API content language |
| `YTM_REGION` | `TR` | InnerTube API region / default Charts country |
| `YTM_YT_DLP` | `yt-dlp` | Custom path to the `yt-dlp` executable if not on `PATH` |
| `YTM_AUTH_BROWSER` | *(auto)* | Custom Chromium/Edge/Brave binary path for Google sign-in |
| `YTM_BACKEND` | `real` | Set to `mock` to run offline with built-in sample data |
| `YTM_DEBUG` | *(off)* | Set to `1` to enable verbose diagnostic logging |

---

## Testing

```sh
# Offline unit, DSP, i18n, and parser test suite across all 4 crates
cargo test --workspace

# Live end-to-end audio stream & decode verification (no speakers required, uses internet)
cargo test --release -p ytmusic-rs --test live_playback -- --ignored --nocapture

# Live YouTube Music InnerTube API integration tests (uses internet)
cargo test -p ytm-api --test live -- --ignored
```

---

## 🇹🇷 Türkçe Özet

<details>
<summary><strong>Türkçe özet ve hızlı başlangıç için tıklayın</strong></summary>

### `ytmusic-rs` Nedir?

**`ytmusic-rs`**, Electron, Chromium veya WebView2 kullanmadan **%100 Saf Rust + Slint 1.19** ile geliştirilmiş, ultra hafif ve yüksek akıcılıklı bir YouTube Music masaüstü istemcisidir.

- **Çift Modlu Çizici:** Varsayılan **GPU (OpenGL) 144 Hz** modunda müziğe duyarlı Liquid Glass arka plan ve 20 bant canlı FFT ses spektrumuyla akıcı çalışır; `YTM_CPU=1` ile **CPU (~50 MB RAM)** yazılım çizicisi modunda minimum bellek tüketir.
- **12 Dilde Anlık Arayüz & 5 Tema Stili:** Uygulamayı yeniden başlatmadan Türkçe, İngilizce, Almanca, Fransızca, İspanyolca, Portekizce, Rusça, Japonca, Korece, Çince, İtalyanca ve Arapça arasında geçiş yapın. *Apple Liquid Glass*, *Obsidian OLED*, *Midnight*, *Warm Paper* ve *Sunset Rose* temaları arasında anında seçim yapın.
- **Stüdyo Düzeyinde Ses Motoru (`symphonia` + `rodio`):** 15 bant ISO Ekolayzır + soft-knee limiter, **Hız / Pitch / Stereo Yankı** (*Slowed + Reverb*, *Nightcore*), **Aralıksız Çalma (Gapless)**, **Crossfade**, **Sessizliği Atla**, **A-B Tekrar**, **SponsorBlock** ve **Ses Normalizasyonu**.
- **Karaoke & Çeviri (`F11`):** LRCLib destekli senkronize şarkı sözleri, harf bazlı beyaz parıltılı karaoke geçişi, anlık söz çevirisi, `±0.25s` düğmeleri ve özel değer girilebilen (`±60s` / `ms`) gecikme ayarı.
- **Entegrasyonlar & Masaüstü:** **Bilgisayar açılışında otomatik başlatma** (Ayarlar'dan kapatılabilir), **Discord Rich Presence**, **ListenBrainz & Last.fm Scrobbling**, **Yetkilendirmesiz Spotify Çalma Listesi İçe Aktarma**, **Mini Oynatıcı (`Ctrl+M`)** + Her Zaman Üstte sabitleme, **Sistem Geneli Medya Kısayolları (`Ctrl+Alt+…`)**, **Windows SMTC**, **Sistem Tepsisi**, liste içi hızlı arama filtresi, şarkı yorumları, dinleme istatistikleri ve etiketli çevrimdışı `.m4a` indirme.
- **Kurulum:** [GitHub Releases](https://github.com/mahirburaktekin/ytmusic-rs/releases) sayfasından tek tıkla **Windows Setup `.exe`** (Inno Setup) kurulumunu veya taşınabilir `.zip` arşivini indirebilir ya da `cargo run --release` ile kaynak koddan derleyebilirsiniz.

</details>

---

## License & Legal Notice

This project is open source under the [MIT License](Cargo.toml).

`ytmusic-rs` uses YouTube Music's unofficial internal (InnerTube) API and is not affiliated with, endorsed by, or connected to Google or YouTube. Intended for personal use.
