# CEF + Rust 实施方案（2026-12-09）

> 前提：你选择 **CEF + Rust**，接受包体、构建、签名的成本，换取三端一致的 Chromium、完整 CDP、进程沙箱与完全可控的浏览器行为。
> 本文把方案收敛到可执行：壳怎么选、CEF 怎么接、标签/会话/下载怎么做、哪些是硬门槛、两周先验证什么。
>
> 配套文档：
> - [`PHASE0-BACKLOG.md`](./PHASE0-BACKLOG.md)：Phase 0 拆成可建 Issue 的任务板（Gate A/B/C）。
> - [`CDP-WRAPPER.md`](./CDP-WRAPPER.md)：消息循环与 CDP 会话层的详细设计。

---

## 0. 结论：采用 B（raw `cef-rs` + `winit` 自写壳）

**A（Tauri 3 + `tauri-runtime-cef`）不考虑。** 原因：

- 浏览器需要的多标签、会话隔离、下载、扩展、IME，最后都要下探 raw CEF；Tauri 的 app 抽象会反复挡路。
- Tauri 3 CEF 在 Windows 当前无沙箱，这对浏览器是硬阻断。
- 3.0 仍是 alpha，API 变动会把壳层变成负债。

B 的代价是前期壳层工作量大，但换来完全控制，和浏览器产品的长期形态匹配。

| | A（已否决） | B（采用） |
|---|---|---|
| 本质 | Tauri 官方 CEF runtime | 直接用 `cef` crate + `winit` 管窗口 |
| 速度 | 快，但有抽象天花板 | 慢，先搭 4–6 周基础设施 |
| 控制力 | 中 | 高：`CefBrowserHost`、`CefRequestContext`、`WindowInfo` 全在手 |
| 多标签 | 多 webview（unstable） | 自己创建多个 child browser |
| 会话隔离 | 全局 profile 为主 | 每 profile 一个 `CefRequestContext` |
| Windows 沙箱 | 当前不支持 | `bootstrap.exe` + `sandbox` feature |
| 打包 | Tauri bundler | `bundle-cef-app` + 自建签名/更新 |
| API 稳定性 | alpha | 跟随 CEF，稳定但工作量大 |

**B 的核心不变**：`mk-agent` / `mk-page` / `mk-tools` / `mk-policy` / `mk-store` 与壳无关；只实现 `mk-host-cef` 适配。

---

## 1. 硬门槛：Windows 沙箱

浏览器要渲染不可信网页，**渲染进程沙箱不是可选项**。

- B 走 CEF 官方方案：应用编译为 DLL，由 `bootstrap.exe` 启动；`cef-rs` 的 `sandbox` feature + `bundle-cef-app` 会处理。这是选择 B 的核心理由之一。
- macOS：helper app 加载 `libcef_sandbox`；`bundle-cef-app` 生成 5 个 helper 并签名。
- Linux：依赖 unprivileged user namespaces 或 setuid `chrome-sandbox`；AppImage 不能带 setuid，需在文档中说明，deb/rpm 安装 helper。
- **任何平台都不允许 `--no-sandbox` 进入发布构建**。

---

## 2. 进程与线程模型

### 2.1 进程

CEF 是单可执行、多进程：

```
Mankong(.exe/.app)
├─ Browser process        # 你的 main：窗口、标签、Agent、策略
├─ Renderer processes     # 每个站点/标签，sandboxed
├─ GPU process
├─ Network/Utility
├─ Plugin
└─ (Windows) bootstrap.exe / bootstrapc.exe  # 沙箱启动器
```

- 同一个二进制以 `--type=renderer|gpu-process|utility|...` 重启自己；入口必须先调用 CEF 的 `execute_process`，识别 helper 分支并直接返回，浏览器进程才继续 `initialize`。
- macOS 需要 5 个 helper app（`Helper`、`Helper (GPU)`、`Helper (Renderer)`、`Helper (Plugin)`、`Helper (Alerts)`）；用 `bundle-cef-app` 生成并签名。
- 崩溃隔离：renderer 崩溃只影响该标签，捕获 `CefLoadHandler::on_render_process_terminated`，**默认提示用户并重载**，不静默重试；Agent 暂停该标签，等待用户决定。恢复时只重放只读操作，绝不自动重放副作用动作。Browser process 崩溃由外部守护/重启处理。

### 2.2 线程（最容易踩坑）

- **CEF UI thread 不能阻塞**。`CefClient` 的各 handler（life span、load、display、request、download、render、dialog、context menu、keyboard）都跑在 CEF 的 UI/IO 线程；在里面 await、等锁、做重活都会卡住整个浏览器。
- 正确做法：

```
CEF UI thread callback
  → 只做拷贝/校验
  → std::sync::mpsc / tokio::sync::mpsc 发送
  → tokio task 处理（CDP 请求、策略、存储、模型）
  → 需要操作 CEF 时，cef::post_task(ThreadId::UI, ...) 投递回去
```

- 为每个标签维护一个 `CdpSession` actor；所有 CDP 请求串行化到该 actor，避免 ID 竞争和乱序。
- Agent 的工具执行按标签串行；跨标签可并行（子 Agent 除外，需显式隔离）。

### 2.3 消息循环：CEF 与 winit 共处

这是 B 路线的第一个技术 spike，必须尽早验证。

- CEF UI thread 必须在主线程；winit 事件循环也在主线程。
- 用 `Settings.external_message_pump = 1`，不要 `run_message_loop()` 阻塞。
- 在 winit 的 `about_to_wait` / 定时器里调用 `cef::do_message_loop_work()`。
- 实现 `BrowserProcessHandler::on_schedule_message_pump_work(delay_ms)`，用它唤醒 winit；没有它会出现「CEF 卡住/延迟」或「空转 100% CPU」。
- **`delay_ms` 语义要精确处理**：
  - `delay_ms <= 0`：表示“立刻再泵一次”。不要每次都 `WaitUntil(now)`，否则高负载下会 busy-loop。做法是立即 `do_message_loop_work()`，连续泵最多 N 次（建议 8–10 次）或最多 4ms，然后强制让出事件循环。
  - `delay_ms > 0`：`ControlFlow::WaitUntil(now + delay_ms)`，到期再泵。
  - 维护 `pump_budget`/`last_pump_at`，防止 CEF 饿死 winit。
- **输入优先**：winit 的鼠标/键盘/IME/窗口事件先处理，再泵 CEF。否则会出现“点了按钮半天没反应”。
- **时间片**：单次 `about_to_wait` 里 CEF 工作不超过 ~4ms，把控制权还给事件循环；重活仍然走 tokio。
- **监控**：空闲 CPU > 5% 或输入延迟 > 50ms 视为 spike 失败，先修消息泵再往下做。
- 初始化顺序（macOS/Windows/Linux 都要实测）：
  1. 创建 winit `EventLoop`；
  2. 创建原生窗口，拿到 raw handle；
  3. CEF `initialize`（`no_sandbox=false`，sandbox info 在 Windows 由 bootstrap 提供）；
  4. 创建 child browser；
  5. 进入 winit 事件循环，泵 CEF。
- Linux：X11 最稳；Wayland 下 CEF 窗口化可能要走 XWayland，需在支持矩阵里明确；GTK 初始化与 winit 的 GTK 依赖不要混。
- macOS：winit 已拥有 `NSApplication`；CEF 的 helper/NSView 嵌入要避免与 winit 的 app delegate 冲突，Phase 0 必须验证。

**Phase 0 实测补充（2026-12-09）**：

- **必须周期性泵**：`OnScheduleMessagePumpWork` 只是提示，CEF 仍要求应用持续调用 `CefDoMessageLoopWork()`。macOS 用 4ms `CFRunLoopTimer`，无请求时也至少每 8ms 泵一次；只在回调时泵会导致导航永久不开始。
- **不要在 winit 回调里泵**：`about_to_wait` 里泵会运行嵌套 AppKit loop，触发 winit 重入 panic。泵必须放在 winit 处理器之外的 CFRunLoop 源里。
- **Alloy 要加 `--use-alloy-style`**：只设 `WindowInfo.runtime_style` 不够，CEF 仍会画自带工具栏。
- **macOS 必须补 `CefAppProtocol`**：给 `NSApplication` 添加 `isHandlingSendEvent` / `setHandlingSendEvent:` 并 swizzle `sendEvent:`，否则 Alloy 直接抛 `NSInvalidArgumentException`。
- 细节与复现见 [`PHASE0-FINDINGS.md`](./PHASE0-FINDINGS.md)。

---

## 3. 标签、窗口、会话

### 3.1 标签模型

```
Tab {
  id, cef_browser, cdp: CdpSession,
  state: url/title/favicon/loading/history_index,
  profile: ProfileId,
  visibility: Active | Background | Discarded,
}
```

- 每个标签一个独立 CEF browser + 一个 CDP session。
- 切换标签：显示/隐藏 view、`WasHidden`、焦点转移；后台标签保留但可节流。
- 关闭：`CloseBrowser(force_close)`；确认 beforeunload 由策略层接管。
- 标签丢弃：后台超过 N 分钟且内存超阈值 → 保存 URL/滚动/表单快照 → 销毁 renderer → 需要时恢复。CEF 的 `CefBrowserHost::WasHidden` + 自己管理。
- 弹出窗口：`on_new_window` 一律转成应用内新标签；不要让 CEF 自己开无标签的原生窗口，否则 Agent 管不到。

### 3.2 布局：winit 窗口 + CEF 子窗口

B 路线的推荐形态：

```
winit 原生窗口（自绘标题栏/圆角/阴影）
├─ 顶部 chrome：一个本地 CEF browser（mankong://ui）
│   标签栏 / 地址栏 / 菜单 / 审批卡 / find bar
└─ 内容区：每个标签一个 CEF browser（WindowInfo::set_as_child）
    随标签切换显示/隐藏、改 bounds
```

- **chrome 用本地 CEF browser + HTML/React**：开发效率最高，和内容页同引擎；通过 `mankong://` 自定义 scheme 加载内置资源，JS↔Rust 走 CEF message router 或本地 WebSocket。
- **内容用窗口化 CEF**：视频、IME、PDF、无障碍走 Chromium 原生路径，兼容性最好。
- **不用 CEF Views 做 chrome**：cef-rs 虽然暴露了 Views，但用原生控件写标签栏/地址栏成本高、样式受限；HTML 更快。
- **Runtime style 要实测**：`RuntimeStyle::ALLOY` 更适合嵌入式内容，`CHROME` 带更多 Chrome 功能但可能引入不需要的 UI/快捷键。内容页先用 Alloy 跑通，再按 PDF/扩展需求评估 Chrome。
- **macOS NSView 嵌入不要硬塞 contentView**：用 winit 创建顶层窗口后，创建一个自己的 container `NSView` 作为 CEF parent，CEF `set_as_child` 指向它；winit 只负责顶层窗口与事件转发。Phase 0 单独做一个 macOS 最小嵌入 spike，验 IME、焦点、全屏、Retina、resize。
- **浮层**：下拉菜单、find bar、审批卡先限制在 chrome 区域内；跨内容区的浮层（右键菜单、权限气泡）用独立的无边框顶层窗口，或后期加一层透明 OSR webview。不要试图让 chrome 子窗口覆盖内容子窗口，原生子窗口的 z-order 会打架。
- **OSR 全合成**：`set_as_windowless` + wgpu 可以做到单表面、完全自由的 UI，但输入/IME/视频/DRM/无障碍全部自己接；作为后期演进，不作为 v0.1。

**Chrome UI ↔ Rust 通信优先级**：

| 通道 | 优点 | 缺点 | 用途 |
|---|---|---|---|
| CEF Message Router (`cefQuery`) | 无额外端口、天然同进程、安全 | 调试略麻烦 | **生产首选** |
| 本地 WebSocket | 热重载/调试方便 | 多一个端口，需要 token 鉴权 | 仅开发期 |
| `Runtime.addBinding` | 简单 | 页面上下文污染、易被页面调用 | 不推荐给 chrome UI |

生产路径只保留 Message Router；开发构建可以同时开 WebSocket，但必须绑定 loopback + 一次性 token。

窗口缩放时同步所有 child browser 的 `bounds`；macOS 注意 `scale_factor`（Retina），Windows 注意 DPI 变化，Linux 注意 X11 坐标。

> Phase 0 实测：winit 的 macOS content view 是 **flipped**（top-left origin）。`SetAsChild` 的 bounds 与 `NSView setFrame:` 都按 top-left 使用，**不要**再做 bottom-left 转换；否则 chrome 条会跑到窗口底部。

### 3.3 Profile / 会话隔离

这是 B 路线相对 A 的最大优势之一。

- 每个 profile 一个 `CefRequestContext`：Cookie、缓存、localStorage、IndexedDB、权限、代理都按 context 隔离。
- 创建 browser 时把 request context 传给 `browser_host_create_browser`；标签记录 `ProfileId`。
- 登录态：
  - 持久 profile 单写者：同一时刻只允许一个实例写该目录；多窗口共享。
  - 临时容器：任务级隔离，可 seed cookie。
  - 借用模式：连接外部 Chrome/Edge（CDP），登录态最强但隔离最弱。
- **借用模式安全边界**：外部 Chrome 里可能有用户真实登录态，Agent 默认禁止 L3 动作（支付、发送、删除、授权）；必须每次都人工审批，且不能把 cookie 导出到其他 profile。
- **Cookie 迁移显式化**：持久 profile ↔ 临时容器之间的 cookie 迁移只能由用户显式操作，不做后台自动同步；迁移记录审计。
- Cookie 导入/导出：CDP `Network.getAllCookies` / `Network.setCookies`；敏感值加密存 OS keychain；模型永不接触明文。
- 隐私窗口：独立 request context + 内存/临时缓存，关闭即清。

### 3.4 下载

优先走 CDP，避免依赖 CEF 的下载 UI：

- `Browser.setDownloadBehavior`（`behavior: allow`, `downloadPath`, `eventsEnabled: true`）。
- 事件：`Browser.downloadWillBegin`、`Browser.downloadProgress`。
- **来源标记**：`downloadWillBegin` 里记录 `source = agent | user`；Agent 触发的下载先过策略层，必要时弹审批；用户手动下载只做危险类型检查。
- 暂停/恢复/取消：CEF/Chromium 的 CDP 下载控制有限；可先用 `mk-ext-download`（分段 HTTP + Range + 断点续传）接管直链，浏览器内触发的下载落盘后转交。
- 也可以实现 `CefDownloadHandler` 做原生下载；但统一走 CDP 更容易和 Agent 的审计/核验对齐。
- **隔离目录**：可执行文件/脚本（.exe/.dmg/.msi/.sh/.ps1 等）默认下载到隔离目录，二次确认后才允许移动到用户 Downloads 或运行。
- 下载完成校验：大小 + SHA-256 + 类型嗅探；危险类型默认要求确认。

### 3.5 权限、证书、代理

- 权限：`CefPermissionHandler` + `CefContentSettingValues`；默认拒绝；按 origin 记录；摄像头/麦克风每次询问。
- 证书错误：默认阻断；仅用户显式信任的 host 放行；记录审计。
- 代理：全局 `CefSettings` 或 per-`CefRequestContext` proxy；支持系统代理/PAC/手动；Agent 的 `fetch` 不走浏览器代理时要有独立出口策略。
- 安全策略：不传 `--no-sandbox`、不传 `--disable-web-security`；发布版忽略外部命令行开关。

---

## 4. CDP 层：Agent 的神经末梢

### 4.1 会话封装

cef-rs 156 已经提供安全包装：`BrowserHost::send_dev_tools_message`、`add_dev_tools_message_observer`、`wrap_dev_tools_message_observer!`。Phase 0 实测**不需要 raw 指针**，也暂不需要 `cdp_raw.rs`：

- 每个 `BrowserHost` 注册一个 observer，接收 `on_dev_tools_method_result` / `on_dev_tools_event` / `on_dev_tools_agent_detached`。
- observer 回调只拷贝 bytes 并投递到 tokio channel；`CdpSession` actor 持有 pending map、超时和事件广播。
- 发送端用 `cef::post_task(ThreadId::UI, …)` 回到 CEF UI 线程，再调用 `send_dev_tools_message`。
- 不要依赖远程调试端口；发布版不开放 `--remote-debugging-port`。需要调试时用 pipe 或仅开发构建。
- `send_dev_tools_message` 的返回只表示“是否入队”，不代表执行成功；真正的结果以 observer 的 method_result 为准。
- 若未来 cef-rs 缺某个方法，再把 raw 调用收口到 `mk-host-cef/src/cdp_raw.rs`，每个 `unsafe` 写 `// SAFETY:`。

建议封装：

```rust
struct CdpSession {
    tx: mpsc::Sender<CdpCommand>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<CdpResult>>>>,
    events: broadcast::Sender<CdpEvent>,
}

enum CdpCommand {
    Send { method: String, params: Value, reply: oneshot::Sender<CdpResult> },
    Enable { domains: Vec<&'static str> },
}
```

- 请求 ID 用进程内 `AtomicU64` 发号，不要依赖外部计数器；只要只有 `mk-host-cef` 在发 CDP 请求，就不会和 CEF 内部请求冲突。未来若接入第二个发送者，改成集中发号器。
- 超时（默认 5s，导航/截图可放宽）；超时后清理 pending，返回明确错误。
- 事件：`Page.*`、`Runtime.*`、`Network.*`、`Log.*`、`Target.*`、`Browser.*`；转成内部 `HostEvent`。
- 每个标签一个 session；popup 是独立 browser，需要单独 attach。
- **背压**：每 session 限制 in-flight 请求数（如 32）；CDP 事件队列超过阈值时丢弃可合并事件（如重复的 network progress），保留导航/生命周期/错误。
- **拆除顺序**：标签关闭时先注销 observer，再关闭 browser；避免回调打到已释放的 session。

### 4.2 要用的域

| 域 | 用途 |
|---|---|
| `Page` | 导航、生命周期、截图、下载、脚本注入 |
| `Runtime` | 执行 JS、console、异常、binding |
| `DOM` | 文档树、节点、文件上传、滚动 |
| `Accessibility` | AX 树，结构化观测 |
| `Network` | 请求/响应、cookie、缓存、拦截（可选） |
| `Input` | 真实鼠标/键盘/IME |
| `Emulation` | 设备、深色、时区、UA、地理 |
| `Target` | iframe/popup/worker 会话 |
| `Log` | 浏览器日志、CSP/混合内容 |
| `Overlay` | 高亮元素、Agent 光标 |
| `Browser` | 下载、权限、版本 |

### 4.3 动作：真实输入优先

- 滚动到元素：`DOM.scrollIntoViewIfNeeded`。
- 点击：`Input.dispatchMouseEvent`（mousePressed/mouseReleased，带坐标、button、clickCount）。
- 输入：先 focus，再 `Input.insertText`；需要逐键触发时用 `Input.dispatchKeyEvent`。
- 键盘：Enter/Tab/Escape/快捷键。
- 文件上传：`DOM.setFileInputFiles`。
- 选择框：优先真实点击选项；失败再 `Runtime.callFunctionOn` 设置值并派发 `input/change`。
- 兜底：`element.click()` 只用于真实输入失败且用户允许的场景；记录「非真实输入」标记。

### 4.4 观测：AX + DOM + 文本 + 截图

- `Accessibility.getFullAXTree`：角色、名称、状态、层级。
- `DOMSnapshot.captureSnapshot`：节点、布局、样式、文本；比 `DOM.getDocument` 更适合批量。
- `Runtime.evaluate`：可见文本、landmark、表单值、滚动位置。
- `Page.captureScreenshot`：按需；`captureBeyondViewport` 做全页；缩略图用于核验。
- ref 绑定：优先 CDP `backendNodeId`；跨观测不稳定时，注入 `data-mk-ref` 并维护映射；epoch 失效即重新观测。
- 预算：元素 ≤ 400、文本 ≤ 20k 字符、默认不返回整页 HTML；隐藏/重复/纯装饰节点裁剪。

### 4.5 核验

```
before = observe()
act(ref, action)
wait_stable(timeout ≤ 2s)   // DOM 静默 + network idle + readyState
after = observe()
verdict = diff(before, after) // url/title/dom-hash/关键元素/截图
```

返回 `verified / unchanged / diverged` + 差异摘要。对 `click/type/submit/upload/navigate` 强制执行；只读动作可跳过。

### 4.6 iframe / Shadow DOM / 动态页面

- iframe：主文档观测默认只含顶层；需要时通过 `Page.getFrameTree` + `Target.attachToTarget` 进入子帧；跨进程 iframe 用 flattened session。
- Shadow DOM：JS 侧递归 `shadowRoot`；AX 树通常已穿透。
- 动态页面：`MutationObserver` 去抖 + `Page.lifecycleEvent` + 网络静默；等待策略分层（元素/文本/URL/网络/DOM）。
- SPA：监听 `history.pushState/replaceState`、`popstate`，更新 epoch。

---

## 5. Page Protocol（注入层）

- 注入时机：`Page.addScriptToEvaluateOnNewDocument`，确保每个新文档都有；`Runtime.evaluate` 做握手/补注入。
- 版本：`page.hello` 返回 `{protocol: 1, engine: "cef-154"}`；不匹配则拒绝工具调用并提示升级。
- 方法：`observe / act / wait / extract / scroll / dialog / highlight / frame`。
- 所有方法返回结构化 JSON，禁止返回异常字符串让模型猜。
- 安全：注入脚本只读/操作 DOM，不持有密钥；所有副作用仍走原生策略层。
- 可测试：同一套协议在 `host-cdp`（无头 Chromium）上跑评测，CEF 只做最终兼容验证。

---

## 6. Agent 运行时（与壳无关）

保持 `docs/PLAN.md` 的设计：

- 薄循环 + 工具 Schema + 上下文压缩 + 策略 + 核验 + 轨迹。
- 模型：OpenAI 兼容 / Anthropic / Ollama；流式、工具调用归一化、主备切换、预算。
- 工具：observe/act/wait/extract/screenshot/tabs/navigate/download/executeJS 等 25–30 个。
- 记忆/技能/定时任务/子 Agent：SQLite + FTS5；按 profile 隔离。
- 对外：MCP Server（stdio + Streamable HTTP）+ 本地自动化桥（HTTP/SSE，Bearer token）。
- 可观测：JSONL 轨迹、每回合自述、失败分类、能力缺口、eval 导出。

CEF 只影响 `mk-host-cef` 与 `mk-page` 的注入/动作实现；Agent 逻辑不绑定 CEF。

---

## 7. 安全基线

| 项 | 要求 |
|---|---|
| 进程沙箱 | macOS/Linux 必须；Windows 用 bootstrap，未解决前不发布 |
| 站点隔离 | 保持 Chromium site isolation；不要关 |
| 导航 | 阻断 `file://`、`javascript:`（用户脚本除外）、未知外部协议；下载/打开外部程序需确认 |
| 权限 | 默认拒绝；按 origin 记录；摄像头/麦克风/屏幕共享每次问 |
| 密钥 | OS keychain；模型只触发 `fillCredentials(origin)`，永不看明文 |
| 注入 | 页面内容标记为不可信；不进入系统指令；工具输出截断/清洗 |
| 出站 | Agent `fetch` 禁内网/环回/云元数据；浏览器导航按策略 |
| 审批 | L0 只读自动；L1 导航记录；L2 输入首次确认；L3 支付/发送/删除每次确认；L4 系统级显式授权 |
| 审计 | 每次工具调用：参数哈希、前后截图、结果、审批人；可回放 |
| 应急 | 全局 kill switch；按站点暂停 Agent；崩溃后恢复但不自动重放副作用 |

---

## 8. 构建与分发

### 8.1 版本与依赖

```toml
[dependencies]
cef = "156"
winit = "0.30"
raw-window-handle = "0.6"
tokio = { version = "1", features = ["full"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
```

- 用 `export-cef-dir` 把 CEF 二进制缓存到 `~/.local/share/cef`（或 `CEF_PATH`），避免每次构建重复下载。
- 用 `bundle-cef-app` 打包；Windows 开启 `sandbox` feature，产出 DLL + `bootstrap.exe`。
- **锁定 CEF 版本 + 二进制哈希**：`Cargo.toml` 锁 `cef` 版本，`Cargo.lock` 提交；CI/脚本里记录 CEF 分发的 SHA-256（`cef.lock` 或 download manifest），校验失败直接失败。升级必须走单独 PR，跑完整三端兼容矩阵。
- **升级策略**：CEF 升级分支只做版本变更 + 冒烟；功能 PR 不夹带升级。Chromium 大版本可能改变 CDP 行为，评测基线要重跑。
- `cef` crate 是 CEF C API 的 Rust 绑定；缺的便利方法（如 `send_dev_tools_message`）用 raw 绑定补，unsafe 限制在 `mk-host-cef` 内。

### 8.2 三端

| 平台 | 产物 | 关键点 |
|---|---|---|
| macOS | `.app` + 5 helper + framework | 公证、hardened runtime、JIT entitlements、universal（x64/arm64）需 spike |
| Windows | `.exe`/DLL + `bootstrap.exe` | 代码签名、安装器、沙箱、无 WebView2 依赖 |
| Linux | AppImage / deb / rpm | X11 优先；`chrome-sandbox` setuid 或 user namespaces；AppImage 不能带 setuid |

- 体积预期：安装包 150–250MB，安装后 400–600MB；内存基线 250–400MB + 每标签 renderer。
- 首次构建下载 CEF 约 1GB；CI 缓存 `CEF_PATH`。
- 更新：先全量更新；CEF 体积大，后续再做二进制差分。
- 崩溃：CEF `crashpad`/minidump + 本地日志；默认不上传页面内容。

### 8.3 CI 矩阵

- macOS arm64/x64、Windows x64/arm64、Ubuntu 22.04/24.04（X11；Wayland 单独作业）。
- 任务：`cargo fmt --check`、`clippy -D warnings`、单测、CEF 冒烟（启动 + 打开页面 + CDP 截图）、打包、签名（release）。
- CEF 冒烟测试必须包含：多标签、CDP AX 树、点击/输入、下载、崩溃恢复、profile 隔离。
- Linux CI 用 Xvfb 跑窗口化 CEF；不要只测 OSR。

---

## 9. 里程碑（CEF 版）

> 假设 3–5 人：2–3 Rust、1 前端、1 产品/QA。单人乘 2 左右。

### Phase 0：B 方案可行性 Spike（4–5 周）

拆成两个独立 Gate，避免“能跑但沙箱没生效”的假通过：

**Gate A：消息循环 + 双 browser + IME/缩放（三端）**

- `cef-rs` + `winit` hello world：三端启动。
- 消息循环：`external_message_pump` + `do_message_loop_work` + `on_schedule_message_pump_work`；`delay_ms<=0` 有泵预算，空闲 CPU < 5%，输入无延迟。
- 原生窗口 + 两个 child CEF browser（chrome UI + 内容），切换/缩放/焦点/IME 正常。
- macOS 单独 spike：自建 container NSView、IME、全屏、Retina、resize。
- **Gate A 通过标准**：三端各跑 10 分钟交互无卡死；CPU/输入延迟达标；IME 可用。

**Gate B：Windows bootstrap 沙箱 + 打包**

- Windows：DLL + `bootstrap.exe` 启动，`no_sandbox=false`；用进程检查确认 renderer 受限，而不是只看“能启动”。
- macOS：5 helper + hardened runtime/公证冒烟；Linux：X11 + `chrome-sandbox`/user namespaces。
- 三端打包产物可安装/运行；签名链路打通。
- **Gate B 通过标准**：沙箱实际生效（renderer 进程被约束）；安装包可分发；崩溃可恢复。

**Gate C（可与 A/B 并行）：Agent 链路**

- CDP：`Accessibility.getFullAXTree` + `DOMSnapshot` + 截图 + 真实点击/输入。
- Profile/会话隔离（`CefRequestContext`）、下载、PDF/视频/扩展冒烟。
- 10 个 fixture 任务跑通（优先在 `host-cdp` 上验 Agent 逻辑）。
- **Gate C 通过标准**：观测/动作/核验闭环；profile 隔离有效；下载来源标记正确。

**Phase 0 退出条件**：A + B + C 全部通过，ADR 明确记录消息泵、macOS 嵌入、Wayland、沙箱结论。

### Phase 1：浏览器 MVP（8–10 周）

- 标签、地址栏、前进后退、历史、书签、下载、权限、profile。
- Agent 面板/浮窗：流式、轨迹、计划、审批、接管。
- 20 个工具；SQLite + keychain；模型 2 家 + Ollama。
- 三端内测（Windows 走 bootstrap 沙箱）。
- **Gate**：10 名内测用户日常浏览 + 20 个真实任务。

### Phase 2：可信与深度（8–10 周）

- 观测 v2：AX/DOM/ref/diff、观察缓存、动作核验。
- 审批策略、站点规则、注入防护、审计/回放。
- 记忆、技能、会话恢复、profile 隔离。
- MCP Server + 自动化桥 + CLI。
- **Gate**：注入红队通过；任务成功率 ≥ 85%。

### Phase 3：生产化（8–12 周）

- 多窗口、标签丢弃/恢复、崩溃恢复、更新、崩溃上报。
- 扩展/PDF/DRM 按范围取舍；子 Agent、定时任务、通知。
- 三端签名/公证/安装包；自动更新；v1.0 RC。
- **Gate**：三端发布候选；安全审计通过。

### Phase 4：移动（可选）

- iOS WKWebView / Android WebView 或 GeckoView；复用 Agent/工具/协议。

---

## 10. 风险清单

| 风险 | 级别 | 对策 |
|---|---|---|
| CEF 与 winit 消息循环集成 | **高** | Phase 0 先做；external pump + OnScheduleMessagePumpWork；避免空转/卡顿 |
| macOS NSApplication / NSView 嵌入冲突 | **高** | 先做最小 child browser；必要时用 CEF Views 或自管 NSWindow |
| Linux Wayland 窗口化 | 高 | X11 优先；Wayland 走 XWayland 或明确不支持；CI 用 Xvfb |
| 原生子窗口 z-order / 浮层 | 中 | chrome 浮层限制在顶部区域；全局菜单用顶层无边框窗口 |
| raw CDP 包装缺失 | 中 | 用 raw `send_dev_tools_message` + `DevToolsMessageObserver`；unsafe 隔离 |
| Windows bootstrap 沙箱链路 | **高** | Phase 0 验证 DLL + bootstrap + 签名；不要用 `--no-sandbox` |
| CEF 功能缺口（扩展/PDF/DRM） | 中 | 明确 v1 边界；PDF.js/系统查看器兜底；DRM 单独评估 |
| 构建/签名/体积 | 中 | 尽早打通 CI；CEF 缓存；全量更新先行 |
| CEF UI 线程阻塞 | 高 | 所有回调只投递 channel；禁止 await/emit；超时与看门狗 |
| 崩溃与内存 | 中 | 标签丢弃、进程监控、crashpad、恢复策略 |
| 站点兼容/风控 | 中 | 真实 UA、持久 profile、人类接管；不绕过验证码 |
| 团队 CEF/Rust 经验 | 高 | Phase 0 以 spike 为准；必要时引入 CEF 顾问 |

---

## 11. 三周 Spike 清单（B 方案，可直接执行）

| # | 任务 | 通过标准 |
|---|---|---|
| 1 | `cef-rs` + `winit` 在 macOS/Windows/Linux 启动 | 三端窗口出现，能打开 example.com |
| 2 | 消息循环 | 无空转 100% CPU、无输入延迟；`OnScheduleMessagePumpWork` 生效 |
| 3 | 原生窗口 + child browser | 一个内容 browser 正确嵌入 winit 窗口，缩放/DPI 正常 |
| 4 | 双浏览器布局 | chrome browser + 内容 browser，bounds/焦点/IME 正常 |
| 5 | 打包 + 签名 | macOS `.app`（5 helper）；Linux AppImage/deb；Windows DLL+bootstrap |
| 6 | Windows 沙箱 | bootstrap 启动，`no_sandbox=false`，renderer 进程受限 |
| 7 | CDP 观测 | `Accessibility.getFullAXTree` + `DOMSnapshot` + 截图成功 |
| 8 | CDP 动作 | 真实点击按钮、输入文本、回车提交，页面状态变化 |
| 9 | 核验 | before/after diff 返回 verified/diverged |
| 10 | 会话隔离 | 两个 `CefRequestContext` 的 cookie/localStorage 互不可见 |
| 11 | 下载 | CDP 触发下载，落盘、进度、完成校验 |
| 12 | 兼容冒烟 | PDF、YouTube、复杂表单、iframe、Shadow DOM 各一例 |
| 13 | 性能 | 冷启动、内存、标签切换、观测 P95 有基线 |
| 14 | ADR | 记录消息循环、沙箱、Wayland、macOS 嵌入结论与风险 |

---

## 12. 立刻可做的工程骨架

```
Mankong/
├─ apps/
│  ├─ desktop/                 # raw cef-rs + winit（唯一壳）
│  └─ cli/                     # 无头 Agent / 评测（host-cdp）
├─ crates/
│  ├─ mk-proto/                # Page Protocol / 工具 Schema / 事件
│  ├─ mk-host-cef/             # CEF adapter：tabs、CDP、download、profile
│  ├─ mk-page/                 # 注入脚本、ref、观测压缩、核验
│  ├─ mk-agent/                # 循环、上下文、模型
│  ├─ mk-tools/                # 工具注册表
│  ├─ mk-policy/               # 审批、来源、注入防护、审计
│  ├─ mk-store/                # SQLite/FTS
│  ├─ mk-bridge/               # 本地 HTTP/SSE
│  └─ mk-mcp/                  # MCP server
├─ packages/chrome-ui/         # React + Vite
├─ docs/
└─ tests/evals/
```

**第一周只做三件事**：

1. `apps/desktop` 用 `cef-rs` + `winit` 打开 example.com，消息循环稳定。
2. `mk-host-cef` 封装 `send_dev_tools_message` + observer，拿到 AX 树和截图。
3. `mk-page` 用 CDP 在 example.com 上完成「观测 → 点击 → 核验」一条链路。

三条都通了，再写 chrome UI 和标签管理。

---

## 13. 第一周技术骨架（关键代码形状）

> 以下是形状示意，具体以当前 `cef` crate 版本为准；目的是先打通链路，不是最终结构。

### 13.1 入口：helper 分支先于一切

```rust
fn main() {
    let args = cef::args::Args::new();
    let cmd_line = args.as_cmd_line().expect("command line");

    // renderer/gpu/utility 进程：执行 helper 后直接返回
    let ret = cef::execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());
    if cmd_line.has_switch(Some(&cef::CefString::from("type"))) != 0 {
        debug_assert!(ret >= 0);
        return;
    }

    // 只有 browser process 继续
    run_browser(args.as_main_args(), cmd_line);
}
```

- Windows sandbox 构建走 DLL + `RunWinMain`，入口不同；开发构建可以走普通 `main`。
- macOS 先 `load_cef()` 加载 framework，再 `initialize`。

### 13.2 消息循环：external pump

```rust
let settings = cef::Settings {
    external_message_pump: 1,
    no_sandbox: 0,
    ..Default::default()
};
cef::initialize(Some(main_args), Some(&settings), Some(&mut app), sandbox_info);
```

```rust
// BrowserProcessHandler：告诉宿主什么时候该泵
wrap_browser_process_handler! {
    struct MankongBrowserProcessHandler { proxy: winit::event_loop::EventLoopProxy<UserEvent> }
    impl BrowserProcessHandler {
        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            let _ = self.proxy.send_event(UserEvent::CefWork { delay_ms });
        }
    }
}
```

```rust
impl ApplicationHandler<UserEvent> for App {
    fn about_to_wait(&mut self, el: &mut ActiveEventLoop) {
        // 1) 先处理 winit 输入/窗口事件（由 winit 在本函数前完成）
        // 2) 再给 CEF 一个时间片；不要一次泵到天荒地老
        let start = Instant::now();
        let mut pumps = 0;
        loop {
            cef::do_message_loop_work();
            pumps += 1;
            if start.elapsed() >= Duration::from_millis(4) || pumps >= 8 {
                break;
            }
        }

        // 3) 有正 delay 的 CefWork 才 WaitUntil；0 已在上面的循环里处理
        match self.next_cef_wake {
            Some(at) if at > Instant::now() => el.set_control_flow(ControlFlow::WaitUntil(at)),
            _ => el.set_control_flow(ControlFlow::Wait),
        }
    }
}
```

- 不要在 CEF 回调里直接操作 winit；只发 event。
- 没有 `OnScheduleMessagePumpWork` 时，CEF 的异步任务会延迟，表现为页面卡住。
- `delay_ms <= 0` 不要映射成 `WaitUntil(now)`；那是 busy-loop 的常见来源。

### 13.3 原生窗口 + child browser

```rust
let window_info = cef::WindowInfo::default().set_as_child(
    parent_handle, // Windows HWND / macOS NSView* / Linux X11 Window
    &cef::Rect { x: 0, y: CHROME_H, width, height },
);

cef::browser_host_create_browser(
    Some(&window_info),
    client.as_mut(),
    Some(&cef::CefString::from("https://example.com")),
    Some(&browser_settings),
    None,
    None,
);
```

- `parent_handle` 从 winit 的 `HasWindowHandle` 取：
  - Windows：`Win32WindowHandle::hwnd`
  - macOS：`AppKitWindowHandle::ns_view`
  - Linux：`XlibWindowHandle::window`
- 每个标签一个 browser；切换时对旧 browser `was_hidden(1)`，新 browser `was_hidden(0)` + 改 bounds。
- Chrome UI 用第二个 child browser，加载 `mankong://ui/`；内容区从 `y = CHROME_H` 开始。

### 13.4 Chrome UI 通道

- 注册 `mankong` scheme，把内置的 HTML/CSS/JS 从二进制返回；避免本地 HTTP 端口。
- JS↔Rust 用 CEF message router（`window.cefQuery`）或一条本地 WebSocket；前者少一个端口，后者调试方便。
- 所有 UI 命令都走 `mk-policy` 校验，不直接暴露文件/进程能力。

### 13.5 CDP

```rust
wrap_dev_tools_message_observer! {
    struct MankongDevToolsObserver { tx: mpsc::Sender<CdpEvent> }
    impl DevToolsMessageObserver {
        fn on_dev_tools_message(&self, browser: Option<&mut Browser>, message: Option<&[u8]>) -> i32 {
            // 只拷贝、发 channel，不做重活
            1
        }
        fn on_dev_tools_method_result(&self, browser: Option<&mut Browser>, message_id: i32, success: i32, result: Option<&[u8]>) -> i32 {
            // 匹配 pending request
            1
        }
        fn on_dev_tools_event(&self, browser: Option<&mut Browser>, method: Option<&CefString>, params: Option<&[u8]>) -> i32 {
            1
        }
    }
}
```

- 发送用 `BrowserHost` 的 raw `send_dev_tools_message`；request id 自己维护原子计数。
- 先启用 `Page`、`Runtime`、`DOM`、`Accessibility`、`Network`、`Log`。
- 第一张截图用 `Page.captureScreenshot`；第一棵 AX 树用 `Accessibility.getFullAXTree`。

### 13.6 第一周的验收

| 天 | 目标 |
|---|---|
| D1–2 | `cef-rs` + `winit` 打开 example.com；external pump 稳定，CPU 空闲 < 5%，输入无延迟 |
| D3 | 内容区 child browser 嵌入正确，DPI/Retina/缩放正常（先不做 chrome UI） |
| D4 | CDP observer 收到事件，`Page.captureScreenshot` 成功 |
| D5 | AX 树 + DOMSnapshot + 一次真实点击后的 before/after 核验 |

> chrome UI、标签栏、地址栏放到第二周。先把“能控”打通，比“好看”重要。
