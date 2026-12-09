# Mankong

跨平台「浏览器 + Agent」一体化项目。当前处于 **Phase 0：CEF + winit 可行性验证**。

## 文档

- [总体方案](docs/PLAN.md)
- [CEF 实施方案](docs/CEF-PLAN.md)
- [Phase 0 任务板](docs/PHASE0-BACKLOG.md)
- [消息循环与 CDP 封装设计](docs/CDP-WRAPPER.md)
- [Phase 0 实测记录（macOS）](docs/PHASE0-FINDINGS.md)
- [引擎选型背景](docs/ENGINE-OPTIONS.md)

## 当前状态

**A1/A2/A4/A5 + C1/C2/C3 + 最小 Agent loop + React chrome UI + Agent 面板 已在 macOS arm64 通过首轮验收**：winit 窗口 + React chrome（标签/地址栏/Agent 入口 + 双向状态桥）+ 右侧 Agent 面板 + 两个 content browser + external pump；窗口 resize；标签切换；CDP session；稳定 ref + epoch 的结构化观测；AX 融合；观测缓存；真实点击 + before/after 核验；导航后旧 ref 返回 `StaleRef`；`mk-tools` + `mk-agent` 跑通 scripted 和真实 Qwen3.8-Flash-Next（OpenAI / Anthropic 两条适配器）任务；Agent 面板显示流式消息/工具卡。Agent 副作用工具执行前需要 Allow/Deny 审批，面板支持 Stop 与内存会话历史恢复。chrome UI 已重做为 72px 紧凑桌面 chrome：macOS 无边框窗口 + 圆角 + 自绘 traffic lights，标签/工具栏通过 CSS app-region 拖动窗口；标签可新建/关闭，新标签页为极简启动页。空闲 CPU 约 4.2%（主进程）/ 4.7%（含 helper），主进程 RSS 约 190MB，bundle 约 339MB。IME 组合输入仍需人工验证。

已搭好最小工作区：

```
apps/desktop        # cef-rs + winit shell（A1/A2/A4/A5 + CDP）
crates/mk-proto     # 共享协议类型
crates/mk-page      # 观测/动作/核验类型
crates/mk-host-cef  # CEF host / CDP 会话 / observe / act
crates/mk-tools     # Agent 工具注册表 + 执行
crates/mk-agent     # 最小 Agent loop + Scripted/OpenAI/Anthropic 模型
packages/chrome-ui  # React + Vite chrome UI（构建到 dist 后嵌入二进制）
```

当前目标：**做多标签 Agent 与 `mankong://` 生产化桥；会话历史目前仅内存**。

## 版本规划

- 工作区版本在 `Cargo.toml` 的 `[workspace.package].version`，所有 crate 继承；当前从 **`0.0.1`** 开始。
- 采用 base-100：`0.0.1` → … → `0.0.99` → `0.1.0` → … → `0.99.99` → `1.0.0`；minor/patch 不超过 99。
- 升级版本：

```bash
./scripts/bump-version.sh          # 写入 Cargo.toml + Cargo.lock
./scripts/bump-version.sh --dry-run
```

- 发布 tag 必须是 `v<version>`，并与 `Cargo.toml` 一致；release workflow 会校验，CI 会拒绝 minor/patch > 99。

## 前置依赖

- Rust stable（1.85+）
- CMake / Ninja
- macOS：**macOS 26+**；Xcode Command Line Tools；首次构建会下载约 1GB CEF 二进制
- Windows：x64/arm64；sandbox 构建需要 DLL + `bootstrap.exe`（Gate B，未完成）
- Linux：x64/arm64；X11 / XWayland；CEF 沙箱依赖 user namespaces 或 setuid `chrome-sandbox`

macOS：

```bash
brew install cmake ninja
```

## 构建

Chrome UI：

```bash
cd packages/chrome-ui
bun install
bun run build
cd ../..
```

`dist/` 会通过 `rust-embed` 编进二进制；改了 UI 后需要重新执行 `bun run build` 再 `cargo build`。

Rust：

```bash
cargo check -p mankong-desktop
```

首次构建会编译 CEF 的 C++ wrapper，耗时较长（20–40 分钟）。

## 运行

macOS：

```bash
./scripts/bundle-macos.sh
```

Windows / Linux：

```bash
cargo run --bin mankong-bundle -- mankong-desktop target/bundle
# 然后运行 target/bundle/mankong-desktop（Windows 为 .exe）
```

CEF 在 macOS 上需要 `.app` bundle 和 helper app；直接 `cargo run -p mankong-desktop` 会因为没有 `Contents/Frameworks` 而无法加载 CEF。

## 跨平台与 CI

- macOS 26+ arm64 是当前唯一 runtime 验证过的平台；Windows x64/arm64、Linux x64/arm64 已通过 CI 编译，但尚未 runtime 验证。
- `native_view.rs` 已实现 Windows（`SetWindowPos`/`ShowWindow`）和 Linux X11（`XMoveResizeWindow`/`XMapWindow`）子视图控制；Linux 需要 X11/XWayland，Wayland 窗口化暂不支持。
- `mankong-bundle` 会按平台分发：macOS 生成 `.app`+helper，Windows/Linux 把 CEF runtime 放到目标目录旁。
- Windows CEF sandbox/bootstrap（Gate B）尚未实现，不要把 Windows 构建当作生产安全版本。
- CI：`.github/workflows/ci.yml`，覆盖 macOS 26 arm64、Windows x64/arm64、Ubuntu 22.04/24.04 x64 + 24.04 arm64；CEF 二进制缓存在 `.cef`。
- Release：`.github/workflows/release.yml`，push `v*` tag 或手动触发，产出 macOS arm64 / Windows x64/arm64 / Linux x64/arm64 的 release 包并上传 GitHub Release；macOS 产物为 ad-hoc 签名，Windows/Linux 未签名，仍未做 Developer ID/公证。
- CI 会重新构建 `packages/chrome-ui` 并检查 `dist/` 是否最新；改 UI 后必须重新 `bun run build`。

## Release 打包

```bash
cargo run --release --bin mankong-bundle -- --release mankong-desktop target/bundle
```

macOS 生成 `target/bundle/mankong-desktop.app`，把 `LSMinimumSystemVersion` 设为 26.0，并在打包后做 ad-hoc 重新签名；Windows/Linux 生成带 CEF runtime 的目录。CI 在 `v*` tag 上会自动构建并上传 release 包。

## 运行 Agent smoke

Scripted（不需要 API key）：

```bash
MANKONG_AGENT_TASK='Click the Learn more link and report the result' \
MANKONG_MODEL=scripted \
RUST_LOG=info \
target/bundle/mankong-desktop.app/Contents/MacOS/mankong-desktop
```

OpenAI 兼容：

```bash
export OPENAI_API_KEY=...
export OPENAI_BASE_URL=https://api.openai.com/v1
export OPENAI_MODEL=gpt-4o-mini
export MANKONG_MODEL=openai
export MANKONG_AGENT_TASK='Click the Learn more link and report the result'
```

Anthropic Messages 兼容：

```bash
export ANTHROPIC_API_KEY=...
export ANTHROPIC_BASE_URL=https://api.anthropic.com/v1
export ANTHROPIC_MODEL=claude-3-5-sonnet-latest
export MANKONG_MODEL=anthropic
export MANKONG_AGENT_TASK='Click the Learn more link and report the result'
```

## 目录约定

- `mk-proto` / `mk-page` / `mk-tools` / `mk-agent` 不依赖 CEF/winit；`mk-host-cef` 是唯一的 CEF 适配层。
- 页面协议与工具契约以 `mk-proto` / `mk-page` / `mk-tools` 为准。
