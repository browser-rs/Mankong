# Phase 0 实测记录（macOS 首轮）

> 日期：2026-12-09
> 机器：macOS 27.2.1 / arm64 / 10 核
> 版本：`cef 156.7.0+156.0.31`、`winit 0.30.13`、Rust 1.100
> 范围：A1（最小工程）+ A2（消息泵）+ A3 的 macOS 嵌入初步验证

---

## 1. 结论

**A1/A2 在 macOS arm64 上通过首轮验收。**

- winit 窗口 + 一个 child CEF browser 正常创建。
- `example.com` 加载成功（HTTP 200），页面正常渲染。
- external message pump 稳定，无 winit 重入 panic。
- 空闲 CPU：主进程 **3.7%**，全部 helper 合计约 **4.0%**（< 5%）。
- 主进程 RSS **186 MB**；全部进程约 **680 MB**。
- `.app` bundle 体积 **339 MB**。
- 首轮构建（含 CEF C++ wrapper）约 **1 分 33 秒**（CEF 二进制已缓存）。

截图证据：`target/bundle/mankong-desktop.app` 运行后显示 Example Domain。

---

## 2. 关键发现（按重要性）

### 2.1 CEF 必须周期性泵，不能只在 `OnScheduleMessagePumpWork` 时泵

CEF 文档明确：`OnScheduleMessagePumpWork` 只是“提前处理”的提示，**应用仍必须持续调度 `CefDoMessageLoopWork()`**。

第一版只在收到回调时泵，结果：

- 浏览器创建、`on_after_created` 正常；
- 但 `on_load_start` / `on_load_end` 永远不触发，页面空白。

修复：

- macOS 用 `CFRunLoopTimer`，4ms 触发；
- 每次最多泵 4 个 slice / 2ms；
- 即使没有回调，也至少每 **8ms** 泵一次（`idle_due`）。

修复后 example.com 正常加载。

### 2.2 不能在 winit 事件回调里泵 CEF

在 `about_to_wait` 里调用 `cef::do_message_loop_work()` 会运行嵌套的 AppKit run loop，触发 winit 的：

```
tried to handle event while another event is currently being handled
```

这是 winit #3992 的已知模式（嵌套 run loop 重入 `RefCell` 守卫），且该 panic 不可 unwind，直接 abort。

修复：

- macOS 上把泵移到 `CFRunLoopTimer`，它在 winit 事件处理器之外运行；
- `about_to_wait` 在 macOS 只设置 `ControlFlow::Wait`，不泵 CEF。

### 2.3 Alloy 风格必须用 `--use-alloy-style`

只设 `WindowInfo.runtime_style = RuntimeStyle::ALLOY`，`browser.host().runtime_style()` 报告 Alloy，但窗口顶部仍出现 CEF 自带的后退/刷新/地址栏工具栏。

在 `on_before_command_line_processing` 里追加：

```rust
command_line.append_switch(Some(&CefString::from("use-alloy-style")));
```

工具栏消失，页面填满窗口。因此：

- **内容页**：`--use-alloy-style` + `WindowInfo::set_as_child`。
- **chrome UI**：后续用第二个 CEF browser 加载 `mankong://ui`。

### 2.4 macOS 必须补 `CefAppProtocol`，否则 Alloy 会崩

启用 Alloy 后，CEF 调用：

```
-[NSApplication isHandlingSendEvent]
-[NSApplication setHandlingSendEvent:]
```

winit 的 NSApplication 没有这两个 selector，直接：

```
NSInvalidArgumentException: -[NSApplication isHandlingSendEvent]: unrecognized selector
```

修复（`apps/desktop/src/mac_app.rs`）：

1. 在 winit 创建 NSApplication 之前，用 `class_addMethod` 给 `NSApplication` 添加：
   - `isHandlingSendEvent` → 返回静态 flag；
   - `setHandlingSendEvent:` → 设置 flag。
2. swizzle `-[NSApplication sendEvent:]`：进入时置 true，调用原实现，退出时恢复。
3. 这等价于 CEF `SimpleApplication` 的最小实现，但不需要替换 winit 的 NSApplication 子类。

> 这是 B 方案在 macOS 上“能跑”和“稳定跑”的分界线，必须保留。

### 2.5 开发期 keychain 与后台网络

不加开关时，首次启动会弹：

```
Mankong 想要使用您存储在钥匙串中的 Chromium Safe Storage...
```

开发期通过 `on_before_command_line_processing` 追加：

- `--use-mock-keychain`
- `--disable-background-networking`

发布构建不要带 `use-mock-keychain`；保留系统 keychain。

### 2.6 cache 路径

设置：

```rust
settings.root_cache_path = ".../target/cef-profile";
settings.cache_path = ".../target/cef-profile";
```

避免默认共享 cache 的 process singleton 警告，也方便清理。

### 2.7 浏览器创建时机与初始 URL

- 在 `on_context_initialized` 之后创建 browser（通过 `UserEvent::CefReady` 回到 winit 主线程），比 `initialize` 返回后立刻创建更稳。
- 初始 URL 有时不自动导航；在 `on_after_created` 里对 `browser.main_frame().load_url(...)` 做一次显式导航，当前作为兜底保留。

### 2.8 小坑

- `Frame::url()` 返回 `CefStringUserfreeUtf16`，不能直接 `.to_string()`；用 `CefString::from(&frame.url()).to_string()`。
- `browser_host_create_browser` 之后要自己持有 `Client`，否则后续 load/display 回调可能丢失。
- `EventLoopProxy` 回调只用于 UI 状态更新，不用于泵 CEF。

---

## 3. 当前代码结构

```
apps/desktop/
├─ src/main.rs          # helper 分支、CEF 初始化、winit 入口
├─ src/app.rs           # DesktopApp、窗口、child browser、生命周期
├─ src/cef_app.rs       # CefApp + BrowserProcessHandler + 命令行开关
├─ src/cef_client.rs    # Client / LifeSpan / Load / Display handlers
├─ src/mac_app.rs       # NSApplication CefAppProtocol shim + sendEvent swizzle
├─ src/mac_pump.rs      # CFRunLoopTimer 泵
├─ src/pump.rs          # 泵调度、防 busy-loop、idle 兜底
├─ src/bin/mankong-helper.rs   # macOS helper 进程
└─ src/bin/mankong-bundle.rs   # 本地 .app 打包器
```

打包：

```bash
./scripts/bundle-macos.sh
```

运行（开发）：

```bash
target/bundle/mankong-desktop.app/Contents/MacOS/mankong-desktop
```

日志：

```bash
RUST_LOG=info target/bundle/mankong-desktop.app/Contents/MacOS/mankong-desktop
```

---

## 4. 未完成 / 下一步

| 项 | 状态 | 说明 |
|---|---|---|
| A4 窗口 resize / DPI | 未做 | 当前 child browser 固定初始 bounds；resize 需改原生子窗口并通知 CEF |
| A5 chrome + content 双 browser | 未做 | 下一步 |
| HTTPS 首次连接失败 | 观察 | `ERR_CONNECTION_CLOSED` 后重试成功；需排查代理/网络/证书路径 |
| 总内存 ~680MB | 观察 | CEF 基线成本；后续做标签丢弃/进程计数 |
| release keychain | 未验 | 目前 debug 用 mock keychain |
| Windows/Linux | 未验 | Gate B 尚未开始 |

建议下一步：**A4 + A5**，然后进入 C1（CDP session）。
