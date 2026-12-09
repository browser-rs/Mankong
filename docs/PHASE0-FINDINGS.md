# Phase 0 实测记录（macOS 首轮）

> 日期：2026-12-09
> 机器：macOS 27.2.1 / arm64 / 10 核
> 版本：`cef 156.7.0+156.0.31`、`winit 0.30.13`、Rust 1.100
> 范围：A1（最小工程）+ A2（消息泵）+ A3 的 macOS 嵌入初步验证

---

## 1. 结论

**A1/A2/A4/A5 在 macOS arm64 上通过首轮验收。**

- winit 窗口 + chrome browser + 两个 content browser 正常创建。
- chrome 在顶部（88 DIP），内容在下方；切换标签显示/隐藏正常，窗口标题跟随 active tab。
- `example.com` / 本地 data 页均加载成功。
- 窗口 resize（AppleScript 改到 1000×700）后，chrome/content 子视图同步缩放。
- external message pump 稳定，无 winit 重入 panic。
- 空闲 CPU：主进程 **4.2%**，含 helper 约 **4.7%**（< 5%）。
- 主进程 RSS **190 MB**；全部进程约 **830 MB**（3 个 CEF browser）。
- `.app` bundle 体积 **339 MB**。
- 首轮构建（含 CEF C++ wrapper）约 **1 分 33 秒**（CEF 二进制已缓存）。

截图证据：`target/bundle/mankong-desktop.app` 运行后显示 chrome 条 + Example Domain / Tab B。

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

### 2.9 A4：resize / DPI

- winit 的 content view 是 **flipped**（top-left origin）；CEF `SetAsChild` 的 bounds 与 `NSView setFrame:` 在本项目里都按 top-left 使用，**不要**再做 bottom-left 转换。
- resize 时对每个 CEF child view 调 `setFrame:`，再调 `CefBrowserHost::was_resized()`。
- 实测：AppleScript 把窗口从 1280×800 改到 1000×700，chrome 与内容区都正确缩放。
- DPI/Retina：bounds 使用 DIP（`inner_size / scale_factor`）；mach-o 的 `scale_factor=2.0` 下显示正常。

### 2.10 A5：chrome + content + 标签切换

- 一个窗口内创建 3 个 CEF browser：
  - chrome：`y=0, height=88`，加载本地 `data:` 占位 UI（含地址栏 input）；
  - content A：`y=88`，`example.com`；
  - content B：`y=88`，本地 data 页（Tab B）。
- 切换用 `was_hidden(1/0)` + `NSView setHidden:`；active view 恢复到 `x=0`，非 active 隐藏。
- 窗口标题跟随 active content：`BrowserState.tab` 区分 chrome（None）与 content（Some(index)），只接受 active tab 的 title 事件。
- 实测：autoswitch（`MANKONG_AUTOSWITCH_MS`）每 3–5 秒切换，窗口标题与内容在 Example Domain / Tab B 之间正确切换。
- IME：chrome input 与 content input 都存在，`FocusChrome` 会聚焦地址栏；但自动化 macOS 输入法不可靠，**IME 组合输入仍需人工验证**。日志里出现过 `IMKCFRunLoopWakeUpReliable` 警告，说明 IME 路径已接通，但不能据此判定通过。

### 2.11 C1：CDP session

- cef-rs 156 **已经有安全包装**：`BrowserHost::send_dev_tools_message`、`add_dev_tools_message_observer`；不需要 raw 指针，也暂时不需要 `cdp_raw.rs`。
- `mk-host-cef/src/cdp.rs`：
  - `CdpSession::attach(browser, runtime, tab)` 注册 `DevToolsMessageObserver`；
  - observer 回调只把 bytes 投递到 tokio channel；
  - actor 持有 pending map / 超时 / 广播事件；
  - 发送通过 `cef::post_task(ThreadId::UI, …)` 回到 CEF UI 线程；
  - 默认启用 `Page` / `Runtime` / `DOM` / `Accessibility` / `Network` / `Log`。
- 实测（`MANKONG_CDP_SMOKE=1`）：
  - `Runtime.evaluate("1+1")` → `{"result":{"type":"number","value":2}}`
  - `Page.captureScreenshot` → base64 长度 **245,488**（约 180KB PNG）
  - `Accessibility.getFullAXTree` → **38** 个节点
- 注意：`on_dev_tools_method_result` 的 `result` 是 **result 字典**，不是完整 JSON-RPC 响应；事件回调给的是 `params`。
- 3 个 browser 的 CDP session 都已 attach；chrome 的 `tab=None`，内容页 `Some(index)`。

### 2.12 C2/C3：观测 + 动作 + 核验

`crates/mk-host-cef/src/page.rs`：

- `PageSession::observe()`：
  - 注入 JS，给可见交互元素打 `data-mk-ref`；
  - 每个文档生成 `window.__mankongDocId`，ref 形如 `d<doc>-e1`；
  - 同文档内用 `WeakMap` 复用 ref，跨观察稳定；
  - host 按 `doc` 变化递增 `epoch`；导航后旧 ref 自动失效；
  - 元素上限 400，正文上限 20k 字符；
  - 融合 `Accessibility.getFullAXTree`：过滤 ignored，取 role/name，最多 200 个节点，放入 `Observation.ax`。
- `PageSession::observe_cached()`：500ms 内复用最近观测；`act` 始终用 fresh observe。
- `PageSession::act()`：
  - Click/Hover：取 viewport rect → `Input.dispatchMouseEvent`；
  - Type/Fill：JS focus + `Input.insertText`；
  - Select：JS 设值 + `input/change` 事件；
  - Scroll：JS `scrollBy`；
  - PressKey：`Input.dispatchKeyEvent`（Enter/Escape/Tab/方向键/Backspace）；
  - 动作后 `wait_stable`（10 × 100ms 比较 URL/title/text 长度/节点数）；
  - before/after diff 返回 `verified / unchanged / diverged / stale_ref`。
- 实测（example.com）：
  - observe：epoch 1、1 个元素、正文 1301 字符、AX 35 节点；
  - 连续两次 observe：ref 完全一致（`stable=true`）；
  - `observe_cached`：11µs 返回；
  - 点击 “Learn more”：`Verified { changes: ["url", "title", "elements", "text"] }`；
  - 导航后复用旧 ref：`StaleRef { epoch: 2 }`。
- 开发稳定性：
  - macOS 上连续启动 CEF 时偶发 GPU 进程 `exit_code=9`，随后 `GPU process isn't usable. Goodbye.`；
  - debug 构建现在追加 `--disable-gpu`，用软件合成保证反复 smoke 稳定；release 仍用 GPU。
- 限制：
  - `select` / `scroll` 走 JS，不是完全真实输入；
  - `PressKey` 只覆盖常用键；
  - `data-mk-ref` 会留在页面 DOM 上；
  - `Page.captureScreenshot` 在窗口被完全遮挡时可能等待帧而超时；C1 在窗口可见时已验证成功。

### 2.13 最小 Agent loop + 工具

`crates/mk-tools`：

- 工具目录：`observe` / `click` / `type_text` / `fill` / `select` / `hover` / `scroll` / `press_key` / `navigate` / `wait` / `finish`。
- 每个工具都是 `PageSession` 的薄封装；副作用仍走 act/verify。
- `ToolSpec` 带 JSON Schema，可直接转 OpenAI function tools。

`crates/mk-agent`：

- `Model` trait：`next(messages, tools)` → content + tool calls。
- `ScriptedModel`：确定性测试规划器（observe → click 第一个 `<a>` → finish）。
- `OpenAiModel`：任意 OpenAI 兼容 `/chat/completions`，支持 tool_calls；通过环境变量配置。
- `Agent::run(task)`：system + user → model → tool → tool result → 循环，最多 12 步；遇到 `finish` 返回 summary。

实测（scripted）：

```
MANKONG_AGENT_TASK='Click the Learn more link and report the result' \
MANKONG_MODEL=scripted ...
```

结果：

- step 1 `observe`：找到 ref `dmxfz...-e1`；
- step 2 `click`：`Verified { changes: ["url","title","elements","text"] }`；
- `finish`：`Clicked the first link: {"changes":["url","title","elements","text"],"kind":"verified"}`；
- 总步数 2，agent 正常结束。

OpenAI 兼容配置：

```bash
export OPENAI_API_KEY=...
export OPENAI_BASE_URL=https://api.openai.com/v1   # 或 DeepSeek/GLM/自建
export OPENAI_MODEL=gpt-4o-mini
export MANKONG_MODEL=openai
```

真实模型实测（2026-12-09）：

- endpoint：`https://developer.amd.com.cn/radeon/api/v1`
- model：`Qwen3.8-Flash-Next`
- 任务：`Click the Learn more link and report the result`
- 轨迹：`observe` → `click` → `observe` → `finish`，共 **3 步**
- 结果：成功点击 Learn more，跳转 IANA 的 Example Domains 页，并给出页面内容摘要
- 说明：该模型返回 `reasoning` 字段；当前适配器只读取 `content` / `tool_calls`，reasoning 忽略
- 单次模型调用约 2s，整任务约 10s

Anthropic Messages 端点同样可用：

```bash
export ANTHROPIC_API_KEY=...
export ANTHROPIC_BASE_URL=https://developer.amd.com.cn/radeon/api/v1
export ANTHROPIC_MODEL=Qwen3.8-Flash-Next
export MANKONG_MODEL=anthropic
```

- 同一任务：`observe` → `click` → `observe` → `finish`，共 3 步；
- 结果同样是点击 Learn more → IANA Example Domains；
- 响应 `content` 里包含 `thinking` block，适配器只取 `text` / `tool_use`，thinking 忽略；
- 这说明 `OpenAiModel` 与 `AnthropicModel` 两条适配器都能对接同一网关。

限制：

- ScriptedModel 是确定性测试规划器，不是通用智能；
- 真实模型只验证了一个 OpenAI 兼容端点，其他 provider 仍需跑；
- 没有多标签/多任务调度、审批 UI、预算控制；
- `finish` 的 summary 目前会把工具 JSON 原样带出。

### 2.14 React chrome UI + 本地桥

Phase 0 的 chrome 层已经从 data URL 占位页换成真实 React UI：

- `packages/chrome-ui`：React + Vite，构建到 `dist/`；
- `rust-embed` 把 `dist` 嵌进桌面二进制；
- 桌面进程启动一个 loopback HTTP + WebSocket 服务（随机端口 + UUID token）；
- chrome browser 加载 `http://127.0.0.1:<port>/?token=...`；
- UI 通过 WebSocket 发送命令：
  - `tab.select { index }` → 切换 content browser；
  - `tab.new` → 新建 content browser（Cmd/Ctrl+T）；新标签加载内置启动页；
  - `tab.close { index }` → 关闭标签（悬停/当前标签的 ×，Cmd/Ctrl+W）；至少保留一个标签；
  - `navigate { url }` → 当前标签 `Page.navigate`；
  - `command { name: back|forward|reload }` → 当前标签历史/刷新；
  - `agent.toggle { open }` → 记录状态并回推；
  - `agent.cancel` / `approval.resolve` → 见 2.15；
  - `window.close` / `window.minimize` / `window.toggle_maximize` → macOS 自绘 traffic lights；
  - `state.request` → 请求当前状态。
- Rust 通过同一个 WebSocket 回推：
  - `{ type: "state", active, url, tabs: [{index,title,url,loading}], agent, agent_running, agent_events, custom_chrome }`；
  - 在 title/address/loading 变化、标签切换、Agent 开关/执行时触发。

UI 设计（2026-12 刷新，紧凑 / 类桌面 chrome）：

- chrome 高度 **72px**（30px tabbar + 42px toolbar）；macOS 去掉原生标题栏；
- macOS 无边框透明窗口 + 10px 圆角；左上角自绘 traffic lights（关闭 / 最小化 / 缩放）；
- 窗口拖动使用 CEF 的 `-webkit-app-region: drag`：Blink 上报可拖拽/不可拖拽矩形，`mac_drag.rs` 用本地 NSEvent monitor 调 `performWindowDragWithEvent`；
- 浮动标签：域名首字母单色 favicon、加载 spinner、active 阴影、横向滚动、悬停/当前标签显示 ×；
- SVG 导航按钮、扁平地址栏（https 锁图标、在线加载指示）、右侧 Agent 按钮；
- 底部 1.5px 不确定进度条；
- Cmd/Ctrl+L 聚焦地址栏，Cmd/Ctrl+R 刷新，Cmd/Ctrl+T 新建标签，Cmd/Ctrl+W 关闭当前标签（仅 chrome UI 聚焦时）；
- 新标签页只保留小号 M 标、`Mankong` 和 `New Tab`，不再使用渐变/大卡片。

实测：

- UI 正常渲染：标签栏（Example Domain / Tab B / +）、地址栏、Agent 按钮、bridge 连接点；
- 通过 WS 发送 `tab.select index=1`：内容切到 Tab B，UI 同时把 Tab B 高亮、地址栏清空（data URL 不显示）、窗口标题变为 Tab B；
- `Cmd+T` 新建标签，标题为 `New Tab`，内容为内置启动页；通过 WS 发送 `tab.close index=2` 关闭后 active 正确回退且无崩溃；
- 自定义缩放按钮（WS `window.toggle_maximize`）在 1280×800 与 2560×1332 之间切换正常；`window.close` 能退出应用；
- chrome UI 与内容 browser 分层正常（72px chrome + 下方 content）；
- CEF 上报的拖拽区域同时包含 tabbar/toolbar 大矩形和控件/标签/地址栏的“洞”，`mac_drag` 会优先命中不可拖拽区域；
- 由于自动化环境没有辅助访问权限，鼠标拖动窗口没有做事件回放，需人工确认；无边框窗口的边缘 resize 也未做自动化验证（`NSWindowStyleMaskResizable` 已设置）。

安全/边界：

- 目前只绑 `127.0.0.1`，随机端口 + token；这是 Phase 0 开发路径；
- 生产化仍建议改成 `mankong://ui` + CEF Message Router，避免本地 HTTP 端口；
- 无边框/自绘窗口目前只在 macOS 启用；Windows/Linux 仍使用原生标题栏；
- Agent 面板见 2.15。

### 2.15 Agent 面板

Phase 0 的 Agent 面板做成了**右侧独立 CEF browser**，不是覆盖在内容上的浮层：

- chrome UI 的 Agent 按钮发送 `agent.toggle { open }`；
- 打开时创建/显示一个 360px 宽的 CEF browser，URL 为 `...&view=agent`；
- 内容 browser 宽度同步缩小，关闭时恢复；
- 面板 React 视图与 chrome UI 共用同一个 loopback WS。

事件流：

- `agent.ask { text }` → 当前 active tab 的 `PageSession` + 模型；
- `mk-agent` 新增 `AgentEvent`：assistant / tool_call / tool_result / finished / cancelled / error；
- Agent 运行时把事件通过 `ChromeBridge` 广播成 `{"type":"agent.event","event":...}`；
- 面板显示消息、工具调用、工具结果摘要、完成/停止/错误；
- `agent_running` 状态回推，按钮/输入框禁用。

审批与取消：

- `mk-tools` 在 `click`/`type_text`/`fill`/`select`/`hover`/`scroll`/`press_key`/`navigate` 前调用 `ApprovalGate`；`observe`/`wait`/`finish` 不需要；
- 面板通过 WS 收到 `{"type":"approval.request","id","tool","arguments"}`，用户点击后回 `{"type":"approval.resolve","id","allow"}`；
- `ApprovalBroker` 在 120s 内没有答复时按拒绝处理（fail closed）；
- 面板的 Stop 发送 `agent.cancel`：设置 `CancelToken`、拒绝所有挂起审批，并在下一次模型/工具步骤前退出；
- 面板会话历史保存在 `ChromeBridge` 内存中（最多 200 条 / 约 512KB），事件带单调 `seq`；重连/重载时通过 `state.agent_events` 合并恢复，应用重启后丢失；
- headless `MANKONG_AGENT_TASK` smoke 没有 UI，使用 `AutoApprove`。

实测（scripted）：

- 通过 WS 打开面板、发送任务；
- 面板显示：`Observe the page first.` → `observe` 工具卡 → `click` 工具卡 → `Verified` → 最终摘要；
- 内容页缩小到左侧，面板在右侧，布局正常。

限制：

- 工具结果只做 320 字符截断展示；
- 会话历史仅内存（200 条 / ~512KB），应用重启后丢失；
- Agent 仍固定操作 active tab，没有多标签 crew。

### 2.16 跨平台基础工具 + CI

- `native_view.rs` 现在按平台实现 child view 控制：
  - macOS：`NSView setFrame` / `setHidden`；
  - Windows：`SetWindowPos` / `ShowWindow`，bounds 乘 `scale_factor`；
  - Linux：X11 `XMoveResizeWindow` / `XMapWindow` / `XUnmapWindow`。
- `mankong-bundle` 按平台分发：
  - macOS：`.app` + helper + framework；
  - Windows/Linux：`build_util::{win,linux}`，把 CEF runtime 放到目标目录旁。
- CI：`.github/workflows/ci.yml`
  - quality：Chrome UI build + `dist` 未提交检查 + `cargo fmt`；
  - build 矩阵：macOS 26 arm64、Windows x64/arm64、Ubuntu 22.04/24.04 x64 + 24.04 arm64；
  - CEF 缓存在 `.cef`（`CEF_PATH`），首次约 1GB/平台；
  - Clippy + 非 CEF 单测 + `cargo build -p mankong-desktop --bins`。
- Release：`.github/workflows/release.yml`，`v*` tag / 手动触发；产出 macOS arm64、Windows x64/arm64、Linux x64/arm64 的 release 包并上传 GitHub Release。macOS 为 ad-hoc 签名，Windows/Linux 未签名；未做 Developer ID/公证。
- macOS 最低版本 **26.0**：`.cargo/config.toml` 设置 `MACOSX_DEPLOYMENT_TARGET=26.0`，`mankong-bundle` 会把 `Info.plist` 的 `LSMinimumSystemVersion` 改成 26.0。
- **状态**：Windows/Linux 目前只保证 CI 编译；尚未 runtime 验证。Windows CEF sandbox/bootstrap（Gate B）仍未实现。
- Linux 只支持 X11/XWayland；Wayland 窗口化会 panic；x64 与 arm64 都已在 CI 矩阵中。
- CI 实测（run 48313952626）：macOS 26 arm64、Windows x64/arm64、Linux 22.04/24.04 x64、Linux 24.04 arm64 全部通过。
- Release 实测（run 48313989476）：macOS arm64、Windows x64/arm64、Linux x64/arm64 五个 release 包全部构建成功；macOS 为 ad-hoc 签名，未 Developer ID/公证。
- macOS arm64 runner 偶发容量不足（`job was not acquired`），重试即可；Linux arm64 release bundler 需要把 `libcef.so` 放进 `LD_LIBRARY_PATH`，workflow 已处理。

---

## 3. 当前代码结构

```
apps/desktop/
├─ src/main.rs          # helper 分支、CEF 初始化、winit 入口
├─ src/app.rs           # DesktopApp、chrome/content panes、标签切换、生命周期
├─ src/cef_app.rs       # CefApp + BrowserProcessHandler + 命令行开关
├─ src/cef_client.rs    # Client / LifeSpan / Load / Display handlers
├─ src/mac_app.rs       # NSApplication CefAppProtocol shim + sendEvent swizzle
├─ src/mac_pump.rs      # CFRunLoopTimer 泵
├─ src/native_view.rs   # child NSView bounds / hidden
├─ src/chrome_server.rs # loopback HTTP + WS bridge for chrome UI
├─ src/pump.rs          # 泵调度、防 busy-loop、idle 兜底
├─ src/bin/mankong-helper.rs   # macOS helper 进程
└─ src/bin/mankong-bundle.rs   # 本地 .app 打包器

packages/chrome-ui/     # React + Vite chrome UI + Agent 面板 (dist embedded)

crates/mk-host-cef/
├─ src/cdp.rs           # DevTools observer + CdpSession actor
└─ src/page.rs          # observe / act / wait_stable / verify

crates/mk-tools/        # tool registry + execution
crates/mk-agent/        # Agent loop + Scripted/OpenAI models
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

标签切换测试：

```bash
MANKONG_AUTOSWITCH_MS=3000 RUST_LOG=info target/bundle/mankong-desktop.app/Contents/MacOS/mankong-desktop
```

---

## 4. 未完成 / 下一步

| 项 | 状态 | 说明 |
|---|---|---|
| A4 窗口 resize / DPI | ✅ macOS | AppleScript resize 到 1000×700 验证 |
| A5 chrome + content + 切换 | ✅ macOS（IME 待人工） | 3 个 browser、active tab 标题跟随 |
| C1 CDP session | ✅ macOS | 1+1 / screenshot / AX tree 均通 |
| C2 结构化观测 | ✅ macOS（v0） | example.com 1 元素 / 1301 字 |
| C3 动作 + 核验 | ✅ macOS（v0） | 点击 Learn more → Verified |
| 最小 Agent loop | ✅ macOS | scripted 2 步；真实 Qwen3.8 3 步 |
| React chrome UI | ✅ macOS（v0） | 72px 无边框 chrome + 自定义窗口控件 + WS 双向桥 |
| Agent 面板 | ✅ macOS（v0） | 右侧 CEF 面板，流式事件/工具卡 |
| 审批 / 取消 | ✅ macOS | 副作用工具 Allow/Deny；停止按钮拒绝挂起审批 |
| 会话历史 | ✅ macOS | 面板内存历史，200 条/512KB，重载恢复 |
| IME 组合输入 | 待人工 | 地址栏/内容 input 已具备；自动化不可靠 |
| HTTPS 首次连接失败 | 观察 | `ERR_CONNECTION_CLOSED` 后重试成功；需排查代理/网络/证书路径 |
| 总内存 ~830MB | 观察 | 3 个 browser；后续做标签丢弃/进程计数 |
| release keychain | 未验 | 目前 debug 用 mock keychain |
| Windows/Linux | 未验 | Gate B 尚未开始 |

建议下一步：补审批卡、停止/取消、面板会话历史；再做多标签 Agent（Tab Crew）与预算/轨迹；`mankong://` + Message Router 作为生产化替换。Windows/Linux 的 A4/A5 与 Gate B 仍待做。
