# 消息循环与 CDP 封装设计（B 方案）

> **2026-12-09 实测更新**：cef-rs 156 已提供 `BrowserHost::send_dev_tools_message` 和 `add_dev_tools_message_observer` 的安全包装，Phase 0 不需要 raw `cdp_raw.rs`。实际实现见 `crates/mk-host-cef/src/cdp.rs`；本文的 raw 边界保留为“未来缺方法时的兜底”。
>
> 范围：`apps/desktop`（winit）+ `mk-host-cef`（CEF/CDP）+ `mk-page`（观测/动作）。
> 目标：把 Phase 0 里风险最高的两块——**CEF/winit 消息泵** 与 **CDP 会话层**——设计到可以直接写代码的程度。
> 关联：`docs/CEF-PLAN.md`、`docs/PHASE0-BACKLOG.md`（A2、C1）。

---

## 1. 目标与非目标

### 目标

- CEF 与 winit 共用一个主线程，空闲不空转，输入不延迟。
- 每个标签一个独立 CDP 会话；请求/响应/事件/超时/关闭都有确定行为。
- CEF 回调里不做重活；所有阻塞操作进 tokio。
- raw/unsafe 只出现在一个文件，生命周期假设写清楚。
- 观测/动作/核验建立在稳定 CDP 之上，不依赖 CEF 私有 handler。

### 非目标

- 不追求“CDP 全协议覆盖”；只实现 Agent 需要的域。
- 不做远程调试端口；发布版不暴露 `--remote-debugging-port`。
- 不在 Phase 0 做多窗口/标签丢弃/扩展管理。

---

## 2. 线程与消息泵

### 2.1 线程归属

```
Main thread (CEF UI thread + winit event loop)
├─ winit: window/input/IME/resize
├─ CEF: browser lifecycle, callbacks, do_message_loop_work
└─ PumpScheduler: 决定下一次何时泵

tokio runtime (worker threads)
├─ CdpSession actor（请求关联、超时、事件分发）
├─ Agent loop / 模型流
├─ 存储 / 策略 / 下载
└─ 通过 cef::post_task 把“需要 CEF 的操作”投回主线程
```

规则：

1. **CEF UI thread 只做拷贝、校验、投递**；不做 IO、不 await、不锁长临界区。
2. **tokio 不直接碰 CEF**；需要 CEF 时 `post_task(ThreadId::UI, …)`。
3. **winit 输入优先**：winit 已经在 `about_to_wait` 之前分发输入；不要在 `about_to_wait` 里长时间独占。
4. **CEF 时间片 ≤ 4ms**；到点让出，下一轮再泵。

### 2.2 PumpScheduler 状态

```rust
struct PumpScheduler {
    /// CEF 要求“尽快再泵一次”
    pump_now: bool,
    /// CEF 要求“delay 之后泵”
    next_deadline: Option<Instant>,
    /// 连续 0-delay 的次数，用于防 busy-loop
    zero_delay_streak: u32,
    /// 最近一次实际泵的时间
    last_pump: Instant,
}
```

`on_schedule_message_pump_work(delay_ms)`：

| 输入 | 行为 |
|---|---|
| `delay_ms <= 0` | `pump_now = true`；`EventLoopProxy.send_event(Wake)` |
| `delay_ms > 0` | `next_deadline = now + delay`；`send_event(Wake)` |

`about_to_wait`：

```
1. 计算 now
2. if pump_now || next_deadline <= now:
     budget = 4ms / 8 次
     loop:
       do_message_loop_work()
       if elapsed >= 4ms || iterations >= 8: break
     清零 pump_now / 过期 deadline
3. 计算下一次 control flow:
     - 有 next_deadline 且 > now -> WaitUntil(next_deadline)
     - 否则 -> Wait
```

防 busy-loop：

- `delay_ms <= 0` 连续超过 8 次，强制 `WaitUntil(now + 1ms)` 让出一次。
- 监控 `last_pump`：如果 1s 内泵超过 200 次，记 warn 并降级为 `WaitUntil(now + 2ms)`。
- 空闲 CPU > 5% 或输入延迟 > 50ms 视为 A2 失败。

### 2.3 初始化顺序

```
winit EventLoop::new()
  → create window (raw handle)
  → CEF load library / initialize(external_message_pump=1, no_sandbox=false)
  → create chrome/content browsers
  → EventLoop::run_app()
```

- macOS：先确认 `NSApplication` 已建立；CEF helper/NSView 嵌入单独 spike（A3）。
- Windows sandbox：bootstrap 调 `RunWinMain`，再进入同一套初始化；开发构建走普通 `main`。
- Linux：X11 优先；Wayland 走 XWayland 或明确不支持（B3）。

---

## 3. CDP 会话架构

### 3.1 组件

```
┌──────────────────────────────┐
│ CdpSessionHandle (cloneable) │  mpsc::Sender<CdpCommand>
└──────────────┬───────────────┘
               │
┌──────────────▼───────────────┐
│ CdpSession actor (tokio)      │
│ - next_id: u64               │
│ - pending: HashMap<u64, P>   │
│ - in_flight: Semaphore(32)   │
│ - events: broadcast::Sender  │
└──────┬────────────────▲──────┘
       │ post_task       │ inbound channel
       ▼                 │
┌────────────────────────┴─────┐
│ CEF UI thread                │
│ - raw send_dev_tools_message │
│ - DevToolsMessageObserver    │
│ - 只拷贝 + 投递               │
└──────────────────────────────┘
```

### 3.2 请求流程

```
tool -> CdpSessionHandle::send(method, params)
  -> actor 分配 id，放入 pending
  -> cef::post_task(UI, move || cdp_raw::send(browser, json))
  -> raw send 返回 0/1（入队成功）
  -> observer.on_dev_tools_method_result(id, success, result)
  -> inbound channel -> actor 匹配 id -> oneshot 唤醒
  -> 超时/关闭时清 pending 并返回错误
```

关键点：

- `send_dev_tools_message` 返回 **入队成功**，不是执行成功；以 `method_result` 为准。
- 超时默认 5s；`Page.navigate`/`Page.captureScreenshot` 可放宽到 15–30s。
- 每个 session 最多 32 个 in-flight；超过则排队或立即返回 `Busy`。
- `id` 由 actor 的 `u64` 递增分配；只有本层发请求，不会与 CEF 内部冲突。
- 请求取消：drop `oneshot` 后 actor 仍会收到结果，直接丢弃即可。

### 3.3 事件流

只启用需要的域：

| 域 | 何时启用 | 事件用途 |
|---|---|---|
| `Page` | 创建标签 | 生命周期、导航、加载、截图、下载 |
| `Runtime` | 创建标签 | console、异常、binding |
| `DOM` | 首次观测 | 文档树、节点、文件上传 |
| `Accessibility` | 首次观测 | AX 树 |
| `Network` | 需要网络日志/等待静默 | 请求、响应、失败、cookie |
| `Log` | 调试构建 | CSP、混合内容、浏览器日志 |
| `Target` | 需要 iframe/popup 时 | 子目标 attach |
| `Emulation` | 按需 | 设备、时区、UA、深色 |
| `Overlay` | 高亮时 | 元素高亮、Agent 光标 |
| `Browser` | 下载 | 下载行为与事件 |

映射到内部 `HostEvent`：

```rust
enum HostEvent {
    Navigated { url, title },
    LoadState { ready_state },
    DomSettled { epoch },
    Console { level, text },
    RequestFailed { url, error },
    Download { id, source, state, path },
    Dialog { kind, text },
    Crashed { reason },
    TargetAttached { target_id },
}
```

### 3.4 背压与丢弃

- inbound channel 用 bounded（如 1024）；满时：
  - 可合并事件（`Network.loadingFinished`、进度）丢弃旧值；
  - **永不丢弃** `Page.*` 生命周期、导航、崩溃、下载完成、权限请求。
- 每个事件带 `tab_id` + `epoch`；actor 只转发当前 epoch 的事件，旧 epoch 丢弃。
- 观测期间可临时暂停非关键事件，减少噪声。

### 3.5 拆除

顺序必须是：

```
1. session.close()
2. post_task(UI): remove_dev_tools_message_observer
3. 关闭 browser / 标签
4. actor 收到 Close -> 所有 pending 返回 SessionClosed -> 退出
5. drop broadcast sender；订阅者收到 Closed
```

- 任何回调都先检查 `session.closed`；避免打向已释放状态。
- 浏览器崩溃/导航到新进程时，旧 session 标记 `stale`，重新 attach 或重建。

---

## 4. unsafe 边界

只允许在 `mk-host-cef/src/cdp_raw.rs`：

```rust
// SAFETY:
// 1. `browser` 是 CEF 引用计数的 Browser，session 持有 clone，调用期间不会释放。
// 2. 本函数只在 CEF UI thread 调用（debug_assert currently_on(UI)）。
// 3. `message` 在调用返回前保持有效；CEF 不保留指针。
pub unsafe fn send_dev_tools_message(browser: *mut cef_browser_t, message: &[u8]) -> bool { ... }
```

要求：

- 每个 `unsafe` 块都有 `// SAFETY:`，写清生命周期/线程/所有权。
- 不在安全层暴露 raw 指针；`CdpSession` 只持有 `Browser`（安全包装）。
- observer 回调里的 `message/result/params` 指针只在回调期间有效，**立即 copy 到 `Vec<u8>`**。
- 用 `debug_assert_eq!(cef::currently_on(ThreadId::UI), 1)` 在 debug 构建抓线程错误。

---

## 5. 错误模型

```rust
enum CdpError {
    NotReady,          // 浏览器/observer 未就绪
    Timeout { method },// 超时
    SendFailed,        // send_dev_tools_message 入队失败
    Detached,          // 标签/进程已销毁
    Protocol { code, message },
    NavigationAborted,
    TargetGone,
    Busy,              // in-flight 超限
    Closed,
}
```

- 工具层把 `CdpError` 映射成结构化结果，不把 Rust 错误字符串直接丢给模型。
- 超时/Detached 时返回“页面可能已变化，请重新观测”，让 Agent 换策略。
- `NavigationAborted` 常见于用户点击链接/重定向，不算失败，返回当前 URL。

---

## 6. 观测、动作、核验

### 6.1 观测

```
observe():
  1. Runtime.evaluate: 注入脚本读取可见文本/landmark/滚动位置
  2. Accessibility.getFullAXTree
  3. DOMSnapshot.captureSnapshot（按需）
  4. 合并 -> 元素表 + ref + epoch
  5. 预算裁剪
```

- ref 优先用 CDP `backendNodeId`；跨快照不稳定时注入 `data-mk-ref` 并维护映射。
- Phase 0 已实现：每个文档生成 `doc` token，ref = `<doc>-eN`；同文档用 `WeakMap` 复用，host 按 `doc` 变化递增 `epoch`；`Accessibility.getFullAXTree` 融合为 `Observation.ax`；`PageSession` 提供 500ms 观测缓存。
- 每次导航/显著 DOM 变更 epoch++；旧 ref 返回 `StaleRef`。
- 默认不返回整页 HTML；需要时单独 `readHTML` 工具。

### 6.2 动作

```
act(ref, action):
  1. 校验 ref/epoch
  2. DOM.scrollIntoViewIfNeeded
  3. DOM.getBoxModel -> 取中心点
  4. Input.dispatchMouseEvent / Input.insertText / Input.dispatchKeyEvent
  5. wait_stable
  6. observe -> diff -> verdict
```

- 选择框优先真实点击；失败再 `Runtime.callFunctionOn` 设值 + 派发 `input/change`。
- 文件上传用 `DOM.setFileInputFiles`。
- 任何“非真实输入”都打标记，写入轨迹。

### 6.3 核验

```
before = observe()
act(...)
wait_stable(<=2s)
after = observe()
verdict =
  url/title 变化 或 dom_hash 变化 或 关键元素出现/消失 -> verified
  无变化 -> unchanged
  异常/错误页 -> diverged
```

- 对 `click/type/submit/upload/navigate` 强制执行。
- 只读动作可跳过；但 Agent 仍可显式要求核验。
- 截图只作辅助：缩略图 + 差异可疑时全图。

---

## 7. 测试策略

### 7.1 单元

- `CdpSession` 用一个 `FakeTransport`（mpsc 模拟 UI thread）测：
  - 并发 20 请求不串号；
  - 超时清理 pending；
  - 关闭时所有 pending 返回 `Closed`；
  - 慢消费者丢弃可合并事件、保留生命周期事件。

### 7.2 集成

- `host-cdp` + 无头 Chromium：跑观测/动作/核验 fixture；这是 Agent 逻辑的主评测环境。
- CEF：三端冒烟（启动、打开页面、AX 树、截图、一次点击）。
- 录制/回放：保存 CDP 事件序列 + DOM snapshot，离线回归。

### 7.3 性能基线

- 观测 P95 < 150ms；
- 点击到可交互 < 500ms（本地 fixture）；
- 空闲 CPU < 5%；
- 每标签内存增量有记录。

---

## 8. 代码骨架

```rust
// mk-host-cef/src/cdp.rs
pub struct CdpSession { /* actor handle */ }

impl CdpSession {
    pub async fn send(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value, CdpError>;
    pub fn events(&self) -> broadcast::Receiver<HostEvent>;
    pub async fn close(&self);
}

// mk-host-cef/src/cdp_raw.rs
pub(super) unsafe fn send_dev_tools_message(browser: *mut cef_browser_t, msg: &[u8]) -> bool;
pub(super) unsafe fn add_observer(browser: *mut cef_browser_t, observer: *mut cef_dev_tools_message_observer_t) -> bool;
pub(super) unsafe fn remove_observer(browser: *mut cef_browser_t, observer: *mut cef_dev_tools_message_observer_t) -> bool;

// mk-page/src/observe.rs
pub struct Observation { pub epoch: u64, pub url: String, pub title: String, pub elements: Vec<Element>, pub text: String }
pub struct Element { pub r#ref: String, pub role: String, pub name: String, pub bbox: Rect, pub enabled: bool }

// mk-page/src/act.rs
pub enum Action { Click, Type(String), Fill(String), Select(String), Hover, Scroll(i32), PressKey(String) }
pub enum Verdict { Verified { changes: Vec<String> }, Unchanged, Diverged { reason: String } }
```

---

## 9. 落地顺序

1. `CdpSession` + observer + `send("Runtime.evaluate","1+1")`。✅ 已完成
2. `Page.enable` + `Page.captureScreenshot`。✅ 已完成
3. `Accessibility.getFullAXTree` + 观测 JSON。✅ 已完成
4. `Input.dispatchMouseEvent` + 点击 fixture。✅ 已完成
5. 动作前后 diff + verdict。✅ 已完成（v0）
6. 再接 `mk-page` / `mk-tools` / Agent loop。⬜ 下一步

> 在 `1+1`、截图、AX 树、点击核验四件事都稳定前，不要开始写标签栏/Agent UI。
