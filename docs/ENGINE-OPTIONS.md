# 引擎与 Agent 技术栈评审（2026-12-09）

> **2026-12-09 后续更新**：Tauri **3.0 alpha** 已官方支持 CEF（`tauri-runtime-cef`），因此「Tauri + CEF」在 3.x 成立；本文第 1 节针对的是 **Tauri 2**。
> 用户最终选择 **B：raw `cef-rs` + `winit` 自写壳**，A（Tauri 3 + CEF）已否决。最终方案见 [`CEF-PLAN.md`](./CEF-PLAN.md)；本文保留为选型背景与对照。

> 背景：你拿到的建议是「Tauri 2 + Chromium（CEF / Playwright CDP / 嵌入）+ browser-use 或 Stagehand + 本地/云混合」。
> 大方向（Chromium、跨平台壳、Agent 执行层、混合执行）是对的，但**具体组合存在层级错配**。本文给出可落地的替代方案与决策树。

---

## 1. 先否决一个不成立的组合

### 「Tauri 2 + CEF」不可行

- Tauri 2 的 webview 由 `wry` 提供，底层是**系统引擎**：
  - macOS → WKWebView（WebKit）
  - Windows → WebView2（Chromium/Edge）
  - Linux → WebKitGTK（WebKit）
- Tauri **没有 CEF 后端**，也不能把 CEF 作为某个 webview 的渲染器替换进去。硬做只能：
  - 用原生子窗口叠一个 CEF 窗口，再和 Tauri 窗口做层级/焦点/缩放同步——这已经等于自己写壳，Tauri 只剩窗口管理；
  - 或者用 CEF 离屏渲染（OSR）把像素送进 Tauri——输入、滚动、IME、视频、无障碍全部要自己接，成本高于直接用 CEF 写壳。
- 结论：**要 Chromium 就选 Electron / CEF / Chromium fork；要 Tauri 就接受系统 WebView。**

### 「Playwright CDP 控制页面」不等于「页面在你的标签里」

- Playwright / CDP 控制的是**独立 Chromium 进程**；它能自动化，但不会把页面渲染进你的产品标签页。
- 对嵌入式浏览器，正确做法是**直接对自有 webContents 挂 CDP**：
  - Electron：`webContents.debugger.attach('1.3')` → `sendCommand('Page.captureScreenshot', …)`、`Accessibility.getFullAXTree` 等。
  - CEF：`CefBrowserHost::SendDevToolsMessage(...)`。
- Playwright 适合**评测、外部浏览器借用、原型**，不适合作为产品内嵌浏览器的运行时。

### 「browser-use / Stagehand」是自动化框架，不是产品运行时

| 项目 | 定位 | 适合 | 不适合 |
|---|---|---|---|
| browser-use | Python + Playwright 的 Agent 框架 | 原型、脚本、研究 | 产品内嵌、审批/多标签/会话隔离、桌面打包 |
| Stagehand | TS + Playwright 的 act/extract/observe 原语 | Web 自动化 DX、原型 | 作为浏览器产品内核；仍依赖外部浏览器实例 |
| Playwright MCP | 把浏览器能力暴露给外部 Agent | Claude Code/Cursor 接入 | 产品自有标签页的运行时 |

它们值得**借鉴设计**（尤其是 observe/act/extract 的分层），但产品核心应是自己的一层薄循环 + 自己的 Page Protocol。否则你会被 Python sidecar、Playwright 版本、浏览器实例生命周期绑死。

---

## 2. 四条真正可行的路线

| 路线 | 引擎 | 跨平台一致性 | 自有标签页 CDP | 扩展/DevTools | 包体 | 开发成本 | 适合 |
|---|---|---|---|---|---|---|---|
| **Electron** | Chromium | 高 | ✅ `webContents.debugger` | 部分扩展、完整 DevTools | 150–250MB | 低–中 | **小团队最快做出真浏览器** |
| **CEF + Rust 壳** | Chromium | 高 | ✅ `SendDevToolsMessage` | 扩展有限、PDF/Widevine 需补 | 150MB+ | 高 | Rust 原生、可控性优先 |
| **Tauri 2 / WRY** | 系统 WebView | 中 | ❌（Windows 除外） | 弱 | 20–40MB | 低 | 原型、macOS 优先、轻量工具 |
| **Chromium fork** | Chromium | 高 | ✅ | 完整 | 300MB+ | 极高 | 有 15+ 工程师的浏览器公司 |

补充：

- **Tauri 的 Windows 端是 WebView2（Chromium）**，可以通过 `CallDevToolsProtocolMethodAsync` 用 CDP；macOS/Linux 没有 CDP，只能注入 JS + 自定义代理做网络观测。三端能力不对称。
- **CEF 不是“完整 Chrome”**：内置 PDF 查看器、Widevine、Chrome 扩展商店、部分 Web API 需要额外组件或不存在。做“日常浏览器”要逐项验证。
- **Chromium fork** 是长期终局，不是起步方案；维护合并、构建、签名、发版会吃掉大部分人力。

---

## 3. 推荐方案：Chromium 壳 + Rust 智能核心

> 适用：3–8 人团队，6–9 个月要出可用版本，产品是「日常浏览器 + Agent」，且希望保留 Rust 资产。

### 3.1 分层

```
┌──────────────────────────────────────────────────────────────┐
│ Electron 壳（薄）                                             │
│  ├─ BaseWindow + 每标签一个 WebContentsView                   │
│  ├─ session 分区：persist:default / persist:work / temp       │
│  ├─ 权限、下载、代理、更新、崩溃恢复                          │
│  └─ Chrome UI（React）：标签/地址栏/侧栏/审批/高亮            │
└───────────────┬──────────────────────────────────────────────┘
                │ CDP（webContents.debugger）+ 内部 JSON-RPC
┌───────────────▼──────────────────────────────────────────────┐
│ Rust 智能核心（sidecar 或 napi-rs）                           │
│  mk-agent   循环/规划/上下文/模型适配                         │
│  mk-page    Page Protocol：observe / act / wait / extract     │
│  mk-tools   工具注册表 + 审批前置                             │
│  mk-policy  风险分级/来源规则/注入防护/审计                   │
│  mk-store   SQLite：会话/记忆/技能/轨迹                       │
└───────────────┬──────────────────────────────────────────────┘
                │
┌───────────────▼──────────────────────────────────────────────┐
│ 页面：注入 agent bridge（Runtime.addBinding / evaluate）      │
│ 观测：AX tree + DOM snapshot + 可见文本 + 按需截图            │
└──────────────────────────────────────────────────────────────┘
```

### 3.2 为什么是 Electron + Rust，而不是纯 Electron / 纯 Rust

- **Chromium 保真**：登录态、复杂站点、扩展、DevTools、PDF、视频都直接用 Chromium 能力，不自己补。
- **CDP 原生**：每个标签的 `webContents.debugger` 就是 CDP 通道；观测、截图、网络、AX 树、请求拦截全部可用，不需要 Playwright。
- **Rust 核心可迁移**：Agent/工具/协议/策略不依赖 Electron；未来换 CEF 壳或做移动端，核心不动。
- **上线最快**：Electron 的打包、签名、更新、崩溃处理生态成熟；小团队不用先造浏览器基础设施。
- **代价**：包体/内存较大、Node 主进程需要严格安全加固。对 AI 浏览器来说，模型延迟通常大于壳开销，可接受。

### 3.3 Electron 安全基线（必须）

- 内容 view：`nodeIntegration: false`、`contextIsolation: true`、`sandbox: true`；远程页面绝不暴露 Node。
- 主进程只做窗口/标签/会话/权限；Agent 在 utility process 或 Rust sidecar，工具调用走白名单 IPC。
- 每个标签独立 `session` 分区；下载、权限、代理、证书错误统一走策略层。
- 禁用 `webSecurity: false`、`allowRunningInsecureContent`；`setPermissionRequestHandler` 默认拒绝。
- 外部链接、`window.open`、协议处理器全部拦截后走应用内策略。

---

## 4. 备选方案：CEF + Rust 壳

> 适用：Rust 原生是硬要求；能接受 3–6 个月基础设施投入；对包体/内存/可控性敏感。

- 壳：`winit`/`tao` + CEF 原生子窗口（或 OSR）；Chrome UI 可以是一个 CEF view，也可以是原生 UI。
- 核心：与 3.1 的 Rust 核心完全复用。
- CDP：`CefBrowserHost::SendDevToolsMessage`；页面注入同一套 Page Protocol。
- 必须提前验证：多进程 helper、沙箱、macOS 公证、Windows 签名、Linux 依赖、PDF、视频、扩展、IME、无障碍。
- 风险：CEF 的“浏览器完整度”低于 Electron，很多 Chrome 功能要自己补；构建链复杂，CI 时间长。

**不要用 Tauri 包 CEF**；如果选 CEF，就直接写壳，别在 Tauri 上叠床架屋。

---

## 5. 原型方案：Tauri 2 / WRY

> 适用：2–4 周验证 Agent 交互与工具协议；macOS 优先；不追求三端像素级一致。

- 每个标签一个系统 webview；注入 Page Protocol；Rust 后端直接持有 webview。
- 观测靠注入 JS；截图靠 `takeSnapshot`（macOS）/ `CapturePreviewAsync`（Windows）；网络日志靠本地代理（可选）。
- 优点：包体小、启动快、Rust 一体化、macOS 体验好。
- 缺点：Linux WebKitGTK 兼容性、无 CDP、扩展不可用、复杂站点差异。
- 定位：**验证器，不是终局**。验证完把 Page Protocol/工具/策略原样迁到 Electron 或 CEF。

---

## 6. Agent 框架怎么选

**不要直接把 browser-use / Stagehand 作为产品运行时。** 推荐：

```
自研薄循环（~2–3k 行）
  ├─ Provider 适配：OpenAI 兼容 / Anthropic / Ollama
  ├─ 工具 Schema：JSON Schema + 参数校验
  ├─ 上下文：任务/计划/记忆/技能/观测压缩
  ├─ 策略：审批、来源、注入防护、预算
  ├─ 核验：动作前后 diff、URL/title/网络
  └─ 轨迹：JSONL + 录放
```

可借鉴：

- Stagehand 的 `observe / act / extract` 三层抽象。
- browser-use 的“看—做—验”循环与失败重试。
- Playwright MCP 的工具命名与外部 Agent 接入方式。

不建议：

- 把 Python Agent 作为桌面产品主进程（打包、签名、权限、崩溃都更麻烦）。
- 让框架直接持有浏览器实例（你无法控制标签、会话、审批、接管）。
- 把整页 DOM 或纯截图坐标作为主要观测。

---

## 7. 观察层：AX + DOM + 文本 + 截图

你贴的原文在「观察方式」处截断了，如果写的是 **Accessibility tree**，方向是对的，但只靠 AX 不够：

| 信号 | 用途 | 注意 |
|---|---|---|
| Accessibility tree | 角色/名称/状态，接近“用户看到什么” | 不同站点质量差异大；需要 DOM 补全 |
| DOM snapshot + layout | 可交互元素、表单、ref、bbox | 裁剪隐藏/重复节点，控制预算 |
| 可见文本 | 语义理解、摘要、抽取 | 去导航/广告噪声，按 landmark 分段 |
| 截图 | 核验、视觉问题、人工接管 | 不作为主感知；按需、缩略 |
| 网络/控制台 | 判断加载失败、API 错误 | 通过 CDP 获取 |

核心机制：

- **元素 ref**：`@e12` 绑定观测代际；动作带 `expectedRef`，失效返回冲突让 Agent 重新观测。
- **观察一次，动作多次**：同一 DOM 代际复用；导航/显著变更才失效。
- **动作后核验**：before snapshot → act → wait stable（≤2s）→ after diff，返回 `verified / unchanged / diverged`。
- **预算**：元素 ≤ 400、文本 ≤ 20k 字符、默认不返回整页 HTML。

---

## 8. 本地/云混合执行

| 放在本地 | 放在云 |
|---|---|
| 浏览器、Cookie、登录态、密钥 | 前沿模型推理（可选） |
| 页面观测、工具执行、审批 | 长程规划、批量分析（可选） |
| 小模型（Ollama/端侧） | 跨设备同步（可选、端到端加密） |

原则：

- 默认不把 Cookie/密钥/完整页面发给云；只发**裁剪后的观测**，按站点策略脱敏。
- 模型只“提议”工具调用，真正执行在本机；云端永远拿不到浏览器控制权。
- 按站点/任务路由：敏感站点强制本地模型或纯本地工具；普通任务可用云模型。
- 所有外发内容可审计、可关闭、可预览。

---

## 9. 决策树

```
需要“真浏览器”体验（扩展/DevTools/复杂站点/三端一致）？
├─ 是 → 团队 ≤ 8 人、要快？
│        ├─ 是 → Electron + Chromium + Rust 核心   ★ 默认推荐
│        └─ 否 → CEF + Rust 壳（或 Chromium fork）
└─ 否 → 只是验证 Agent 交互 / macOS 轻量工具
         └─ Tauri 2 + WRY + 注入协议 + CDP 测试后端
```

一句话建议：

- **要成功率：Electron 壳 + Rust 智能核心。**
- **要 Rust 纯粹：CEF + Rust 壳，别用 Tauri 套 CEF。**
- **要快速验证：Tauri/WRY，但别把它当终局。**
- **browser-use / Stagehand：学思路、做原型，不做产品内核。**

---

## 10. 对 `docs/PLAN.md` 的修订

- 引擎默认从「WRY 优先」改为「**Chromium 壳优先；Electron 为默认，CEF 为备选，WRY 仅原型**」。
- `BrowserHost` 抽象保留，新增 `host-electron`（CDP over `webContents.debugger`）。
- Page Protocol、工具契约、策略层、存储、MCP/桥不变——这些与壳无关。
- Phase 0 增加一项：用 Electron 的 `WebContentsView + debugger` 跑通 observe/act/verify，作为引擎 Gate 的基线。
- 评测继续用 `host-cdp`（无头 Chromium），与产品壳解耦。
