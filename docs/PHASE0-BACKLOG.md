# Phase 0 Backlog：CEF + winit 可行性 Spike

> 用途：把 `docs/CEF-PLAN.md` 的 Phase 0 拆成可直接建 GitHub Issue 的任务。
> 约定：每个 Issue 都有 **Context / Scope / Acceptance / Out of scope / Depends on**；完成一个勾一个。
> 里程碑：`Phase 0`；建议标签：`phase0`、`area:cef`、`area:winit`、`area:cdp`、`area:security`、`gate:A|B|C`。

## 当前状态（2026-12-09）

| 任务 | 状态 | 证据 |
|---|---|---|
| A1 最小工程 | ✅ macOS | `cargo check` / `.app` 启动 |
| A2 消息泵 | ✅ macOS | 空闲主进程 3.7%，helper 合计 ~4.0% |
| A3 macOS 嵌入 | ✅ 初步 | `NSApplication` shim + child NSView 渲染正常 |
| A4 resize/DPI | ✅ macOS | AppleScript 1000×700，chrome/content 同步 |
| A5 双 browser/IME | ✅ macOS（IME 待人工） | chrome + 2 content，切换/标题跟随 |
| C1 CDP | ✅ macOS | 1+1 / screenshot / AX tree 均通 |
| C2 观测 v0 | ✅ macOS | 1 元素 / 1301 字 / AX 35；ref 稳定；缓存 11µs |
| C3 动作/核验 v0 | ✅ macOS | 点击 Learn more → Verified；导航后 StaleRef |
| 最小 Agent loop | ✅ macOS | scripted 2 步；OpenAI/Anthropic 真实模型 3 步 |
| React chrome UI | ✅ macOS | 72px 无边框 chrome + 自定义窗口控件 + 双向桥 |
| Agent 面板 | ✅ macOS | 右侧 CEF + 流式事件/工具卡 |
| 审批/取消 | ✅ macOS | 副作用工具 Allow/Deny；停止拒绝挂起审批 |
| 会话历史 | ✅ macOS | 内存历史，重载恢复；重启丢失 |
| 跨平台编译 + CI | ✅ CI | macOS 26 arm64、Windows x64、Linux x64/arm64 |
| Release CI | ✅ CI | v* tag → macOS/Windows/Linux 包 |
| Windows/Linux runtime | ⬜ | 仅 CI 编译，未实际运行 |
| C4–C8 | ⬜ | 下一步 |
| B1–B4 | ⬜ | 尚未开始 |

详见 [`PHASE0-FINDINGS.md`](./PHASE0-FINDINGS.md)。

---

## 依赖关系

```
A1 脚手架 ──> A2 消息泵 ──> A4 child browser ──> A5 双 browser/IME
      │                          │
      │                          └──> C10 CDP session ──> C11 观测 ──> C12 动作/核验
      │
      ├──> A3 macOS 嵌入 spike
      ├──> B1 Windows 沙箱
      ├──> B2 macOS 打包
      ├──> B3 Linux 打包
      └──> B4 版本锁定/CI

C13 Profile/下载 ──> C14 兼容/性能 ──> C15 ADR
```

**Phase 0 退出条件**：Gate A + Gate B + Gate C 全绿；C15 ADR 明确记录消息泵、macOS 嵌入、Wayland、Windows 沙箱结论。

---

## Gate A：消息循环、嵌入、布局

### A1. 搭 `apps/desktop` 最小工程（cef-rs + winit + helper 入口）

**Context**  
需要一个能编译、能启动、能识别 CEF helper 进程的最小桌面工程。

**Scope**
- [ ] 建立 Cargo workspace：`apps/desktop`、`crates/mk-proto`、`crates/mk-host-cef`、`crates/mk-page`。
- [ ] `apps/desktop` 依赖 `cef`、`winit`、`raw-window-handle`、`tokio`。
- [ ] 入口先 `execute_process`，识别 `--type=` helper 分支并返回。
- [ ] 浏览器进程 `initialize`，创建 winit 窗口，打开 `https://example.com`。
- [ ] 构建脚本支持 `CEF_PATH` / `export-cef-dir`。

**Acceptance**
- macOS/Windows/Linux 各能启动一个窗口并加载 example.com。
- helper 进程不会创建窗口；浏览器进程正常退出。
- `cargo fmt --check`、`clippy -D warnings` 通过。

**Out of scope**：标签栏、Agent、CDP。

**Depends on**：无。

---

### A2. CEF 消息泵：external pump + 调度唤醒

**Context**  
CEF 与 winit 共用一个主线程；消息泵做错会卡顿或 busy-loop。

**Scope**
- [ ] `Settings.external_message_pump = 1`，不使用 `run_message_loop()`。
- [ ] 实现 `BrowserProcessHandler::on_schedule_message_pump_work(delay_ms)`，通过 `EventLoopProxy` 唤醒 winit。
- [ ] `delay_ms <= 0`：立即泵，最多 8–10 次或 4ms，然后让出。
- [ ] `delay_ms > 0`：`ControlFlow::WaitUntil(now + delay)`。
- [ ] 输入事件优先于 CEF 工作；单次 CEF 时间片 ≤ 4ms。
- [ ] 加入空闲 CPU / 输入延迟监控。

**Acceptance**
- 空闲 60s，CPU < 5%（三端各测）。
- 连续点击/输入无“半天没反应”；输入延迟 P95 < 50ms。
- 不出现 100% CPU 空转；不出现 CEF 任务长期饥饿。

**Out of scope**：多标签、CDP。

**Depends on**：A1。

---

### A3. macOS NSView 嵌入 spike

**Context**  
macOS 上 CEF 需要 NSView，winit 也管理 NSApplication/NSView；直接塞 contentView 容易出焦点/IME/全屏问题。

**Scope**
- [ ] winit 顶层窗口 + 自建 container `NSView`，CEF `set_as_child` 指向 container。
- [ ] 验证 IME（中文输入法）、焦点切换、全屏、Retina/scale_factor、窗口 resize。
- [ ] 验证 CEF 与 winit 的 app delegate 不冲突。
- [ ] 记录可用/不可用的嵌入方式，形成代码注释。

**Acceptance**
- 中文输入法可正常输入、候选框位置正确。
- 全屏/退出全屏不黑屏、不丢焦点。
- Retina 下内容不模糊，bounds 与窗口一致。
- resize 时无闪烁/错位。

**Out of scope**：多标签、chrome UI。

**Depends on**：A1。

---

### A4. 内容区 child browser + DPI/缩放

**Context**  
先把“能控”打通：一个内容 browser 正确嵌入原生窗口，不急着做 chrome UI。

**Scope**
- [ ] 从 winit 取 raw handle（HWND / NSView* / X11 Window）。
- [ ] `WindowInfo::set_as_child(parent, bounds)` 创建内容 browser。
- [ ] 窗口 resize/DPI 变化时同步 bounds。
- [ ] 处理 `was_hidden` / 焦点 / 光标。
- [ ] 记录 CEF `Rect` 与平台坐标的换算。

**Acceptance**
- 三端内容区位置正确，缩放/最大化后仍正确。
- macOS Retina、Windows 125%/150% DPI 下不模糊/不偏移。
- 输入、滚动、选择文本正常。

**Out of scope**：chrome UI、标签切换。

**Depends on**：A1、A2。

---

### A5. 双 browser 布局 + 标签切换 + IME

**Context**  
浏览器需要顶部 chrome + 内容区；两者都是 CEF browser 时的布局/焦点/IME 是 Phase 0 的关键体验验证。

**Scope**
- [ ] chrome browser（本地 `mankong://ui` 占位页）+ 内容 browser。
- [ ] 顶部固定高度、内容区 bounds 动态计算。
- [ ] 两个内容 browser 的显示/隐藏与 `was_hidden`。
- [ ] 切换标签后的焦点归属、IME 目标、滚动状态。
- [ ] 浮层限制在 chrome 区域内的原型。

**Acceptance**
- 两标签切换 100 次无错位/黑屏/焦点丢失。
- 在地址栏输入中文正常；切到内容页输入中文正常。
- chrome 区域浮层不被内容 browser 盖住。

**Out of scope**：完整标签栏 UI、拖拽排序。

**Depends on**：A3、A4。

---

## Gate B：沙箱、打包、CI

### B1. Windows DLL + bootstrap 沙箱

**Context**  
Windows 沙箱是浏览器发布的硬门槛；必须验证“真的生效”，不是“能启动”。

**Scope**
- [ ] `sandbox` feature 构建 DLL + `bootstrap.exe`/`bootstrapc.exe`。
- [ ] 实现 `RunWinMain`，在 bootstrap 下启动 winit + CEF。
- [ ] `no_sandbox=false`，发布构建禁止 `--no-sandbox`。
- [ ] 用进程/句柄/令牌检查确认 renderer 受限。
- [ ] 记录签名与安装器要求。

**Acceptance**
- bootstrap 启动应用，页面正常加载。
- renderer 进程处于沙箱约束下（给出检查命令/截图/日志证据）。
- 关闭沙箱时构建失败或明确阻止发布。

**Out of scope**：自动更新。

**Depends on**：A1。

---

### B2. macOS bundle：helper、hardened runtime、公证

**Context**  
macOS 上 CEF 需要 5 个 helper app 和 JIT entitlements；打包不对就无法分发。

**Scope**
- [ ] `bundle-cef-app` 生成 `.app` + 5 helper + framework。
- [ ] hardened runtime + `allow-jit` / `allow-unsigned-executable-memory` / `disable-library-validation`。
- [ ] 代码签名 + 公证冒烟（可用开发证书先跑通流程）。
- [ ] universal（x64/arm64）方案评估。
- [ ] 记录 bundle 体积。

**Acceptance**
- `.app` 双击可启动，helper 正常拉起。
- `codesign --verify --deep --strict` 通过。
- 公证流程在 CI/本地可重复。

**Out of scope**：Mac App Store。

**Depends on**：A1、A3。

---

### B3. Linux 打包 + 沙箱矩阵

**Context**  
Linux 的 CEF 沙箱依赖 user namespaces 或 setuid helper；AppImage 有天然限制。

**Scope**
- [ ] AppImage + deb + rpm 三种产物。
- [ ] deb/rpm 安装 `chrome-sandbox`（4755）或验证 user namespaces。
- [ ] AppImage 在受限发行版上的降级/提示策略。
- [ ] X11 与 Wayland（XWayland）支持矩阵。
- [ ] CI 用 Xvfb 跑窗口化冒烟。

**Acceptance**
- Ubuntu 22.04/24.04 上 deb 可安装运行，沙箱生效。
- AppImage 可运行；无沙箱时明确提示，不静默降级。
- Wayland 下行为有明确结论（支持/不支持/走 XWayland）。

**Out of scope**：Flatpak/Snap。

**Depends on**：A1、A4。

---

### B4. CEF 版本/哈希锁定 + CI 缓存

**Context**  
CEF 升级会改变 CDP 行为；必须可复现。

**Scope**
- [ ] `Cargo.toml` 锁定 `cef` 版本，提交 `Cargo.lock`。
- [ ] 记录 CEF 分发 SHA-256（`cef.lock` 或 manifest）。
- [ ] CI 缓存 `CEF_PATH`，校验哈希。
- [ ] 三端构建矩阵 + 冒烟（启动、打开页面、CDP 截图）。
- [ ] 升级 CEF 的单独 PR 流程。

**Acceptance**
- 干净机器按文档一条命令构建成功。
- 哈希不匹配时构建明确失败。
- CI 三端冒烟全绿；缓存命中后构建时间可接受。

**Out of scope**：增量更新。

**Depends on**：A1、B1、B2、B3。

---

## Gate C：CDP、观测、动作、会话

### C1. `CdpSession`：observer + 请求关联 + 超时

**Context**  
Agent 的所有页面能力都走 CDP；先把底层封装稳定。

**Scope**
- [ ] `wrap_dev_tools_message_observer!` 实现 observer。
- [ ] raw `send_dev_tools_message` 收口到 `cdp_raw.rs`，写 `// SAFETY:`。
- [ ] `AtomicU64` 请求 id + pending map + oneshot。
- [ ] 超时、取消、session 关闭时的错误清理。
- [ ] 事件广播；慢消费者可丢弃可合并事件。
- [ ] 启用 `Page`/`Runtime`/`DOM`/`Accessibility`/`Network`/`Log`。

**Acceptance**
- `Page.enable` 成功；`Runtime.evaluate("1+1")` 返回 2。
- 并发 20 个请求不串号；超时后 pending 清空。
- 关闭标签后无回调 panic/泄漏。

**Out of scope**：观测压缩、动作语义。

**Depends on**：A4。

---

### C2. 结构化观测 v0

**Context**  
Agent 需要“用户看到什么”，而不是整页 HTML。

**Scope**
- [ ] 注入 `page.hello` / `page.observe`。
- [ ] `Accessibility.getFullAXTree` + `DOMSnapshot.captureSnapshot` + 可见文本。
- [ ] 元素 ref + epoch；裁剪隐藏/重复节点。
- [ ] 预算：元素 ≤ 400、文本 ≤ 20k。
- [ ] 输出 JSON schema，落盘样例。

**Acceptance**
- 对 5 类页面（表单/列表/文章/SPA/iframe）输出稳定结构。
- 同一页面连续观测的 ref 可复用；导航后 epoch 失效。
- 观测 P95 < 150ms（本机基线）。

**Out of scope**：动作、视觉理解。

**Depends on**：C1。

---

### C3. 动作 + 核验 v0

**Context**  
动作要像用户，且动作后要有机械核验。

**Scope**
- [ ] `scrollIntoView` + `Input.dispatchMouseEvent` 点击。
- [ ] `Input.insertText` / `Input.dispatchKeyEvent` 输入。
- [ ] `DOM.setFileInputFiles` 上传。
- [ ] 动作前 observe → 动作 → wait stable → 动作后 observe。
- [ ] 返回 `verified / unchanged / diverged` + 差异摘要。

**Acceptance**
- 在本地 fixture 上完成“登录表单 → 提交 → 成功页”闭环。
- 误点/失效 ref 返回明确冲突，不静默成功。
- 核验结果与截图/DOM 差异一致。

**Out of scope**：复杂拖拽、Canvas 点击。

**Depends on**：C2。

---

### C4. Profile 隔离 + Cookie 导入/导出

**Context**  
浏览器必须支持多账号/隐私窗口/任务容器。

**Scope**
- [ ] 每个 profile 一个 `CefRequestContext`。
- [ ] 持久 profile 单写者；临时容器；隐私窗口。
- [ ] Cookie 导入/导出走 CDP，显式操作、审计。
- [ ] 借用外部 Chrome 的安全边界（禁 L3 动作）。
- [ ] 验证 localStorage/IndexedDB/cache 隔离。

**Acceptance**
- 两个 profile 登录同一站点，互不影响。
- 隐私窗口关闭后 cookie 清空。
- 借用模式不能自动执行支付/发送/删除。

**Out of scope**：跨设备同步。

**Depends on**：C1、A4。

---

### C5. 下载：CDP + 来源标记 + 隔离目录

**Context**  
Agent 和用户触发的下载策略不同；危险文件不能直接落 Downloads。

**Scope**
- [ ] `Browser.setDownloadBehavior` + `downloadWillBegin/Progress`。
- [ ] 记录 `source = agent | user`。
- [ ] Agent 下载过策略/审批。
- [ ] 危险类型进隔离目录，二次确认。
- [ ] 完成校验：大小 + SHA-256 + 类型嗅探。

**Acceptance**
- 用户点击下载正常落盘；Agent 下载有审计记录。
- .exe/.sh 默认进隔离目录，未确认不移动。
- 中断/取消不留半文件（或明确标记）。

**Out of scope**：HLS/视频下载。

**Depends on**：C1。

---

### C6. 兼容冒烟：PDF/视频/iframe/Shadow DOM/扩展

**Context**  
CEF 不是完整 Chrome；必须知道 v1 的边界。

**Scope**
- [ ] PDF 打开/下载/打印。
- [ ] YouTube/Bilibili 视频播放（含全屏）。
- [ ] iframe（同源/跨源）、Shadow DOM 表单。
- [ ] SPA 路由、无限滚动。
- [ ] 扩展加载（若可用）与明确不可用清单。

**Acceptance**
- 每项有“可用/降级/不支持”的明确结论。
- 不支持项有产品兜底（PDF.js/系统播放器/提示）。
- 结果写进 ADR。

**Out of scope**：DRM/Widevine 正式支持。

**Depends on**：A5、C3。

---

### C7. 性能基线 + 崩溃恢复

**Context**  
CEF 内存/启动成本高；崩溃策略影响 Agent 正确性。

**Scope**
- [ ] 冷启动、标签切换、观测 P95、内存基线。
- [ ] 后台标签节流/丢弃策略。
- [ ] renderer 崩溃：提示 + 重载，Agent 暂停。
- [ ] 不自动重放副作用动作。
- [ ] crashpad/minidump 冒烟。

**Acceptance**
- 三端有可比较的性能表。
- 崩溃后用户明确知道发生了什么；Agent 不继续瞎跑。
- 无崩溃循环/静默失败。

**Out of scope**：自动更新、遥测上传。

**Depends on**：A5、C3。

---

### C8. ADR + Phase 0 退出评审

**Context**  
把 spike 结论固化，避免后面重复踩坑。

**Scope**
- [ ] ADR：消息泵、macOS 嵌入、Linux Wayland、Windows 沙箱、CDP 封装。
- [ ] 记录未解风险与绕过方案。
- [ ] Gate A/B/C 验收证据（日志/截图/CI 链接）。
- [ ] 决定是否进入 Phase 1，或需要补 spike。

**Acceptance**
- 新人读 ADR 能复现环境与结论。
- 所有“假通过”项被明确标注。
- Phase 1 范围/排期据此更新。

**Out of scope**：Phase 1 实现。

**Depends on**：A1–A5、B1–B4、C1–C7。

---

## 建议的 GitHub Issue 模板

```md
## Context
<!-- 为什么做；对应 CEF-PLAN 的哪一节 -->

## Scope
- [ ] ...
- [ ] ...

## Acceptance
- [ ] ...
- [ ] ...

## Out of scope
- ...

## Depends on
- #...

## Evidence
<!-- 日志、截图、CI 链接、性能数据 -->
```

## 建议标签

`phase0` `gate:A` `gate:B` `gate:C` `area:cef` `area:winit` `area:cdp` `area:security` `area:packaging` `risk:high`
