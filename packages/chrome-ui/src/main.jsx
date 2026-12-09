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
  const { connected, send, state } = useBridge();

  const tabs = state?.tabs?.length ? state.tabs : FALLBACK_TABS;
  const active = state?.active ?? activeLocal;
  const agent = state?.agent ?? agentLocal;

  useEffect(() => {
    if (!editing && state) {
      setUrl(displayUrl(state.url));
    }
  }, [editing, state]);

  const selectTab = (index) => {
    setActiveLocal(index);
    send({ type: "tab.select", index });
  };

  const navigate = () => {
    const value = url.trim();
    if (value) send({ type: "navigate", url: value });
  };

  return (
    <div className="chrome">
      <div className="tabs">
        <div className="tabs-left">
          {tabs.map((tab, index) => (
            <button
              key={tab.index ?? index}
              className={`tab ${active === (tab.index ?? index) ? "active" : ""}`}
              onClick={() => selectTab(tab.index ?? index)}
              title={tab.url || tab.title}
            >
              <span className={`dot ${tab.loading ? "loading" : ""}`} />
              {tab.title || `Tab ${index + 1}`}
            </button>
          ))}
          <button className="tab ghost" title="New tab">
            +
          </button>
        </div>
        <div className={`status ${connected ? "on" : "off"}`}>
          {connected ? "bridge" : "offline"}
        </div>
      </div>

      <div className="toolbar">
        <button
          className="icon"
          title="Back"
          onClick={() => send({ type: "command", name: "back" })}
        >
          ‹
        </button>
        <button
          className="icon"
          title="Forward"
          onClick={() => send({ type: "command", name: "forward" })}
        >
          ›
        </button>
        <button
          className="icon"
          title="Reload"
          onClick={() => send({ type: "command", name: "reload" })}
        >
          ⟳
        </button>
        <input
          className="address"
          value={url}
          spellCheck={false}
          onChange={(event) => setUrl(event.target.value)}
          onFocus={() => setEditing(true)}
          onBlur={() => setEditing(false)}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              setEditing(false);
              navigate();
            }
          }}
          placeholder="Search or enter URL"
        />
        <button
          className={`agent ${agent ? "active" : ""}`}
          onClick={() => {
            const next = !agent;
            setAgentLocal(next);
            send({ type: "agent.toggle", open: next });
          }}
        >
          Agent
        </button>
      </div>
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
