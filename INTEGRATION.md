# Embed a runtime

For a new integration, follow the [SDK quickstart](sdk/README.md). It covers desktop views, terminal sessions, client lifetimes and [tool result fields](sdk/README.md#tool-results). The examples below show the wire protocol and native ownership rules for custom adapters. For changes to Dormer itself, see [AGENTS.md](AGENTS.md).

## Agent harnesses

Launch one process per trusted session. Keep stdin open until the last tab closes. A typical stdio client entry is

```json
{
  "mcpServers": {
    "dormer": { "command": "/absolute/path/to/dormer", "args": ["mcp"] }
  }
}
```

Claude Code and Cursor support this shape. For a TOML client such as Codex, put `command` and `args` under `[mcp_servers.dormer]`. Configure your client to inherit the logged-in GUI session. The server uses stdout exclusively for newline-framed responses. It supports `initialize`, `ping`, `tools/list` and `tools/call`. Calls on separate tabs can overlap. Match responses by JSON-RPC ID. Notifications produce no response. Check `result.isError` before using `result.structuredContent`. Inline PNGs are also MCP image blocks. For clients with small message limits, set `output` and read the returned file.

```jsonl
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"example","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"preview_open","arguments":{"tabId":"demo","url":"https://example.org/","lockOrigin":true}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"preview_snapshot","arguments":{"tabId":"demo","includeImage":true}}}
{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"preview_close","arguments":{"tabId":"demo"}}}
```

## JSON lines v2

Use `dormer session` for a long-running local process. Tagged requests can run concurrently. Use unique IDs and check `result.code` when `result.error` is present. The untagged protocol keeps ordered replies. Read `preview_events` per tab for navigation, popup, handoff and download events.

```jsonl
{"v":2,"id":1,"name":"preview_open","arguments":{"tabId":"docs","url":"about:blank"}}
{"v":2,"id":2,"name":"preview_open","arguments":{"tabId":"help","url":"about:blank"}}
{"v":2,"id":3,"name":"preview_snapshot","arguments":{"tabId":"docs","marks":true}}
```

See [session limits and actions](sdk/README.md#concurrent-sessions) and the [async Node client](sdk/examples/session.mts).

## Direct embedding

Run `make adapters` to build the [C test](tests/abi.c), [Rust example](examples/embed.rs) and [Node-API binding](examples/node.c) beside the generated dylib. The Rust example accepts an HTTP(S) URL. The [TypeScript example](examples/embed.mts) runs on Node 24 using native type stripping.

```sh
build/embed https://example.org/
node examples/embed.mts media_probe '{"path":"/absolute/clip.mp4"}'
```

Use `dormer_version()` to check ABI 2 and `dormer_request` for a synchronous v2 envelope. Include the generated `dormer.h`, link `-Lbuild -ldormer` and set an rpath to your shipped library directory. Keep `libdormer.dylib` and the header from the same build. Sign embedded libraries with your app as required by your distribution channel.

1. For direct C or Rust embedding, call `blood_thread_enter()` on the main thread and check for zero. Call `blood_thread_leave()` after the last response on that thread to release Blood’s allocation cache. On the macOS main thread call `dormer_call(name, name_len, args, args_len, out, capacity)` with UTF-8 bytes for a tool name and JSON object. `list` returns the catalog. Buffers are byte slices with no terminating NUL. Follow the generated header's aliasing rules.
2. A positive return is the required output size. If it exceeds capacity, allocate that many bytes and call `dormer_read(out, size)` on the same thread before another call. Passing `NULL, 0` as output makes this a two-step read. Reissuing a command repeats its effects. Zero from `dormer_call` indicates an ABI failure. Inspect `blood_last_trap_msg()` immediately. A successful ABI call may return an application-level JSON `error`.
3. For Scene, `dormer_scene_view(tab_id, length)` returns a borrowed NSView and `dormer_view` returns zero. Detach before closing the tab. For manual animations step the clock from the host. For an embedded WebKit view, open a tab with `open:false` and call `dormer_view(tab_id, length)`. A nonzero address is a borrowed WKWebView suitable for an NSView container. For GPUI use the [NativeView helper](sdk/examples/gpui.rs) on the window thread. Keep the host event loop running. Avoid reentrant calls while the library pumps AppKit events. Remove the child and release host references before `preview_close`.
4. For Effect, use [acquireUseRelease](sdk/examples/effect.mts) around a `Session`. For long jobs or continuously interactive windows, use the stdio process so the Node event loop stays available.

A Blood workspace member can use `Dep { name: "kit", allow_ffi: true }` and call `kit.call(name, json)` inside `provide { kit.Native }`. The returned string has the same shape as the C result. Keep the workspace members together when vendoring the source.

## Local Scene workflow

Open with `backend:"scene"`, `clock:"manual"` and a trusted `kit://app/` root. Treat `sceneId` as an opaque, expiring snapshot key. Fork before making a speculative change. Step the branch, read `scene_query` and pass both IDs to `scene_diff`. A `styleRef` identifies a matching CSS declaration where available. It cannot trace every indirect dependency or JavaScript cause. Keep the source document alive through the diff.

For continuous capture, pass the manual tab’s ID as `sceneTabId` with a `frameCount` and `fps` to `media_transcode`. The encoder advances a private replay. It does not inject time into the caller’s tab. For an app that uses non-replayable system randomness, submit explicit `iosurfaceIds` for short sequences.

## Example host mapping

In a harness such as Hexi, keep tab ownership, user handoff, profile authorization, environment URL resolution and artifact storage in the broker. Select the native process in the macOS launch path. Route supported preview operations by `tabId`, pass flat action fields and normalize `preview_status` into the host's richer state. Route `film_frames` with `path` and one sample selector, then consume `text` and `screenshot`. Rebuild caller-specific presentation fields at the boundary. The desktop host can use the borrowed view directly. Browser installation diagnostics, recording, extended input gestures, shot analysis and comparison belong to the host or another backend. This mapping was tested with standalone clients only.
