import React, { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";

const FALLBACK_TABS = [
  { index: 0, title: "Example", url: "https://example.com/" },
  { index: 1, title: "Tab B", url: "" },
];

function displayUrl(url) {
  if (!url || url.startsWith("data:")) return "";
  return url;
}

function useBridge() {
  const socket = useRef(null);
  const [connected, setConnected] = useState(false);
  const [state, setState] = useState(null);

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
          if (message.type === "state") setState(message);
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

  return { connected, send, state };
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

createRoot(document.getElementById("root")).render(<Chrome />);
