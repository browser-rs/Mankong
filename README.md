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

**A1/A2/A4/A5 + C1/C2/C3 已在 macOS arm64 通过首轮验收**：winit 窗口 + chrome browser + 两个 content browser + external pump；窗口 resize；标签切换；CDP session；稳定 ref + epoch 的结构化观测；AX 融合；观测缓存；真实点击 + before/after 核验；导航后旧 ref 返回 `StaleRef`。空闲 CPU 约 4.2%（主进程）/ 4.7%（含 helper），主进程 RSS 约 190MB，bundle 约 339MB。IME 组合输入仍需人工验证。

已搭好最小工作区：

```
apps/desktop        # cef-rs + winit 最小壳（A1/A2）
crates/mk-proto     # 共享协议类型
crates/mk-page      # 观测/动作/核验类型
crates/mk-host-cef  # CEF host / CDP 会话（Phase 0 逐步填充）
```

当前目标：**一个 winit 窗口 + 一个 child CEF browser + external message pump**，打开 `example.com`，空闲 CPU < 5%。

## 前置依赖

- Rust stable（1.85+）
- CMake / Ninja
- macOS：Xcode Command Line Tools；首次构建会下载约 1GB CEF 二进制
- Windows：sandbox 构建需要 DLL + `bootstrap.exe`（Phase 0 Gate B）
- Linux：X11 / XWayland；CEF 沙箱依赖 user namespaces 或 setuid `chrome-sandbox`

macOS：

```bash
brew install cmake ninja
```

## 构建

```bash
cargo check -p mankong-desktop
```

首次构建会编译 CEF 的 C++ wrapper，耗时较长（20–40 分钟）。

## 运行（macOS）

CEF 在 macOS 上需要 `.app` bundle 和 helper app。打包流程接入后使用：

```bash
./scripts/bundle-macos.sh
```

在此之前，直接 `cargo run` 会因为没有 `Contents/Frameworks` 而无法加载 CEF。

## 目录约定

- `crates/mk-*` 不依赖 CEF/winit，便于被 `host-cdp`、CLI、评测复用。
- CEF/unsafe 代码只放在 `mk-host-cef`；最终收口到 `cdp_raw.rs`。
- 页面协议与工具契约以 `mk-proto` / `mk-page` 为准。
