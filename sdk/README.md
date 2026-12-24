# Blood Native Kit SDK

Use the extracted `BloodNativeKit` folder on Apple Silicon, macOS 14+, or Linux x86-64 with WebKitGTK 4.1 (GTK 3). The Linux folder ships `lib/libbnk.so` and the CLI, Python, Node, C and Rust clients; the Swift and AppKit host is macOS only. The SDK includes its runtime. Consumers need no Blood compiler. WebKit requires a logged-in desktop session, including for offscreen capture. In the source repo, run `make package` and change into `dist/BloodNativeKit` before trying the commands below.

| Host | Entry point | Lifetime |
| --- | --- | --- |
| AppKit or SwiftUI (macOS) | Local Swift package `BloodNativeKit` | Retain one `BrowserTab` per view on the main actor |
| Terminal UI or script | Python `Session` or `bin/bnk session` | One subprocess per independent session |
| Agent | `bin/bnk mcp` | One stdio connection per trusted client |
| Node or TypeScript | `lib/index.mjs` | Async `Session` per child or direct `call` on main thread |
| C, Rust or another native host | `include/bnk.h` and `lib/libbnk.dylib` (`libbnk.so` on Linux) | One runtime per process, main-thread calls |

## Discover and run

`bin/bnk list` prints the same input schemas as `tools.json` and MCP `tools/list`. Send only the listed keys. Use a single command for a media job or keep a process open for a sequence. This offline example uses one tab and no network access.

```sh
bin/bnk session <<'JSONL'
{"name":"preview_open","arguments":{"url":"about:blank","tabId":"demo"}}
{"name":"preview_evaluate","arguments":{"tabId":"demo","expression":"6 * 7"}}
{"name":"preview_close","arguments":{"tabId":"demo"}}
JSONL
```

Each line produces one JSON object. The middle reply is `{"value":42}`. On `{"error":"…"}`, correct the arguments or handle the failure before continuing. Untagged commands run serially. A lost response can follow a successful write or click. Check state before retrying. Close stdin to exit. Requests have a 1 MiB limit.

### Concurrent sessions

Send `{"v":2,"id":7,"name":"preview_status","arguments":{"tabId":"demo"}}`. Read `{"v":2,"id":7,"result":{...}}` and check `result.error` and `result.code`. Use a unique number or string for each outstanding request. Results can arrive out of order. Runtime operations on one tab share a queue, media jobs share a worker and up to 32 commands can be outstanding. Validation errors can return immediately. MCP uses its own JSON-RPC IDs. The catalog carries `_meta.version` and `_meta.capability`.

### Browser actions

- By default the view is detached. For background input use `offscreen:true` to attach it to a transparent window. `open:true` requests a visible window instead. Desktop hosts own their activation policy and attached views.
- Take `preview_snapshot` with `marks:true` for an annotated PNG and `interactiveElements`. Each entry has a CSS `box`, a `mark` and a `ref`. Pass `locator:"aria-ref=e1"` using the returned ref, a CSS selector or a coordinate pair to `preview_act`. Refresh references after layout changes.
- Background clicks, double clicks, key presses and wheel events use the responder chain. `native:true` also creates a backing window for a detached view. `type`, `select_option`, `right_click` and default `hover` use DOM events. `press_key` accepts Enter, Tab, Space, Escape or ArrowLeft/Right/Up/Down and `modifiers` such as `Shift+Command`.
- `preview_wait_for` takes `condition` of `selector`, `text`, `url` with `value`, or `network_idle` for a 300 ms quiet interval based on the main document, fetch/XHR and resource timing. Use `timeoutMs` from 100 to 60000. `safari:true` sets a desktop Safari UA. `blockAssets:true` blocks images, fonts, media and a small set of ad/tracker URL patterns.
- With `popups:true`, permitted GET links targeting a new window open a separate tab. Read `popup.opened` from `preview_events` on the parent. Pass an absolute `downloadDirectory` to save downloads under generated names. Read `download.finished` for the path. For `upload_file`, configure `uploadRoot` and `lockOrigin:true` or a local root, then provide a file input locator and a single regular filename up to 16 MiB. Close the tab to release staged copies.
- Use a dedicated UUID `profile` for persistent state. `preview_handoff` with `show:true` reveals that tab for the operator. `show:false` returns the same view to the background. Cookie writes accept a `cookies` map of `bnk_test_` preferences on ephemeral 127.0.0.1 fixtures only. Keep authentication in WebKit and restrict access to sensitive tools in the host.

## Desktop in Swift

Use **Add Local** in Xcode and select the extracted folder. In SwiftPM, add `.package(path: "../BloodNativeKit")` to the app's dependencies and `.product(name: "BloodNativeKit", package: "BloodNativeKit")` to its target. Use macOS 14 or later. The included static XCFramework links Apple frameworks and system zlib automatically.

```swift
import AppKit
import BloodNativeKit

@MainActor
final class Preview {
    let tab: BrowserTab

    init(container: NSView, url: URL) throws {
        tab = try BrowserTab(url: url, lockOrigin: true)
        try tab.attach(to: container)
    }

    func capture() throws -> Data { try tab.capturePNG() }
    func close() throws { try tab.close() }
}
```

Retain `Preview` on the window controller. In SwiftUI, create a `BrowserTab` once in your model and use `BrowserView(tab: tab)` in the view body. A tab has one live view. Mount it in one container at a time and call `close()` when retiring the tab.

`try tab.navigate(to:)` changes pages. `try tab.call("preview_snapshot")` binds the tab ID. `try NativeKit.call("media_probe", ["path": file.path])` reaches media tools. `try NativeKit.tools()` lists the catalog. Catch `NativeKitError` for runtime errors. Direct calls are synchronous and can pump AppKit events. Send long background jobs to the CLI.

Run `swift run --package-path examples/Desktop Desktop https://example.org/` for a window or pass `--check` in place of the URL for an offline embedding check. The example's local dependency points two directories up to this SDK.

## Terminal UI or Python 3.9+

Add `python` to your import path. Use a worker thread in an interactive terminal loop. The client uses the standard library and locates the sibling executable. Pass `Session(executable=...)` if you copy the module separately.

```sh
PYTHONPATH=python python3 examples/capture.py https://example.org/ ./new.png
```

```python
from blood_native_kit import Session

with Session() as kit, kit.prepare(width=800, height=450) as tab:
    # Start preparation while the user or agent is choosing a URL.
    tab.navigate('https://example.org/')
    title = tab.evaluate('document.title')
    png = tab.capture_png()
    snapshot = tab.call('preview_snapshot')
```

When you already know the URL, use `kit.open(url)` directly. `prepare()` opens and captures `about:blank` before your first navigation. Local roots and origin locks require a concrete initial URL. Call `kit.call('film_frames', path=movie, seconds=[1.5])` for a single frame. `KitError` carries `tool`, `code` and `message`. Context managers release tabs and stop the process.

## Agent configuration

Set `command` to the actual absolute path of the extracted executable. Keep client-specific settings outside the kit.

```json
{"mcpServers":{"native-kit":{"command":"/absolute/path/BloodNativeKit/bin/bnk","args":["mcp"]}}}
```

For TOML clients use `[mcp_servers.native-kit]` with the same `command` and `args`. Initialize the connection and discover tools. Send `tools/call` with `params.name` and `params.arguments`. Check the JSON-RPC `error`, then `result.isError`. Read successful data from `result.structuredContent`. Inline PNGs also appear in MCP image blocks. Prefer a new absolute `output` path when tokens or transport size matter. The host controls which URLs, local roots, profiles, cookies, expressions and files the agent may access.

## Node and TypeScript

Run `node examples/preview.mts` on Node 24 for an offline check that prints `42`. Keep the files in `lib` together. `index.d.mts` describes each tool's arguments. The native binding throws on invalid requests. Use the same `tabId` for all calls on a tab.

```js
import { call } from './lib/index.mjs';
call('preview_open', { url: 'about:blank', tabId: 'demo' });
try {
  console.log(call('preview_evaluate', { tabId: 'demo', expression: '6 * 7' }).value);
} finally {
  call('preview_close', { tabId: 'demo' });
}
```

For concurrency use `import { Session } from './lib/index.mjs'`, then `const kit = new Session()` and `await kit.call(name, args)`. Always `await kit.close()` in `finally`. Run `node examples/session.mts` for two independent tabs. The optional `examples/effect.mts` uses `acquireUseRelease` with Effect 4 installed by the consuming project. Both clients expose runtime error codes on thrown errors.

## C and Rust

Compile the catalog example with `clang examples/catalog.c -Iinclude -Llib -lbnk -Wl,-rpath,@loader_path/lib -o catalog` and run `./catalog` (use `-Wl,-rpath,'$ORIGIN/lib'` on Linux). Keep the header and library from the same build. Sign the library with your app for distribution. The Rust example uses the same ABI.

```sh
rustc --edition 2021 examples/embed.rs -L lib -C link-arg=-Wl,-rpath,@loader_path/lib -o embed # Linux: -C 'link-arg=-Wl,-rpath,$ORIGIN/lib'
./embed https://example.org/
```

Call `bnk_call(name, n, json, len, NULL, 0)` once with UTF-8 byte slices. On zero inspect `blood_last_trap_msg()` immediately. Allocate the returned byte count and call `bnk_read(buffer, count)` on the same thread before the next request. Parse exactly those bytes and check `error`. A nonzero `bnk_view(tabId, len)` is a borrowed WKWebView. Detach it before `preview_close`. Keep the AppKit event loop running and serialize direct calls on the idle main thread.

Check `bnk_version() == 2` and use `bnk_request(line, len, out, capacity)` for the tagged session envelope with the same two-step buffer contract. In a GPUI 0.3 macOS project, include `examples/gpui.rs` as a module, open a detached tab, then call `unsafe { gpui_bridge::attach("default", window, cx) }`. Store the returned `NativeView` and render `.child(view.clone())`. Drop all clones before closing the tab.

## Tool results

| Tool | Result fields |
| --- | --- |
| `preview_open`, `preview_navigate`, `preview_resize`, `preview_status` | `tabId`, `url`, `title`, `loading`, `viewport`, `visible` |
| `preview_act`, `preview_evaluate`, `preview_send` | `value` containing the JSON result |
| `preview_snapshot` | Status, `dom`, `accessibilityTree`, `interactiveElements`, `consoleEntries`, `networkEntries`, optional PNG |
| `preview_capture`, `film_frames` | `text` and `screenshot` with base64 `data`, `mimeType`, `width`, `height`. With `output`, read `screenshotPath`, `width`, `height` |
| `preview_trace`, `preview_cookies`, `preview_receive` | Trace returns `consoleEntries` and `networkEntries`. Cookies returns `cookies`. Receive drains `messages` |
| `preview_wait_for` | `value` set to true on success |
| `preview_set_cookies` | `written` preference count |
| `preview_back`, `preview_forward`, `preview_reload`, `preview_handoff` | Tab status including `offscreen`, `visible` and `handoff` |
| `preview_events` | Drains up to 200 `events` with `v`, `tabId`, `type` and `data`. See `TabEvent` in `lib/index.d.mts` |
| `preview_close` | `closed` with the released ID |
| `media_probe` | `type`, `width`, `height` and image `frames` or video `duration`, `fps`, `codec`, `audioTracks` |
| `media_transcode`, `image_thumbnails` | Transcode returns `output`, `codec`, `hardware`. Thumbnails returns `paths` |
| `scene_query` | `sceneId`, `tabId`, `frameSeq`, `clockMs`, `clockMode`, `viewport`, `rasterized`, `capability`, flat `nodes` arena |
| `scene_diff` | `fromSceneId`, `toSceneId`, `capability`, `changed`, `added`, `removed`, `moved`, `resized` (and optional pixel diff on `scene`) |
| `scene_audit` | `sceneId`, `tabId`, `capability`, `issues`, `skippedChecks` |
| `tab_fork` | Cloned tab status with `forkedFrom` (requires `backend='scene'`) |
| `clock_step` | Updated `tabId`, `clockMode`, `clockMs`, `frameSeq` (requires `backend='scene'`) |
| `scene_render` | `capability`, `tabId`, `text` and `screenshot` or `screenshotPath` (or `iosurfaceId` on `backend='scene'`) |

The six Scene tools are macOS only. On Linux the catalog lists the other 24, and `backend:'scene'`, `clock:'manual'` and `iosurfaceIds` fail with code `unsupported_backend`.

Viewport dimensions and pointer coordinates use CSS pixels. PNG dimensions use backing pixels. For a screenshot click, convert each axis separately, for example `x = pixelX * viewport.width / screenshot.width`.

Use one `tabId` per live tab, up to 32 per process. The default ID is `default`. Refresh snapshot locators after a new snapshot or navigation. Accessibility data comes from DOM and ARIA including open shadow roots and same-origin frames. Detached captures can omit hardware layers. Trusted local assets use `kit://app/` with an absolute directory `root` and an ephemeral store. Only local pages have native IPC. Media paths must be absolute. Use fresh destination files. Inline PNGs are limited to 24 MiB. For `film_frames` select one of `seconds`, `frames` or `count`. Hardware H.264 and HEVC transcodes require available VideoToolbox encoders.
