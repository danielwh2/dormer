<h1 align="center">Dormer</h1>

<p align="center">
  <strong>A deterministic rendering engine in Rust, with WebKit views and hardware media for macOS.</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/version-2.0.0--preview.1-18191b?style=flat-square&labelColor=26282d" alt="Version 2.0.0-preview.1" />
  <img src="https://img.shields.io/badge/macOS-14%2B%20Apple%20Silicon-18191b?style=flat-square&labelColor=26282d" alt="macOS 14+ Apple Silicon" />
  <img src="https://img.shields.io/badge/tools-30%20native-18191b?style=flat-square&labelColor=26282d" alt="30 Native Tools" />
  <img src="https://img.shields.io/badge/core-Blood%20%2B%20Rust%20%2B%20ObjC-18191b?style=flat-square&labelColor=26282d" alt="Blood, Rust and Objective-C" />
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MIT-18191b?style=flat-square&labelColor=26282d" alt="MIT License" /></a>
</p>

<p align="center">
  <a href="#architecture">Architecture</a> ·
  <a href="#how-the-api-works">API</a> ·
  <a href="#m4-pro-benchmarks">Benchmarks</a> ·
  <a href="../../blob/v2.0.0-preview.1/sdk/README.md">SDK Guide</a> ·
  <a href="../../blob/v2.0.0-preview.1/INTEGRATION.md">Host Integration</a>
</p>

---

> [!WARNING]
> **Dormer is in early alpha.** It will keep getting better, but expect bugs and breaking changes for now. If something goes wrong, please [open an issue](../../issues).
>
> Use the [v2.0.0-preview.1](../../tree/v2.0.0-preview.1) tag. This page describes that version, and the code on `main` is older.

Use WebKit for remote sites and embedded web views. Use the experimental Rust Scene backend for trusted local HTML that needs a controllable clock, replayable forks or layout inspection without a screenshot. Both use the same Blood contracts and ship in the SDK.

## Architecture

Blood validates requests and routes them through the native host. Scene builds an immutable frame and draws it only when pixels are requested. The default macOS renderer uses Core Graphics and CoreText. An opt-in Vello backend uses Metal. Linux headless Rust builds use tiny-skia, HarfRust and Skrifa.

```mermaid
flowchart LR
  subgraph Core["Blood Core (Schemas · Validation · JSON-RPC)"]
    R["Capability Registry"]
    R --> W["web (20 tools)"]
    R --> M["media (4 tools)"]
    R --> F["scene (6 tools)"]
    F & W --> Rust["Rust Scene kernel"]
  end

  subgraph Native["Native Apple Frameworks (macOS 14+)"]
    W --> WK["WKWebView · NSEvent · Downloads"]
    Rust --> CG["Core Graphics or Vello · IOSurface"]
    CG --> AV
    M --> AV["AVFoundation · VideoToolbox · ImageIO"]
  end

  subgraph Surfaces["5 Embeddable Surfaces (dist/Dormer)"]
    WK & CG & AV --> S1["SwiftPM XCFramework (AppKit · SwiftUI)"]
    WK & CG & AV --> S2["C ABI · Rust · GPUI NativeView"]
    WK & CG & AV --> S3["Node-API · TypeScript · Effect"]
    WK & CG & AV --> S4["Python 3.9+ · CLI · JSONL Session"]
    WK & CG & AV --> S5["stdio MCP Server"]
  end
```

## Capabilities

| Domain | What you get |
| --- | --- |
| **Background Browser (`preview_*`)** | Windowless or cloaked display-backed tabs (`alpha = 0`, out of Cmd+Tab), real `isTrusted` clicks/keys/scroll/uploads without touching your cursor, parallel multi-tab multiplexing, Shadow DOM and iframe piercing, Set-of-Mark screenshots, downloads, asset blocking, cookie inspection, and persistent UUID profiles with `preview_handoff` for login/2FA. |
| **Local App Hosting (`kit://app/`)** | Pinned `O_NOFOLLOW` root descriptor, RFC 9110 `206` byte-range video streaming, and bidirectional JS/native IPC for embedding web UIs inside native shells. |
| **Scene** | Query, diff, audit and render frames. Step manual time and fork local tabs. See the [Scene workflow and limits](../../blob/v2.0.0-preview.1/sdk/README.md#scene-backend). |
| **Hardware Media (`media_*`, `film_frames`, `image_thumbnails`)** | Video and image probing, 1 to 24 frame timestamp-labelled contact sheets, hardware H.264/HEVC MP4 transcoding, and orientation-aware batch JPEG thumbnails. |

## How the API works

The catalog has 30 tools. The six Scene tools use version 3 metadata. The C ABI and tagged JSON lines remain at version 2.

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
import Dormer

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
    "dormer": { "command": "/absolute/path/to/Dormer/bin/dormer", "args": ["mcp"] }
  }
}
```

**Python (terminal / scripting)**

```python
from dormer import Session

with Session() as kit, kit.prepare(width=800, height=450) as tab:
    tab.navigate('https://example.org/')
    png = tab.capture_png()
```

## M4 Pro benchmarks

The [Phase 1 run](../../blob/v2.0.0-preview.1/BENCHMARKS.md) measured a 5.38 MB CLI and a 10.24 MB SDK ZIP. Scene opened and queried the local dashboard in 15.21 ms median from process launch. With no rasterization, one tab used 5.51 MB and five used 6.94 MB.

| Engine | Launch to PNG, ms | Prepared navigation to PNG, ms | Repeat PNG, new frame, ms | After capture, MB |
| --- | ---: | ---: | ---: | ---: |
| Scene | 19.69 | 9.12 | 5.07 | 27.88 |
| WebKit | 205.81 | 15.33 | 7.01 | 61.56 |
| Chromium | 114.10 | 33.46 | 18.52 | 79.52 |
| Electron | 268.97 | 31.63 | 17.20 | 132.31 |

All four load the same local file. Scene draws a new frame for every repeat here. When nothing changed it returns its last PNG in 0.94 ms. Chromium and Electron run with frame limits off and `optimizeForSpeed` PNGs, the [fastest settings found](../../blob/v2.0.0-preview.1/BENCHMARKS.md#rival-settings). Earlier versions of this table used slower ones. See the [raw samples](../../blob/v2.0.0-preview.1/bench/receipts.json).

A 12-tile sheet from a 5 minute 4K video takes 354 ms including launch, against 1313 ms for FFmpeg's fastest exact command. HTML to HEVC video beats parallel Chromium pages plus FFmpeg by 1.2 to 2.2 times.

**Where Dormer loses:** Chromium is faster than Dormer's WebKit at launch (114 against 206 ms) and at a full launch, click and capture run (143 against 247 ms). FFmpeg is faster for one cold frame at 720p (50 against 78 ms) and at 1080p (83 against 90 ms). HTML to H.264 above 1080p is slower than Chromium with a CPU encoder. File transcodes are within about 2% of FFmpeg, which is slightly ahead. [All results and settings](../../blob/v2.0.0-preview.1/BENCHMARKS.md).

## Build from source

Consumers using `dist/Dormer` need no Blood install. To build and verify from source on Apple Silicon (macOS 14+, Command Line Tools, [Blood](https://github.com/anomalyco/blood) 0.0.19, Swift 5.9+, Rust and Cargo (tested with 1.97.1), Python 3.9+, Node 24, FFmpeg):

```sh
git clone --branch v2.0.0-preview.1 https://github.com/danielwh2/dormer.git
cd dormer
make test-scene  # Offline Rust, Blood and C checks. Requires IOSurface access.
make verify      # Also runs live browser, media and SDK integration checks.
(cd dist && shasum -a 256 -c Dormer-macos-arm64.zip.sha256)
make phase1      # Full verification, layout comparisons and benchmark receipts.
```

### Additional checks

- `make test-metal` exercises GPU rendering, native embedding and the layout comparison on a Metal-capable Mac. It needs the Chromium headless shell and FFmpeg. `make GPU=1 package` checks the Metal path and writes `dist/Dormer-Metal-macos-arm64.zip` alongside the default SDK. Set `DORMER_SCENE_RENDERER=vello` in the application to select it. An ordinary build rejects Vello render requests. Run `make all` after a Metal build to restore the default CLI and library.
- `make test-react REACT_ROOT=/absolute/project` uses Bun and that project’s installed React and ReactDOM packages. Add `HEXI=1` and point to Hexi’s built web project to exercise its ComposerSurface and production stylesheet. The check compares labels, frame IDs and rendered pixels before and after a state update on a replay fork. Add `COMPARE=1` with `HEXI=1` for WebKit and Chromium geometry checks over loopback at 390 and 800 CSS px.
- `make test-wpt WPT_ROOT=/absolute/wpt` compares 18 static pages with the upstream pixel references from the [pinned WPT revision](https://github.com/web-platform-tests/wpt/tree/9d0d0984abf180c02278efbafcf68a5be0b24a98). Use a checkout at that revision containing the flexbox, grid, positioning and reference tests under `css/`.
- `make test-leaks` runs 64 direct fork and close cycles, then 32 streaming IOSurface cycles under macOS `leaks`.
- `cd engine && cargo test --locked --workspace` runs the standalone Rust tests on macOS or Linux. Install system fonts for the portable painter. The AppKit host, Swift SDK, IOSurface and VideoToolbox require macOS.

## Honest limits

- The packaged SDK targets Apple Silicon with macOS 14+. WebKit needs a logged-in desktop session. Scene has limited DOM, CSS and locale coverage. Use trusted local files only.
- Scene draws no list bullets, underlines, strike-through or select arrows, and `<b>` starts a new line. Table cells cannot span rows. A missing local image or stylesheet stops the page from opening.
- Cookie writes (`preview_set_cookies`) are scoped to `dormer_test_*` test preferences on ephemeral loopback pages; real login sessions stay inside WebKit via persistent UUID profiles and `preview_handoff`.
- In WebKit, clicks, double-clicks, key presses, wheel scrolls, and file uploads dispatch native OS responder events (`isTrusted === true`); `hover` (unless `native: true`), `right_click`, `type`, and `select_option` default to DOM events.
- Background focus/visibility tests sample across actions rather than intercepting every WindowServer frame, so sub-millisecond transient flashes cannot be mathematically ruled out.
- Snapshots read DOM and ARIA (including open Shadow DOM and same-origin iframes), not the OS accessibility tree or cross-origin iframes.
- Standalone sessions register an undocumented WebKit drawing preference (`WebKitDebugAcceleratedDrawingEnabled=false`) for lower GPU RAM; pass `DORMER_SYSTEM_DRAWING=1` for system defaults.
- Direct C ABI and Node-API calls run synchronously on the main thread; use `Session` or `bin/dormer mcp` for non-blocking parallel work.

[SDK Guide](../../blob/v2.0.0-preview.1/sdk/README.md) · [Host Integration](../../blob/v2.0.0-preview.1/INTEGRATION.md) · [Contributor & Agent Guide](../../blob/v2.0.0-preview.1/AGENTS.md) · [Benchmarks](../../blob/v2.0.0-preview.1/BENCHMARKS.md)
