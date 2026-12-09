# AGENTS.md — Mankong

Cross-platform Agent-native browser. Current stage: **Phase 0 (CEF + winit)**. macOS 26 arm64 is runtime-verified; Windows (x64/arm64) and Linux (x64/arm64) compile through CI but are not runtime-verified yet.

## Fast verification

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

There are no meaningful unit tests yet. The real checks are the smoke runs below. A single crate can be checked with `cargo check -p <crate>`.

## Build

```bash
# Chrome UI is React + Vite; dist/ is committed and embedded via rust-embed.
(cd packages/chrome-ui && bun install && bun run build)

cargo build -p mankong-desktop --bins
cargo run --bin mankong-bundle -- mankong-desktop target/bundle
```

First CEF build downloads ~1 GB and compiles the C++ wrapper (20–40 min). Requires `cmake` and `ninja` (`brew install cmake ninja`).

macOS minimum is **26.0**: `.cargo/config.toml` sets `MACOSX_DEPLOYMENT_TARGET=26.0`, and `mankong-bundle` post-processes `Info.plist` (`LSMinimumSystemVersion=26.0`). Do not lower it without checking CEF/Chromium support.

**Do not run `cargo run -p mankong-desktop` on macOS.** CEF needs the `.app` bundle, helper apps and `Contents/Frameworks`. Run the bundled binary:

```bash
target/bundle/mankong-desktop.app/Contents/MacOS/mankong-desktop
```

If you change `packages/chrome-ui/src`, rerun `bun run build` before rebuilding Rust. Never hand-edit `packages/chrome-ui/dist`.

## Versioning

Workspace version lives in `Cargo.toml` under `[workspace.package]`; crates inherit it. The scheme is base-100:

- Starts at `0.0.1`.
- `0.0.99` → `0.1.0`; `0.99.99` → `1.0.0`.
- Minor and patch never exceed 99; each 100 releases carry one position left.

Bump with `./scripts/bump-version.sh` (updates `Cargo.toml` and `Cargo.lock`); `--dry-run` prints the next version. Release tags are `v<version>` and must match `Cargo.toml`; the release workflow enforces this. CI rejects minor/patch > 99.

## Smoke tests

```bash
pkill -f 'mankong-desktop Helper' 2>/dev/null || true
pkill -f 'mankong-desktop.app/Contents/MacOS/mankong-desktop' 2>/dev/null || true
```

```bash
# CDP: 1+1, screenshot, AX tree, observe, click/verify, stale ref
MANKONG_CDP_SMOKE=1 RUST_LOG=info \
  target/bundle/mankong-desktop.app/Contents/MacOS/mankong-desktop

# Agent, no API key
MANKONG_AGENT_TASK='Click the Learn more link and report the result' \
MANKONG_MODEL=scripted RUST_LOG=info \
  target/bundle/mankong-desktop.app/Contents/MacOS/mankong-desktop

# Tab auto-switch
MANKONG_AUTOSWITCH_MS=3000 RUST_LOG=info \
  target/bundle/mankong-desktop.app/Contents/MacOS/mankong-desktop

# Open the Agent panel at startup
MANKONG_AGENT_OPEN=1 RUST_LOG=info \
  target/bundle/mankong-desktop.app/Contents/MacOS/mankong-desktop
```

Real models use env only (never commit keys):

- `MANKONG_MODEL=openai` + `OPENAI_API_KEY` / `OPENAI_BASE_URL` / `OPENAI_MODEL`
- `MANKONG_MODEL=anthropic` + `ANTHROPIC_API_KEY` / `ANTHROPIC_BASE_URL` / `ANTHROPIC_MODEL`

## Architecture map

```
apps/desktop        winit shell, CEF panes, layout, macOS shims, loopback UI server
  src/app.rs        chrome/content/agent panes, tab switching, resize, bridge wiring
  src/chrome_server loopback HTTP + WebSocket for the React UI
  src/mac_pump.rs   CFRunLoopTimer CEF pump
  src/mac_app.rs    NSApplication CefAppProtocol shim + sendEvent swizzle
  src/mac_drag.rs   CSS app-region -> native window drag
  src/mac_window.rs frameless rounded corners
  src/native_view.rs per-platform child view bounds/hidden
crates/mk-proto     shared types (ElementRef/Rect/HostEvent)
crates/mk-page      Observation/Action/Verdict/AxNode
crates/mk-host-cef  cdp.rs (CdpSession), page.rs (observe/act/verify)
crates/mk-tools     tool registry/execution
crates/mk-agent     Model trait, Agent loop, Scripted/OpenAI/Anthropic
packages/chrome-ui  React chrome + right-side Agent panel (?view=agent)
```

- Chrome UI is served over `127.0.0.1` HTTP + WebSocket with a random port and UUID token. `mankong://` + CEF Message Router is **not** implemented yet.
- Agent panel is a separate right-side CEF browser (360 DIP), not an overlay. Opening it shrinks content width.
- Rust→UI state: `active`, `tabs`, `url`, `loading`, `agent`, `agent_running`, `agent_events`, `custom_chrome`. UI→Rust: `tab.select`, `tab.new`, `tab.close`, `navigate`, `command`, `agent.toggle`, `agent.ask`, `agent.cancel`, `approval.resolve`, `window.close`, `window.minimize`, `window.toggle_maximize`, `state.request`.
- Agent events: `assistant` / `user` / `tool_call` / `tool_result` / `finished` / `cancelled` / `error`. Side-effecting tools go through `mk_tools::ApprovalGate`; the panel answers `approval.resolve`.

## Cross-platform + CI

- `native_view.rs` implements macOS `NSView setFrame`/`setHidden`, Windows `SetWindowPos`/`ShowWindow`, Linux X11 `XMoveResizeWindow`/`XMapWindow`/`XUnmapWindow`. Linux requires X11/XWayland; Wayland windowed mode is not supported.
- Windows child bounds are multiplied by `scale_factor`; macOS/Linux use DIP/X11 coordinates.
- `mankong-bundle` cfg-dispatches to `build_util::mac` / `build_util::win` / `build_util::linux`.
- Windows CEF sandbox/bootstrap (Gate B) is not implemented. Do not claim Windows is production-safe.
- macOS 26 arm64 hosted runners are capacity-constrained; `The job was not acquired by Runner` is infra, not a code failure. Retry the job.
- Linux release bundling needs `libcef.so` on `LD_LIBRARY_PATH`; the release workflow resolves it from `CEF_PATH`.
- CI is `.github/workflows/ci.yml`: macOS 26 arm64, Windows x64/arm64, Ubuntu 22.04/24.04 x64 + 24.04 arm64. CEF is cached in `.cef` through `CEF_PATH`; first run downloads ~1 GB per platform.
- CI's quality job rebuilds `packages/chrome-ui` and fails if committed `dist/` is stale. Always rerun `bun run build` after UI edits.
- Release is `.github/workflows/release.yml` on `v*` tags / manual dispatch: builds `--release` bundles for macOS arm64, Windows x64/arm64, Linux x64/arm64 and attaches them to the GitHub Release. macOS bundles are ad-hoc signed by `mankong-bundle`; Developer ID signing/notarization is still pending. Windows/Linux artifacts are unsigned.

## CEF + winit non-negotiables

- **Never pump CEF from a winit event callback.** It runs a nested AppKit loop and trips winit's re-entrancy panic. macOS uses `mac_pump.rs` (`CFRunLoopTimer`) instead.
- CEF needs **periodic** `do_message_loop_work()` even when `on_schedule_message_pump_work` is not called. Do not regress to "pump only on callback"; navigation stalls.
- Keep `--use-alloy-style`. Without it CEF draws its own toolbar. Per-browser `WindowInfo.runtime_style` alone is not enough.
- macOS requires the `NSApplication` shim in `mac_app.rs` (`isHandlingSendEvent` / `setHandlingSendEvent:` + `sendEvent:` swizzle). Removing it makes Alloy crash with `NSInvalidArgumentException`.
- Debug builds add `--use-mock-keychain`, `--disable-background-networking`, `--disable-gpu`. The GPU flag is a real workaround for repeated macOS CEF smoke runs (`GPU process isn't usable`); test before removing.
- winit's macOS content view is **flipped (top-left origin)**. `SetAsChild` bounds and `NSView setFrame:` both use top-left here; do not convert to bottom-left.
- Create browsers only after `on_context_initialized` (currently via `UserEvent::CefReady`). Keep the `Client` alive in `Pane._client`; dropping it silences load/display callbacks.
- Resize child views with `setFrame` + `was_resized`; hide with `was_hidden` + `setHidden`. `Page.captureScreenshot` can hang when the window is fully occluded.
- **macOS is frameless on purpose**: `with_decorations(false)` + transparent window, `mac_window.rs` rounds the content layer, and the React chrome draws the traffic lights. `custom_chrome` is sent in state; Windows/Linux keep native decorations.
- **Keep the app-region CSS**: `.tabbar`/`.toolbar` need `-webkit-app-region: drag`, and tabs/inputs/buttons need `no-drag`. CEF reports both draggable and non-draggable rects; `mac_drag.rs` installs a local `NSEvent` monitor and calls `performWindowDragWithEvent`. Removing the CSS or the monitor breaks window dragging.
- Chrome pane height is **72 DIP**: keep `CHROME_HEIGHT` in `app.rs` in sync with `html/body/#root/.chrome` in `styles.css`. Traffic lights are part of the chrome pane, not a native titlebar.

## Agent / security

- Page content is untrusted input. Never put secrets or credentials in prompts/logs.
- API keys are env-only; do not write them to docs, tests, or commits.
- Side-effecting tools (everything except `observe`, `wait`, `finish`) go through `mk_tools::ApprovalGate` before they run. The Agent panel shows Allow/Deny cards; requests time out and **fail closed** after 120s. Headless `MANKONG_AGENT_TASK` smoke runs use `AutoApprove`.
- There is **no persistent history or budget yet**. The Agent panel keeps a bounded in-memory session history (last 200 events / ~512 KB, seq-numbered) and restores it after a reload; it is lost on app restart. The Agent panel has a Stop button: cancellation is cooperative, denies any pending approval, and halts before the next model/tool step. Do not describe the product as production-safe.
- Agent still operates the active content tab only; no multi-tab crew.
- IME composition is not manually verified yet.

## Known gaps

Persistent history/budget; multi-tab Agent; `mankong://` + Message Router; real IME verification; Windows/Linux A4/A5; Windows bootstrap sandbox (Gate B); extensions/PDF/DRM.

## Where the hard-won details live

- `docs/PHASE0-FINDINGS.md` — CEF/winit/Apple quirks, CDP/agent results, known limitations. Read this first.
- `docs/CEF-PLAN.md` — engine/architecture plan.
- `docs/CDP-WRAPPER.md` — message pump and CDP session design.
- `docs/PHASE0-BACKLOG.md` — current Phase 0 status.
