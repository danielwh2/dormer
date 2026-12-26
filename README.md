# Dormer

Dormer lets Mac apps, scripts and AI agents open web pages, click buttons, inspect layouts and take screenshots. It can also turn a local HTML animation into an MP4.

**Early alpha.** APIs may change. Dormer runs on Apple Silicon Macs with macOS 14 or later.

## Which engine should I use?

- **WebKit** is the default. Use it for live websites, sign-in flows or a web view inside your app. You can click and scroll in the background without moving your cursor. WebKit needs a logged-in Mac desktop.
- **Scene** is an experimental Rust engine for trusted local HTML. You control the clock, so you can pause an animation, inspect the layout or try a change on a copy of the page. It supports a subset of browser APIs and CSS.

## Try it locally

From the repository root, run `make` to build the CLI. You’ll need Apple’s Command Line Tools, [Blood](https://github.com/anomalyco/blood) 0.0.19, Rust and Cargo. If you already have the SDK, use `bin/dormer` in the extracted folder instead of `build/dormer`.

This example schedules a title change after 50 milliseconds. With Scene’s clock paused, the title stays the same until you advance time.

```sh
build/dormer session <<'JSONL'
{"name":"preview_open","arguments":{"url":"about:blank","backend":"scene","clock":"manual"}}
{"name":"preview_evaluate","arguments":{"expression":"document.title = 'Waiting'; setTimeout(() => document.title = 'Ready', 50)"}}
{"name":"preview_evaluate","arguments":{"expression":"document.title"}}
{"name":"clock_step","arguments":{"mode":"manual","deltaMs":50}}
{"name":"preview_evaluate","arguments":{"expression":"document.title"}}
{"name":"preview_close"}
JSONL
```

Look for `{"value":"Waiting"}` before the clock step and `{"value":"Ready"}` after it. Run `build/dormer list` to see every tool and its arguments.

## Use Dormer in a project

- **Mac apps** · [Embed a view with Swift](sdk/README.md#desktop-in-swift) or [use C or Rust](sdk/README.md#c-and-rust).
- **Scripts** · Keep a session open from [Node.js or TypeScript](sdk/README.md#node-and-typescript) or [Python](sdk/README.md#terminal-ui-or-python-39).
- **AI agents** · [Connect an MCP client](sdk/README.md#agent-configuration) using `build/dormer mcp`.
- **Video** · [Export a Scene animation](sdk/README.md#direct-video-export) as H.264 or HEVC.

The [SDK guide](sdk/README.md) covers setup, examples and limitations. The [benchmarks](BENCHMARKS.md) show where Dormer, Chromium and FFmpeg each perform best.

## Run the tests

Run `make test-scene` for offline engine and embedding tests. Run `make verify` for the full browser, media and SDK suite, including temporary local HTTP fixtures. Full verification also needs Swift 5.9+, Python 3.9+, Node.js 24 and FFmpeg.

[Report a bug](https://github.com/danielwh2/dormer/issues) · [MIT license](LICENSE)
