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
  <a href="#how-the-api-works">API</a> ·
  <a href="#m4-pro-benchmarks">Benchmarks</a> ·
  <a href="sdk/README.md">SDK Guide</a>
</p>

---

> [!WARNING]
> **Dormer is in early alpha.** It will keep getting better, but expect bugs and breaking changes for now. If something goes wrong, please [open an issue](../../issues).

Use WebKit for remote sites and embedded web views. Use the experimental Rust Scene backend for trusted local HTML that needs a controllable clock, replayable forks or layout inspection without a screenshot. Both use the same Blood contracts and ship in the SDK.

## Capabilities

| Domain | What you get |
| --- | --- |
| **Background Browser (`preview_*`)** | Windowless or cloaked display-backed tabs (`alpha = 0`, out of Cmd+Tab), real `isTrusted` clicks/keys/scroll/uploads without touching your cursor, parallel multi-tab multiplexing, Shadow DOM and iframe piercing, Set-of-Mark screenshots, downloads, asset blocking, cookie inspection, and persistent UUID profiles with `preview_handoff` for login/2FA. |
| **Local App Hosting (`kit://app/`)** | Pinned `O_NOFOLLOW` root descriptor, RFC 9110 `206` byte-range video streaming, and bidirectional JS/native IPC for embedding web UIs inside native shells. |
| **Scene** | Query, diff, audit and render frames. Step manual time and fork local tabs. See the [Scene workflow and limits](sdk/README.md#scene-backend). |
| **Hardware Media (`media_*`, `film_frames`, `image_thumbnails`)** | Video and image probing, 1 to 24 frame timestamp-labelled contact sheets, hardware H.264/HEVC MP4 transcoding, and orientation-aware batch JPEG thumbnails. |

## How the API works

Run `build/dormer list` for the current tool schemas. The [SDK guide](sdk/README.md) covers [browser actions](sdk/README.md#browser-actions), [Scene](sdk/README.md#scene-backend), [MCP](sdk/README.md#agent-configuration), [embedding](sdk/README.md#c-and-rust) and [result fields](sdk/README.md#tool-results).

## M4 Pro benchmarks

[Phase 1 measurements](BENCHMARKS.md) include process launch, prepared navigation, repeated capture, memory, codec quality and the cases where Chromium or FFmpeg won. These measurements predate the optional worker.

## Build from source

Consumers using `dist/Dormer` need no Blood install. To build and verify from source on Apple Silicon (macOS 14+, Command Line Tools, [Blood](https://github.com/anomalyco/blood) 0.0.19, Swift 5.9+, Rust and Cargo (tested with 1.97.1), Python 3.9+, Node 24, FFmpeg):

```sh
make test-scene  # Offline Rust, Blood and C checks. Requires IOSurface access.
make verify      # Also runs live browser, media and SDK integration checks.
(cd dist && shasum -a 256 -c Dormer-macos-arm64.zip.sha256)
make phase1      # Full verification, layout comparisons and benchmark receipts.
```

Run `python3 -B bench/layout.py --responsive` after building to compare six viewport sizes with WebKit and the Chromium headless shell. The [Makefile](Makefile) lists optional Metal, worker, React, Web Platform Test and leak checks.

## Honest limits

- The packaged SDK targets Apple Silicon with macOS 14+. WebKit needs a logged-in desktop session. Scene has limited DOM, CSS and locale coverage. Use trusted local files only.
- Scene draws no list bullets, underlines, strike-through or select arrows, and `<b>` starts a new line. Table cells cannot span rows. A missing local image or stylesheet stops the page from opening.
- Cookie writes (`preview_set_cookies`) are scoped to `dormer_test_*` test preferences on ephemeral loopback pages; real login sessions stay inside WebKit via persistent UUID profiles and `preview_handoff`.
- Detached WebKit views use DOM clicks by default. Use `offscreen:true` for trusted background clicks, key presses and wheel events. Typing and selection use DOM events.
- Background focus/visibility tests sample across actions rather than intercepting every WindowServer frame, so sub-millisecond transient flashes cannot be mathematically ruled out.
- Snapshots read DOM and ARIA (including open Shadow DOM and same-origin iframes), not the OS accessibility tree or cross-origin iframes.
- Standalone sessions register an undocumented WebKit drawing preference (`WebKitDebugAcceleratedDrawingEnabled=false`) for lower GPU RAM; pass `DORMER_SYSTEM_DRAWING=1` for system defaults.
- Direct C ABI and Node-API calls run synchronously on the main thread; use `Session` or `bin/dormer mcp` for non-blocking parallel work.

[SDK guide](sdk/README.md) · [Benchmarks](BENCHMARKS.md)
