# Mankong 规划：跨平台「浏览器 + Agent」一体化

> 状态：v0.1 草案（2026-12-09）
> 目标：在 macOS / Windows / Linux 上交付一个「Agent 原生」的浏览器，而不是「浏览器 + 聊天侧栏」。
> 参考资产：同仓外的 Desire（SwiftUI + WebKit，已验证 100+ 浏览器工具、审批、记忆、技能、MCP、自动化桥）。Mankong 复用其**协议与工具契约**，不搬 Swift UI。
>
> **2026-12-09 引擎决策**：已选定 **CEF + Rust，且采用 B 方案：raw `cef-rs` + `winit` 自写壳**。
> Tauri 3 + `tauri-runtime-cef`（A 方案）已否决：多标签/会话隔离/IME/下载最终都要下探 raw CEF，且 Windows 沙箱缺失。
> 完整设计见 [`CEF-PLAN.md`](./CEF-PLAN.md)。
> Phase 0 任务板见 [`PHASE0-BACKLOG.md`](./PHASE0-BACKLOG.md)，消息泵/CDP 细节见 [`CDP-WRAPPER.md`](./CDP-WRAPPER.md)。
> Electron / Tauri-WRY 仅作对照。

---

## 1. 目标与边界

### 1.1 产品定义

用户打开 Mankong 后，得到的是：

1. **一个可日常使用的浏览器**：标签、地址栏、历史、书签、下载、密码、代理、隐私模式。
2. **一个住在浏览器里的 Agent**：能看页面、点按钮、填表、跨标签工作、等待异步结果、在失败后换策略。
3. **一套可控的自治机制**：按站点/动作分级的审批、接管、审计、回放。
4. **一个对外接口**：MCP Server + 本地自动化桥，让 Claude Code / Cursor / 其他 Agent 也能驱动这个浏览器。

### 1.2 明确不做

- **不自研渲染引擎**。Chromium / WebKit 二选一或组合，渲染引擎不是护城河。
- **不做纯视觉路线**。整页截图 + 坐标点击成本高、稳定性差；以结构化观测为主，截图为辅。
- **不默认上云**。页面内容、Cookie、登录态默认留在本机；云只做可选的同步与模型调用。
- **不做「无人值守地绕过验证码/风控」**。遇到登录、验证码、支付确认，人类接管是一等公民。

### 1.3 自主等级（产品语言）

| 等级 | 行为 | 适用 |
|---|---|---|
| L1 建议 | 只读页面、给建议，不执行 | 默认新用户 |
| L2 逐步确认 | 每个副作用动作前确认 | 首次访问的站点 |
| L3 站点自动 | 站点级授权后自动执行常规动作，危险动作仍确认 | 高频可信站点 |
| L4 后台任务 | 定时/长任务，完成后通知，异常时请求接管 | 监控、报表、例行操作 |

---

## 2. 关键结论（推荐路线）

**一句话：Rust 做全部核心，Chromium 用 CEF 内嵌；壳层采用 raw `cef-rs` + `winit` 自写（B 方案），从第一天用 `host-cdp` 做评测。**

具体：

1. **raw `cef-rs` + `winit`**：自己管窗口、标签、布局、打包、签名。浏览器需要的能力（多标签、`CefRequestContext` 会话隔离、下载、扩展、IME、Windows 沙箱）全部直接可控。
2. **`BrowserHost` trait** 隔离引擎：`host-cef`（主）、`host-cdp`（无头/外部 Chromium，评测与借用模式）；`host-wry` / `host-electron` 仅作对照。
3. **Page Protocol**（注入 JS + CDP 原生桥）是核心资产：统一「观测 → 动作 → 核验」，与壳无关。
4. **Agent 运行时自研薄循环**，不引入重框架；模型层只做 OpenAI 兼容 + Anthropic 适配。
5. **复用 Desire 的工具契约、自动化桥端点、MCP 工具面、Rust 扩展 crate**，节省 3–6 个月。
6. **安全是一等需求**：页面内容视为不可信输入，CEF 进程沙箱必须开启，副作用分级审批，密钥不进模型上下文。

### 2.1 引擎决策矩阵

| 方案 | 跨平台一致性 | 自动化/调试能力 | 包体 | 开发成本 | 扩展生态 | 结论 |
|---|---|---|---|---|---|---|
| 系统 WebView（wry/Tauri） | 中 | 中（注入 JS，无统一 CDP） | 小（~20–40MB） | 低 | 弱 | **原型/轻量验证** |
| CEF（Chromium Embedded） | 高 | 强（CDP、网络、扩展） | 大（150MB+） | 高 | 强 | **已选定** |
| Electron + Rust sidecar | 高 | 强（CDP） | 大（200MB+） | 中 | 强 | 对照/备选 |
| Servo | 低 | 弱 | 中 | 极高 | 无 | 不作为通用浏览器 |

**Phase 0 决策门**：

- 唯一路线：**raw `cef-rs` + `winit`**。
- Phase 0 必须先验证：消息循环、原生窗口嵌入、多标签、`CefRequestContext` 会话隔离、Windows bootstrap 沙箱、三端打包。
- 若某项不可行，再评估替代方案；不要中途回到 Tauri。
- `host-cdp` 始终保留：Agent/工具/评测在壳完成前就能跑。

---

## 3. 总体架构

```
┌─────────────────────────────────────────────────────────────┐
│  apps/desktop (raw cef-rs + winit)                           │
│  ├─ Chrome UI (React + Vite)：标签栏/地址栏/面板/审批卡片     │
│  └─ 原生壳：窗口、托盘、快捷键、通知、更新、权限              │
└──────────────────────────┬──────────────────────────────────┘
                           │ CDP (DevTools protocol) + 事件
┌──────────────────────────▼──────────────────────────────────┐
│  mk-app：应用状态机（窗口/标签/会话/任务）                    │
│  mk-agent：Agent 循环、规划、上下文、模型适配                 │
│  mk-tools：工具注册表 + 内置工具                              │
│  mk-policy：审批、来源规则、注入防护、审计                    │
└───────┬──────────────────┬──────────────────┬───────────────┘
        │                  │                  │
┌───────▼────────┐ ┌───────▼────────┐ ┌───────▼──────────────┐
│ mk-page        │ │ mk-store       │ │ mk-bridge / mk-mcp   │
│ 注入脚本       │ │ SQLite/FTS     │ │ 本地 HTTP/SSE + MCP  │
│ 观测/动作/核验 │ │ 会话/记忆/技能 │ │ 外部 Agent 接入      │
└───────┬────────┘ └────────────────┘ └──────────────────────┘
        │
┌───────▼──────────────────────────────────────────────────────┐
│  mk-host：BrowserHost trait                                  │
│  ├─ host-cef：CEF（raw cef-rs + winit）                       │
│  ├─ host-cdp：headless / 外部 Chromium（评测、借用模式）      │
│  └─ host-wry / host-electron：仅作对照                       │
└──────────────────────────────────────────────────────────────┘
```

### 3.1 仓库结构

```
Mankong/
├─ apps/
│  ├─ desktop/                 # raw cef-rs + winit（唯一壳）
│  └─ cli/                     # mankong-cli：无头 Agent、评测、自动化
├─ crates/
│  ├─ mk-proto/                # 共享类型、JSON-RPC schema、协议版本
│  ├─ mk-app/                  # 窗口/标签/会话状态机、命令总线
│  ├─ mk-host/                 # BrowserHost trait + 事件
│  │  ├─ host-cef/
│  │  ├─ host-cdp/
│  │  ├─ host-electron/        # 对照
│  │  └─ host-wry/             # 对照
│  ├─ mk-page/                 # 注入脚本、Page Protocol、ref 管理、观测压缩
│  ├─ mk-agent/                # 循环、规划、上下文、模型适配
│  ├─ mk-tools/                # 工具注册表 + 内置工具
│  ├─ mk-policy/               # 审批、来源规则、注入防护、审计
│  ├─ mk-store/                # SQLite、FTS5、轨迹、记忆、技能
│  ├─ mk-secrets/              # OS Keychain（keyring）
│  ├─ mk-bridge/               # 本地 HTTP/SSE 自动化桥
│  ├─ mk-mcp/                  # MCP Server（stdio + Streamable HTTP）
│  ├─ mk-ext-fetch/            # 静态取页 + 正文抽取
│  ├─ mk-ext-extract/          # Office/表格取文
│  ├─ mk-ext-download/         # 分段下载引擎
│  ├─ mk-ext-proxy/            # 本地代理/限速/MITM（可选）
│  └─ mk-ext-run/              # 受控命令执行
├─ packages/
│  └─ chrome-ui/               # React + Vite + Tailwind
├─ docs/
└─ tests/
   ├─ evals/                   # 任务集 + 期望 + 评分
   └─ fixtures/                # 本地测试页面
```

### 3.2 `BrowserHost` 契约（草案）

```rust
#[async_trait]
pub trait BrowserHost: Send + Sync {
    async fn tabs(&self) -> Result<Vec<TabInfo>>;
    async fn open(&self, url: &str, opts: OpenOpts) -> Result<TabId>;
    async fn close(&self, tab: TabId) -> Result<()>;
    async fn activate(&self, tab: TabId) -> Result<()>;
    async fn navigate(&self, tab: TabId, url: &str) -> Result<NavResult>;
    async fn eval(&self, tab: TabId, script: &str) -> Result<serde_json::Value>;
    async fn screenshot(&self, tab: TabId, opts: ShotOpts) -> Result<Image>;
    async fn cookies(&self, tab: TabId) -> Result<Vec<Cookie>>;
    fn events(&self) -> broadcast::Receiver<HostEvent>;
}
```

约束：

- 所有引擎差异在 backend 内消化，工具层不感知引擎。
- `HostEvent` 至少包含：`Navigated`、`TitleChanged`、`DomSettled`、`DialogOpened`、`DownloadStarted/Completed`、`Crashed`。
- 能力探测：每个 backend 返回 `Capabilities`（是否有网络日志、扩展、CDP、PDF、代理），工具按能力降级并明确报错。

---

## 4. Page Protocol：真正的护城河

### 4.1 原则

- **结构化观测优先**：可见文本、可交互元素、表单、地标/标题、对话/表格、视口与滚动位置。
- **元素引用（ref）而不是坐标**：`@e12` 绑定到一次观测；动作携带 `expectedRef`，失效则返回冲突让 Agent 重新观测。
- **观察一次，动作多次**：同一 DOM 代际内复用观测；导航或显著变更才失效。
- **动作后机械核验**：`before snapshot → act → wait stable (≤2s) → after diff`，返回 `verified / unchanged / diverged`，不依赖模型自觉。
- **有预算**：元素上限（如 400）、文本上限（如 20k 字符）、默认裁剪隐藏/重复节点。

### 4.2 接口（注入 JS 侧）

| 方法 | 作用 |
|---|---|
| `page.hello` | 协议版本、能力、页面元信息 |
| `page.observe(opts)` | 返回结构化观测 + ref 表 + 观测代际 id |
| `page.act(ref, action, opts)` | click / type / fill / select / hover / scroll / press / upload |
| `page.wait(condition, timeout)` | 元素出现/消失、文本、URL、网络静默、DOM 静默 |
| `page.extract(schema)` | 按 JSON Schema 抽取列表/表格/字段 |
| `page.dialog(accept?, text?)` | 处理 alert/confirm/prompt |
| `page.highlight(refs)` | 给用户看 Agent 正在操作什么 |
| `page.scrollIntoView(ref)` | 滚动到元素 |

### 4.3 观测返回（示例，节选）

```json
{
  "epoch": 42,
  "url": "https://example.com/orders",
  "title": "Orders",
  "readyState": "complete",
  "viewport": { "w": 1280, "h": 800, "scrollY": 0 },
  "text": "Orders ... (压缩后的可见文本)",
  "elements": [
    { "ref": "@e12", "role": "button", "name": "Export CSV",
      "bbox": [980, 120, 96, 32], "enabled": true, "visible": true },
    { "ref": "@e13", "role": "textbox", "name": "Search",
      "value": "", "bbox": [40, 80, 240, 32] }
  ],
  "forms": [ { "ref": "@f1", "fields": ["@e13"], "submit": "@e14" } ],
  "alerts": [ { "kind": "cookie-banner", "dismiss": "@e03" } ]
}
```

### 4.4 为什么先做 CDP 后端

- 无头 Chromium + CDP 可以在没有桌面壳时跑通 90% 的 Agent/工具逻辑。
- 评测、回归、CI、录放（record/replay）都靠它。
- 外部 Chrome/Edge 可作为「借用登录态」模式，兼容性最好，也能兜底。

---

## 5. Agent 运行时

### 5.1 主循环

```
用户任务
  → 上下文组装（任务/计划/记忆/技能/当前观测）
  → 模型流式输出
  → 工具调用
    → 策略检查（审批/来源/风险）
    → 执行（mk-tools → mk-page / mk-host）
    → 核验 + 结构化结果
  → 继续 / 完成 / 请求接管 / 失败重规划
```

要求：

- **可中断、可恢复**：每步落盘检查点；应用重启后可继续。
- **步数与预算**：默认上限 + token/费用预算，超限明确停止并汇报。
- **失败分类**：选择器失效、页面未加载、权限被拒、验证码、网络错误、策略拒绝、模型错误；不同类走不同恢复策略。
- **计划可见**：`updatePlan` 工具渲染实时清单，用户可编辑。
- **不静默结束**：每回合必须有结果、阻塞原因或下一步。

### 5.2 工具面（v1 约 25–30 个）

- 观测：`observe`、`readText`、`readURL`（静态取页）、`extract`、`screenshot`、`getPageInfo`
- 导航：`navigate`、`back`、`forward`、`reload`、`waitFor`
- 交互：`click`、`type`、`fill`、`select`、`hover`、`scroll`、`pressKey`、`upload`
- 标签：`listTabs`、`newTab`、`switchTab`、`closeTab`
- 浏览器状态：`history`、`bookmarks`、`download`、`pdf`、`zoom`
- 逃生口：`executeJS`、`runCommand`、`readFile`/`writeFile`（全部高审批）
- Agent 自身：`updatePlan`、`askUser`、`remember`、`useSkill`、`saveSkill`
- 外部：`fetch`、`search`（可选）

工具契约直接沿用 Desire 的命名与参数风格，降低迁移与评测成本。

### 5.3 模型层

- OpenAI Chat Completions 兼容（OpenAI/DeepSeek/GLM/自建）+ Anthropic Messages。
- 统一流式事件：`text`、`reasoning`、`tool_call`、`usage`、`error`。
- 工具调用归一化、参数校验（JSON Schema）、失败重试、主备模型切换。
- 本地：Ollama / llama.cpp；可选 Apple Foundation Models。
- 成本核算：按模型单价、缓存命中、每回合/每日预算。

### 5.4 记忆、技能、任务、子 Agent

- **记忆**：按 profile 存储事实/偏好，带来源与时间；用户可编辑、可删除；FTS5 + 可选向量检索。
- **技能**：Markdown/JSON 步骤卡，Agent 可保存成功流程并复用。
- **定时任务**：持久化 cron/一次性任务，应用运行时执行，结果走通知。
- **子 Agent（Tab Crew）**：每个子任务独立标签/临时容器，协调者汇总；隔离级别显式标注。

---

## 6. 安全与权限（必须前置设计）

### 6.1 风险分级

| 级别 | 动作 | 默认策略 |
|---|---|---|
| L0 只读 | observe / screenshot / extract / history | 自动，记审计 |
| L1 导航 | navigate / 新标签 | 允许名单内自动；未知域名记录 |
| L2 输入 | click / type / submit / upload | 首次按站点确认，可会话内记住 |
| L3 后果 | 支付、发送、删除、授权、下载安装 | **每次确认**，展示将发生什么 |
| L4 系统 | executeJS / runCommand / 文件写 | 显式授权 + 沙箱 + 审计 |

### 6.2 提示注入与数据外泄

- 页面文本/HTML/工具输出统一标记为**不可信内容**，不进入系统指令区。
- 工具输出截断、去控制字符、结构化封装；禁止页面内容触发系统级动作。
- **密钥不进模型上下文**：登录由原生侧从 Keychain 取值，模型只触发 `fillCredentials(origin)`。
- **出站限制**：Agent 的 `fetch` 默认禁内网/环回/云元数据地址；浏览器导航按策略。
- L2/L3 动作可加一次快速模型审查（对照用户常设规则），命中则升级为确认卡。
- 全程审计：工具、参数哈希、前后截图、结果、审批人；支持回放。

### 6.3 接管与隔离

- **按标签接管锁**：用户操作某标签时，Agent 暂停该标签，其他标签不受影响。
- **会话隔离三档**：持久档案（单写者）/ 任务级临时容器 / 借用现有登录态。
- 登录、验证码、支付、beforeunload 一律可交还用户；交还期间记录去敏摘要给 Agent。

---

## 7. 跨平台工程

| 平台 | 默认引擎（CEF） | 关键工作 |
|---|---|---|
| macOS | Chromium（CEF） | 通用二进制、公证、hardened runtime/JIT entitlements、5 个 helper、Keychain |
| Windows | Chromium（CEF） | x64/arm64、DPI、MSIX/NSIS、**bootstrap 沙箱**、签名 |
| Linux | Chromium（CEF） | AppImage/deb/rpm、`chrome-sandbox`/user namespaces、GTK4、发行版矩阵 |
| 全平台 | CEF | helper 进程、崩溃处理、CEF 缓存、体积/更新 |

> 对照：Tauri-WRY 为系统 WebView，能力不一致；Electron 为 Chromium 但非 Rust 主进程。两者不作为当前路线。

其他：

- **CI 矩阵**：macOS arm64/x64、Windows x64/arm64、Ubuntu 22.04/24.04；`cargo nextest` + 前端构建 + 冒烟。
- **更新**：自建签名清单 + 增量/全量更新；CEF 体积大，先全量、后差分；灰度回滚。
- **崩溃与遥测**：本地日志 + 可选 crashpad/minidump；默认不上传页面内容。
- **性能预算**：冷启动 < 1.5s、标签切换 < 100ms、观测 P95 < 150ms、内存按标签计量。

---

## 8. 里程碑（假设 3–5 人：2–3 Rust + 1 前端 + 1 产品/QA）

> 单人开发请把每阶段乘 2 左右。CEF 路线的 Phase 0 会比 Electron 长。

### Phase 0：B 方案 Spike（4–5 周）

- `cef-rs` + `winit`：三端启动、打包、签名。
- 消息循环：external pump + `do_message_loop_work` + `OnScheduleMessagePumpWork`。
- 原生窗口 + chrome/内容双 child browser：布局、焦点、IME、缩放。
- `host-cef`：CDP 观测/动作/核验；`host-cdp`：10 个 fixture 任务。
- Profile/会话隔离、下载、PDF/视频/扩展冒烟；Windows bootstrap 沙箱。
- **Gate**：10 个任务成功率 ≥ 70%；多标签/IME 可接受；三端可运行；ADR 无阻断。

### Phase 1：浏览器 MVP（8–10 周）

- raw `cef-rs` + `winit` 壳 + Chrome UI：标签、地址栏、前进后退、历史、书签、下载、权限、profile。
- Agent 侧栏/浮窗：流式、工具轨迹、计划、审批卡、接管。
- SQLite + Keychain；20 个工具；模型适配 2 家 + Ollama。
- 三端内测（Windows 走 bootstrap 沙箱）。
- **Gate**：10 名内测用户日常浏览 + 完成 20 个真实任务。

### Phase 2：可信与深度（6–8 周）

- 观测 v2：可访问性树/ref/diff、观察缓存、动作核验。
- 审批策略、站点规则、注入防护、审计与回放。
- 记忆、技能、会话恢复、profile 隔离。
- MCP Server + 自动化桥 + CLI。
- **Gate**：注入红队用例通过；任务成功率 ≥ 85%；人工接管率可接受。

### Phase 3：生产化（8–12 周）

- 多窗口、标签丢弃/恢复、崩溃恢复、更新、崩溃上报。
- 扩展/PDF/DRM 按范围取舍；子 Agent、定时任务、通知、成本预算。
- 三端签名/公证/安装包、自动更新；v1.0 RC。
- **Gate**：v1.0 发布候选；安全审计通过。

### Phase 4：移动（可选）

- iOS WKWebView / Android WebView 或 GeckoView。
- 复用 `mk-agent` / `mk-tools` / `mk-page`，通过 UniFFI 暴露。
- 移动端以「任务 + 通知」为主，不做完整桌面式多标签。

---

## 9. 主要风险与对策

| 风险 | 影响 | 对策 |
|---|---|---|
| CEF 与 winit 消息循环 | 卡顿/空转/崩溃 | external pump + `OnScheduleMessagePumpWork`；Phase 0 先验 |
| macOS NSView / NSApplication 嵌入 | 无法启动或输入异常 | 最小 child browser 先行；必要时自管 NSWindow |
| Linux Wayland | 窗口化不可用 | X11 优先，Wayland 走 XWayland 或明确不支持 |
| 原生子窗口 z-order | 浮层被内容盖住 | chrome 浮层限制在顶部；全局菜单用顶层窗口 |
| Windows 沙箱链路 | **安全阻断** | DLL + bootstrap + 签名；发布构建禁止 `--no-sandbox` |
| 会话/profile 隔离 | 多账号/隐私 | 每 profile 一个 `CefRequestContext`；单写者 |
| CEF 功能缺口（扩展/PDF/DRM） | 浏览器完整度 | 明确 v1 边界；PDF.js/系统查看器兜底；DRM 单独评估 |
| 构建/签名/体积 | 交付困难 | 尽早打通三端 CI；CEF 缓存；全量更新先行 |
| CEF UI 线程阻塞 | 整个浏览器卡死 | 回调只投递 channel；禁止 await/emit；超时与看门狗 |
| 提示注入/外泄 | 安全事件 | 不可信内容隔离、分级审批、出站限制、密钥隔离、红队评测 |
| 上下文成本/延迟 | 体验差、费用高 | 结构化观测、压缩、代际缓存、增量 diff、prompt caching |
| 工具调用不稳 | 任务失败 | JSON Schema 校验、重试/换策略、失败分类、主备模型 |
| 合规/ToS | 法律风险 | 用户发起、尊重站点条款、不提供绕过风控的能力 |

---

## 10. 立即可做的下一步（两周清单）

1. 冻结 **Page Protocol v0** 与 25 个工具的 JSON Schema（直接对照 Desire 契约）。
2. 搭 `host-cdp` + `mankong-cli`，跑通 10 个本地 fixture 任务（不依赖 CEF，先验证 Agent 层）。
3. raw `cef-rs` + `winit` 最小壳：三端启动、一个内容 browser、CDP 截图/AX 树。
4. 消息循环 + 原生子窗口 + 双 browser（chrome/内容）布局，验证 IME/焦点/缩放。
5. Profile 隔离（`CefRequestContext`）+ 下载冒烟 + Windows bootstrap 沙箱，形成 ADR。
6. 建 CI（三端 CEF 缓存 + 构建 + 冒烟）、签名/更新骨架、评测目录。
7. 安全基线：审计表、审批状态机、不可信内容封装、密钥接口。

---

## 11. 可复用资产清单（来自 Desire）

- 工具命名与参数契约（`BrowserToolProvider` / MCP 工具面）。
- 自动化桥端点与 SSE 事件语义（`BRIDGE.md`）。
- MCP Server 工具面与外部 Agent 闭环（`MCP-SERVER.md`）。
- Rust 扩展模型：`Extension::spec()` + `call()` + 流式事件 + 看门狗。
- `fetch` / `document` / `download` / `proxy` / `run` 的跨平台逻辑（需去掉 macOS 专有部分）。
- Agent 自述、轨迹、能力缺口、评测导出等可观测设计。
- 审批分级、接管锁、隔离三档、动作后核验等产品经验。

> 结论：Mankong 不需要从零试错。把 Desire 已验证的**协议、工具、安控、评测**迁到 Rust 核心，把精力集中在跨平台引擎抽象与体验上。
