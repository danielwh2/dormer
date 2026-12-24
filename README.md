<h1 align="center">Blood Native Kit</h1>

<p align="center">
  <strong>Zero-distraction background browser automation, embedded WebKit views, and Apple Silicon hardware media from one tiny macOS runtime.</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/version-2.0.0-18191b?style=flat-square&labelColor=26282d" alt="Version 2.0.0" />
  <img src="https://img.shields.io/badge/macOS-14%2B%20Apple%20Silicon-18191b?style=flat-square&labelColor=26282d" alt="macOS 14+ Apple Silicon" />
  <img src="https://img.shields.io/badge/tools-30%20native-18191b?style=flat-square&labelColor=26282d" alt="30 Native Tools" />
  <img src="https://img.shields.io/badge/CLI%20%2B%20MCP-444%20KB-18191b?style=flat-square&labelColor=26282d" alt="444 KB CLI and MCP" />
  <img src="https://img.shields.io/badge/SDK-2.2%20MB-18191b?style=flat-square&labelColor=26282d" alt="2.2 MB SDK" />
  <img src="https://img.shields.io/badge/core-Blood%20%2B%20ObjC-18191b?style=flat-square&labelColor=26282d" alt="Blood and Objective-C" />
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MIT-18191b?style=flat-square&labelColor=26282d" alt="MIT License" /></a>
</p>

<p align="center">
  <a href="#architecture">Architecture</a> ·
  <a href="#how-the-api-works">API</a> ·
  <a href="#m4-pro-benchmarks">Benchmarks</a> ·
  <a href="sdk/README.md">SDK Guide</a> ·
  <a href="INTEGRATION.md">Host Integration</a>
</p>

---

Built to replace Chromium (`216 MB`) and FFmpeg (`86 MB`) inside desktop apps and AI agent harnesses. It runs background tabs in Apple's native WebKit without moving your cursor or stealing focus, processes video on Apple Silicon's hardware media engine, and ships as a self-contained `2.2 MB` SDK that requires no Blood compiler on consumer machines.

## Architecture

One Blood core owns all tool contracts, strict validation, and wire framing. Capabilities register through a central Blood registry so new native macOS domains (Vision OCR, motion analysis, CoreML, PDF) plug in without touching core routing.

```mermaid
flowchart LR
  subgraph Core["Blood Core (Schemas · Validation · JSON-RPC)"]
    R["Capability Registry"]
    R --> W["web (20 tools)"]
    R --> M["media (4 tools)"]
    R --> SC["scene (6 tools, macOS)"]
    R -.-> F["+ future domains"]
  end

  subgraph Native["Native Apple Frameworks (macOS 14+)"]
    W --> WK["WKWebView · NSEvent · Downloads"]
    M --> AV["AVFoundation · VideoToolbox · ImageIO"]
  end

  subgraph Surfaces["5 Embeddable Surfaces (dist/BloodNativeKit)"]
    WK & AV --> S1["SwiftPM XCFramework (AppKit · SwiftUI)"]
    WK & AV --> S2["C ABI · Rust · GPUI NativeView"]
    WK & AV --> S3["Node-API · TypeScript · Effect"]
    WK & AV --> S4["Python 3.9+ · CLI · JSONL Session"]
    WK & AV --> S5["stdio MCP Server (444 KB binary)"]
  end
```

## Capabilities

| Domain | What you get |
| --- | --- |
| **Background Browser (`preview_*`)** | Windowless or cloaked display-backed tabs (`alpha = 0`, out of Cmd+Tab), real `isTrusted` clicks/keys/scroll/uploads without touching your cursor, parallel multi-tab multiplexing, Shadow DOM and iframe piercing, Set-of-Mark screenshots, downloads, asset blocking, cookie inspection, and persistent UUID profiles with `preview_handoff` for login/2FA. |
| **Local App Hosting (`kit://app/`)** | Pinned `O_NOFOLLOW` root descriptor, RFC 9110 `206` byte-range video streaming, and bidirectional JS/native IPC for embedding web UIs inside native shells. |
| **Hardware Media (`media_*`, `film_frames`, `image_thumbnails`)** | Video and image probing, 1 to 24 frame timestamp-labelled contact sheets, hardware H.264/HEVC MP4 transcoding, and orientation-aware batch JPEG thumbnails. |

## How the API works

Every surface on a platform talks to the same catalog: 30 tools on macOS, 24 on Linux.

**TypeScript / Node (async parallel background tabs)**

```ts
import { Session } from './lib/index.mjs';

const kit = new Session();
try {
  await kit.call('preview_open', { url: 'https://example.org/', offscreen: true, safari: true });
  const shot = await kit.call('preview_snapshot', { marks: true });
  await kit.call('preview_act', { action: 'click', locator: shot.interactiveElements[0].locator });
} finally {
  await kit.close();
}
```

**Swift (AppKit / SwiftUI embedded view)**

```swift
import BloodNativeKit

let tab = try BrowserTab(url: url, lockOrigin: true)
try tab.attach(to: container)
let png = try tab.capturePNG()
try tab.close()
```

**Rust / GPUI (borrowed `WKWebView` via C ABI)**

```rust
let view = unsafe { attach("default", window, cx)? }; // returns gpui::NativeView
```

**Any AI agent harness (stdio MCP)**

```json
{
  "mcpServers": {
    "native-kit": { "command": "/absolute/path/to/BloodNativeKit/bin/bnk", "args": ["mcp"] }
  }
}
```

**Python (terminal / scripting)**

```python
from blood_native_kit import Session

with Session() as kit, kit.prepare(width=800, height=450) as tab:
    tab.navigate('https://example.org/')
    png = tab.capture_png()
```

## M4 Pro benchmarks

Measured on Apple M4 Pro (macOS 27.2.1) with `/usr/bin/footprint` against Chrome for Testing `159`, Electron `44.4`, and FFmpeg `9.0.2`.

| Workload (median) | Blood Native Kit | Chromium headless | Electron |
| --- | ---: | ---: | ---: |
| **Distribution size** | **452 KB** (`2.2 MB` full SDK) | 216.1 MB | 301.0 MB |
| **1 tab physical RAM** | **62.8 MB** | 87.6 MB | 389.3 MB |
| **5 parallel tabs physical RAM** | **103.9 MB** | 160.6 MB | n/a |
| **Warm Retina PNG (`1600x900`)** | **7.3 ms** | 82.9 ms (`11.4x` slower) | 96.6 ms (`13.2x` slower) |
| **Prepared URL to PNG** | **27.1 ms** | 93.9 ms (`3.5x` slower) | 118.0 ms (`4.4x` slower) |
| **Launch to first PNG** | 240.1 ms | **182.0 ms** | 376.9 ms |
| **Launch to trusted click + PNG** | 255.2 ms | **186.6 ms** | n/a |

Media: a 12-frame timestamp-labelled contact sheet took **160.3 ms** vs FFmpeg's **846.8 ms** (`5.3x` faster), and hardware H.264/HEVC encoding used **10.4 to 11.2 MB** RAM vs FFmpeg's **55.8 to 58.0 MB** (HEVC `1.6x` faster). Single-frame extraction was faster in FFmpeg (`54.3 ms` vs `80.5 ms` due to one-shot CLI init). See [BENCHMARKS.md](BENCHMARKS.md) and [bench/receipts.json](bench/receipts.json).

## Build from source

Consumers using `dist/BloodNativeKit` need no Blood install. To build and verify from source on Apple Silicon (macOS 14+, Command Line Tools, [Blood](https://github.com/anomalyco/blood) 0.0.19, Swift 5.9+, Rust 1.85+, Python 3.9+, Node 24, FFmpeg):

```sh
make verify
(cd dist && shasum -a 256 -c BloodNativeKit-macos-arm64.zip.sha256)
make bench
```

On Linux (Arch and Omarchy, x86-64) the same commands build the WebKitGTK backend in a running Wayland or X11 session:

```sh
sudo pacman -S webkit2gtk-4.1 gtk3 ffmpeg clang nodejs rust
BLOOD=/path/to/blood make verify
(cd dist && sha256sum -c BloodNativeKit-linux-x86_64.zip.sha256)
```

The `linux` link in `runtime/package.blood` lists the Arch include paths from `pkg-config --cflags webkit2gtk-4.1`; adjust them for other distributions. `make test` reads window state for its background probe, so set `SWAYSOCK` (a headless sway works) or `HYPRLAND_INSTANCE_SIGNATURE`.

## Honest limits

- The Linux build targets x86-64 with WebKitGTK 4.1 on GTK 3. Hidden tabs render in a `GtkOffscreenWindow` with no compositor surface and no focus; `open:true`, a visible `preview_handoff` and `native` input attach a normal GTK window. GTK still needs a display connection (Wayland or X11) to start.
- Linux input synthesizes GDK events for the WebKit view, which WebKitGTK delivers as `isTrusted`; `Command` modifiers map to Super. Linux media uses libavcodec: `h264_vaapi`/`hevc_vaapi` when `/dev/dri/renderD128` exists, otherwise libx264/libx265, and `hardware` reports which one ran. The Linux SDK has no Swift or AppKit package.
- Linux links no Scene engine, so its catalog omits `scene_query`, `scene_diff`, `scene_audit`, `tab_fork`, `clock_step` and `scene_render`, and `backend:"scene"`, `clock:"manual"` and `iosurfaceIds` fail with `unsupported_backend`. `backend:"auto"` opens a WebKitGTK tab.

- macOS 14+ Apple Silicon only, and background WebKit still requires a logged-in GUI session.
- Cookie writes (`preview_set_cookies`) are scoped to `bnk_test_*` test preferences on ephemeral loopback pages; real login sessions stay inside WebKit via persistent UUID profiles and `preview_handoff`.
- Clicks, double-clicks, key presses, wheel scrolls, and file uploads dispatch native OS responder events (`isTrusted === true`); `hover` (unless `native: true`), `right_click`, `type`, and `select_option` default to DOM events.
- Background focus/visibility tests sample across actions rather than intercepting every WindowServer frame, so sub-millisecond transient flashes cannot be mathematically ruled out.
- Snapshots read DOM and ARIA (including open Shadow DOM and same-origin iframes), not the OS accessibility tree or cross-origin iframes.
- Standalone sessions register an undocumented WebKit drawing preference (`WebKitDebugAcceleratedDrawingEnabled=false`) for lower GPU RAM; pass `BNK_SYSTEM_DRAWING=1` for system defaults.
- Direct C ABI and Node-API calls run synchronously on the main thread; use `Session` or `bin/bnk mcp` for non-blocking parallel work.

[SDK Guide](sdk/README.md) · [Host Integration](INTEGRATION.md) · [Contributor & Agent Guide](AGENTS.md) · [Benchmarks](BENCHMARKS.md)
