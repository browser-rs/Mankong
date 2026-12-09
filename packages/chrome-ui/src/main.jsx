import React, { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";

const FALLBACK_TABS = [
  { index: 0, title: "Example", url: "https://example.com/" },
  { index: 1, title: "Tab B", url: "" },
];

const view = new URLSearchParams(window.location.search).get("view");
if (view === "agent") {
  document.documentElement.classList.add("agent-view");
}

function displayUrl(url) {
  if (!url || url.startsWith("data:")) return "";
  return url;
}

function normalizeUrl(value) {
  if (/^[a-z][a-z0-9+.-]*:/i.test(value)) return value;
  return `https://${value}`;
}

function hostOf(url) {
  if (!url) return "";
  try {
    const { protocol, hostname } = new URL(url);
    if (protocol === "data:" || protocol === "about:") return "";
    return hostname.replace(/^www\./, "");
  } catch {
    return "";
  }
}

const FAVICON_COLORS = [
  "#e06c75",
  "#e0a33a",
  "#57b06a",
  "#4a9fd8",
  "#7c8cff",
  "#c47ad8",
];

function faviconColor(text) {
  let hash = 0;
  for (const char of text) hash = (hash * 31 + char.charCodeAt(0)) >>> 0;
  return FAVICON_COLORS[hash % FAVICON_COLORS.length];
}

const ICONS = {
  back: <path d="M10 3.5 5.5 8 10 12.5M5.8 8h7" />,
  forward: <path d="M6 3.5 10.5 8 6 12.5M10.2 8h-7" />,
  reload: (
    <>
      <path d="M13 8a5 5 0 1 1-1.5-3.6" />
      <path d="M13 3.5V8H8.5" />
    </>
  ),
  lock: (
    <>
      <rect x="4" y="7.5" width="8" height="5.5" rx="1.4" />
      <path d="M6 7.5V6a2 2 0 0 1 4 0v1.5" />
    </>
  ),
  globe: (
    <>
      <circle cx="8" cy="8" r="5" />
      <path d="M3 8h10" />
      <ellipse cx="8" cy="8" rx="2.3" ry="5" />
    </>
  ),
  sparkle: (
    <>
      <path d="M7.2 2.8 8.3 5.7 11.2 6.8 8.3 7.9 7.2 10.8 6.1 7.9 3.2 6.8 6.1 5.7z" />
      <path d="M12 10.5l.5 1.3 1.3.5-1.3.5-.5 1.3-.5-1.3-1.3-.5 1.3-.5z" />
    </>
  ),
  plus: <path d="M8 3.5v9M3.5 8h9" />,
  close: <path d="M4.5 4.5l7 7M11.5 4.5l-7 7" />,
  page: (
    <>
      <path d="M4.5 2.8h4.4L12 5.9v7.3a1 1 0 0 1-1 1H4.5a1 1 0 0 1-1-1V3.8a1 1 0 0 1 1-1z" />
      <path d="M8.8 2.8v3.2H12" />
    </>
  ),
};

function Icon({ name, size = 16 }) {
  return (
    <svg
      className="icon-svg"
      viewBox="0 0 16 16"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {ICONS[name]}
    </svg>
  );
}

function TabIcon({ tab }) {
  if (tab.loading) return <span className="spinner" />;
  const host = hostOf(tab.url);
  if (!host) {
    return (
      <span className="favicon generic">
        <Icon name="page" size={10} />
      </span>
    );
  }
  return (
    <span className="favicon" style={{ background: faviconColor(host) }}>
      {host[0].toUpperCase()}
    </span>
  );
}

function mergeEvents(previous, incoming) {
  if (!Array.isArray(incoming) || incoming.length === 0) return previous;
  const bySeq = new Map();
  for (const item of previous) {
    if (Number.isInteger(item?.seq)) bySeq.set(item.seq, item);
  }
  for (const item of incoming) {
    if (Number.isInteger(item?.seq)) bySeq.set(item.seq, item);
  }
  return [...bySeq.values()]
    .sort((a, b) => a.seq - b.seq)
    .slice(-200);
}

function useBridge() {
  const socket = useRef(null);
  const [connected, setConnected] = useState(false);
  const [state, setState] = useState(null);
  const [events, setEvents] = useState([]);
  const [approvals, setApprovals] = useState([]);

  useEffect(() => {
    let closed = false;
    let retry;
    const token = new URLSearchParams(window.location.search).get("token") ?? "";

    const connect = () => {
      if (closed) return;
      const ws = new WebSocket(
        `ws://${window.location.host}/ws?token=${encodeURIComponent(token)}`,
      );
      socket.current = ws;
      ws.onopen = () => setConnected(true);
      ws.onmessage = (event) => {
        try {
          const message = JSON.parse(event.data);
          if (message.type === "state") {
            setState(message);
            if (Array.isArray(message.agent_events)) {
              setEvents((previous) =>
                mergeEvents(previous, message.agent_events),
              );
            }
          }
          if (message.type === "agent.event") {
            if (typeof message.seq === "number") {
              setEvents((previous) =>
                mergeEvents(previous, [
                  { seq: message.seq, event: message.event },
                ]),
              );
            } else {
              setEvents((previous) => [
                ...previous.slice(-199),
                { seq: null, event: message.event },
              ]);
            }
          }
          if (message.type === "approval.request") {
            setApprovals((previous) => [
              ...previous.filter((item) => item.id !== message.id),
              message,
            ]);
          }
          if (message.type === "approval.resolved") {
            setApprovals((previous) =>
              previous.filter((item) => item.id !== message.id),
            );
          }
        } catch {
          // Ignore malformed bridge messages.
        }
      };
      ws.onclose = () => {
        setConnected(false);
        retry = window.setTimeout(connect, 500);
      };
      ws.onerror = () => ws.close();
    };

    connect();
    return () => {
      closed = true;
      window.clearTimeout(retry);
      socket.current?.close();
    };
  }, []);

  const send = (message) => {
    const ws = socket.current;
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify(message));
    }
  };

  return { connected, send, state, events, approvals };
}

function Chrome() {
  const [activeLocal, setActiveLocal] = useState(0);
  const [url, setUrl] = useState("https://example.com/");
  const [editing, setEditing] = useState(false);
  const [agentLocal, setAgentLocal] = useState(false);
  const addressRef = useRef(null);
  const { connected, send, state } = useBridge();

  const tabs = state?.tabs?.length ? state.tabs : FALLBACK_TABS;
  const active = state?.active ?? activeLocal;
  const agent = state?.agent ?? agentLocal;
  const loading = tabs.some((tab) => tab.loading);
  const activeUrl = state?.url ?? tabs[activeLocal]?.url ?? "";
  const secure = String(activeUrl).startsWith("https://");
  const customChrome = state?.custom_chrome ?? false;

  useEffect(() => {
    if (!editing && state) {
      setUrl(displayUrl(state.url));
    }
  }, [editing, state]);

  // Chromium focuses the first input when the chrome view gains focus. Keep
  // the address bar idle on startup so the active tab URL is shown.
  useEffect(() => {
    const blurAddress = () => {
      const active = document.activeElement;
      if (active && active.tagName === "INPUT") active.blur();
    };
    const timers = [80, 700, 1400].map((ms) => window.setTimeout(blurAddress, ms));
    return () => timers.forEach((timer) => window.clearTimeout(timer));
  }, []);

  useEffect(() => {
    const onKeyDown = (event) => {
      const mod = event.metaKey || event.ctrlKey;
      if (!mod) return;
      const key = event.key.toLowerCase();
      if (key === "l") {
        event.preventDefault();
        addressRef.current?.focus();
        addressRef.current?.select();
      } else if (key === "r") {
        event.preventDefault();
        send({ type: "command", name: "reload" });
      } else if (key === "t") {
        event.preventDefault();
        send({ type: "tab.new" });
      } else if (key === "w") {
        event.preventDefault();
        send({ type: "tab.close", index: active });
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [active]);

  const selectTab = (index) => {
    setActiveLocal(index);
    send({ type: "tab.select", index });
  };

  const navigate = () => {
    const value = url.trim();
    if (value) send({ type: "navigate", url: normalizeUrl(value) });
  };

  const toggleAgent = () => {
    const next = !agent;
    setAgentLocal(next);
    send({ type: "agent.toggle", open: next });
  };

  return (
    <div className="chrome">
      <div className={`tabbar ${customChrome ? "custom" : ""}`}>
        {customChrome ? (
          <div className="window-controls">
            <button
              className="wc close"
              title="Close"
              aria-label="Close window"
              onClick={() => send({ type: "window.close" })}
            />
            <button
              className="wc minimize"
              title="Minimize"
              aria-label="Minimize window"
              onClick={() => send({ type: "window.minimize" })}
            />
            <button
              className="wc maximize"
              title="Zoom"
              aria-label="Maximize window"
              onClick={() => send({ type: "window.toggle_maximize" })}
            />
          </div>
        ) : null}
        <div className="tab-scroll" role="tablist" aria-label="Tabs">
          {tabs.map((tab, index) => {
            const tabIndex = tab.index ?? index;
            const selected = active === tabIndex;
            const title = tab.title || "New Tab";
            return (
              <div key={tabIndex} className={`tab ${selected ? "active" : ""}`}>
                <button
                  role="tab"
                  aria-selected={selected}
                  className="tab-main"
                  onClick={() => selectTab(tabIndex)}
                  title={tab.url || title}
                >
                  <TabIcon tab={tab} />
                  <span className="tab-title">{title}</span>
                </button>
                {tabs.length > 1 ? (
                  <button
                    className="tab-close"
                    aria-label={`Close ${title}`}
                    title="Close tab (⌘W)"
                    onClick={() => send({ type: "tab.close", index: tabIndex })}
                  >
                    <Icon name="close" size={10} />
                  </button>
                ) : null}
              </div>
            );
          })}
        </div>
        <button
          className="nav-icon new-tab"
          title="New tab (⌘T)"
          aria-label="New tab"
          onClick={() => send({ type: "tab.new" })}
        >
          <Icon name="plus" size={13} />
        </button>
        <span
          className={`bridge-dot ${connected ? "on" : ""}`}
          title={connected ? "UI bridge connected" : "UI bridge offline"}
        />
      </div>

      <div className="toolbar">
        <div className="nav-group">
          <button
            className="nav-icon"
            title="Back (⌘[)"
            aria-label="Back"
            onClick={() => send({ type: "command", name: "back" })}
          >
            <Icon name="back" size={14} />
          </button>
          <button
            className="nav-icon"
            title="Forward (⌘])"
            aria-label="Forward"
            onClick={() => send({ type: "command", name: "forward" })}
          >
            <Icon name="forward" size={14} />
          </button>
          <button
            className={`nav-icon ${loading ? "spinning" : ""}`}
            title="Reload (⌘R)"
            aria-label="Reload"
            onClick={() => send({ type: "command", name: "reload" })}
          >
            <Icon name="reload" size={14} />
          </button>
        </div>

        <div className={`omnibox ${secure ? "secure" : ""}`}>
          <span className="scheme">
            <Icon name={secure ? "lock" : "globe"} size={12} />
          </span>
          <input
            ref={addressRef}
            value={url}
            spellCheck={false}
            autoComplete="off"
            tabIndex={-1}
            onChange={(event) => setUrl(event.target.value)}
            onFocus={(event) => {
              setEditing(true);
              event.currentTarget.setSelectionRange(
                event.currentTarget.value.length,
                event.currentTarget.value.length,
              );
            }}
            onBlur={() => setEditing(false)}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.currentTarget.blur();
                setEditing(false);
                navigate();
              } else if (event.key === "Escape") {
                setUrl(displayUrl(state?.url));
                setEditing(false);
                event.currentTarget.blur();
              }
            }}
            placeholder="Search or enter URL"
            aria-label="Address"
          />
          {loading ? <span className="mini-spinner" /> : null}
        </div>

        <button
          className={`agent-btn ${agent ? "active" : ""}`}
          onClick={toggleAgent}
          title="Toggle Agent panel"
        >
          <Icon name="sparkle" size={13} />
          <span>Agent</span>
        </button>
      </div>

      {loading ? <div className="loading-bar" /> : null}
    </div>
  );
}

function summarize(value, limit = 320) {
  const text = typeof value === "string" ? value : JSON.stringify(value);
  if (!text) return "";
  return text.length > limit ? `${text.slice(0, limit)}…` : text;
}

function AgentEventView({ event }) {
  switch (event.kind) {
    case "user":
      return <div className="msg user">{event.text}</div>;
    case "assistant":
      return <div className="msg assistant">{event.text}</div>;
    case "tool_call":
      return (
        <div className="tool">
          <div className="tool-name">→ {event.tool}</div>
          <pre>{summarize(event.arguments)}</pre>
        </div>
      );
    case "tool_result":
      return (
        <div className={`tool ${event.ok ? "ok" : "bad"}`}>
          <div className="tool-name">
            {event.ok ? "✓" : "✕"} {event.tool}
          </div>
          <pre>{summarize(event.error || event.data)}</pre>
        </div>
      );
    case "finished":
      return <div className="msg finished">{event.summary}</div>;
    case "cancelled":
      return <div className="msg error">Stopped.</div>;
    case "error":
      return <div className="msg error">{event.message}</div>;
    default:
      return null;
  }
}

function AgentPanel() {
  const [task, setTask] = useState("");
  const { connected, send, state, events, approvals } = useBridge();
  const running = state?.agent_running ?? false;

  const submit = () => {
    const text = task.trim();
    if (!text || running) return;
    send({ type: "agent.ask", text });
    setTask("");
  };

  return (
    <div className="agent-panel">
      <div className="agent-header">
        <div>
          <strong>Mankong Agent</strong>
          <span className={`status ${connected ? "on" : "off"}`}>
            {running ? "working" : connected ? "ready" : "offline"}
          </span>
        </div>
        <button
          className="icon"
          title="Close"
          onClick={() => send({ type: "agent.toggle", open: false })}
        >
          ×
        </button>
      </div>

      <div className="agent-log">
        {events.length === 0 ? (
          <div className="empty">
            Ask the agent to do something in the current tab.
          </div>
        ) : null}
        {events.map((item, index) => (
          <AgentEventView
            event={item.event}
            key={item.seq ?? `event-${index}`}
          />
        ))}
        {approvals.map((approval) => (
          <div className="approval" key={approval.id}>
            <div className="approval-title">
              Allow <code>{approval.tool}</code>?
            </div>
            <pre>{summarize(approval.arguments, 400)}</pre>
            <div className="approval-actions">
              <button
                className="approve"
                onClick={() =>
                  send({
                    type: "approval.resolve",
                    id: approval.id,
                    allow: true,
                  })
                }
              >
                Allow
              </button>
              <button
                className="deny"
                onClick={() =>
                  send({
                    type: "approval.resolve",
                    id: approval.id,
                    allow: false,
                  })
                }
              >
                Deny
              </button>
            </div>
          </div>
        ))}
      </div>

      <div className="agent-input">
        <textarea
          value={task}
          onChange={(event) => setTask(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.shiftKey) {
              event.preventDefault();
              submit();
            }
          }}
          placeholder="Ask the agent…"
          rows={3}
        />
        <button
          className={running ? "stop" : ""}
          onClick={running ? () => send({ type: "agent.cancel" }) : submit}
          disabled={!running && !task.trim()}
        >
          {running ? "Stop" : "Send"}
        </button>
      </div>
    </div>
  );
}

createRoot(document.getElementById("root")).render(
  view === "agent" ? <AgentPanel /> : <Chrome />,
);
