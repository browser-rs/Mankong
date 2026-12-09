import React, { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";

const TABS = ["Example", "Tab B"];
const token = new URLSearchParams(window.location.search).get("token") ?? "";

function useBridge() {
  const socket = useRef(null);
  const [connected, setConnected] = useState(false);

  useEffect(() => {
    let closed = false;
    let retry;

    const connect = () => {
      if (closed) return;
      const ws = new WebSocket(
        `ws://${window.location.host}/ws?token=${encodeURIComponent(token)}`,
      );
      socket.current = ws;
      ws.onopen = () => setConnected(true);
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

  return { connected, send };
}

function Chrome() {
  const [active, setActive] = useState(0);
  const [url, setUrl] = useState("https://example.com/");
  const [agent, setAgent] = useState(false);
  const { connected, send } = useBridge();

  const selectTab = (index) => {
    setActive(index);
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
          {TABS.map((label, index) => (
            <button
              key={label}
              className={`tab ${active === index ? "active" : ""}`}
              onClick={() => selectTab(index)}
            >
              <span className="dot" />
              {label}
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
        <button className="icon" title="Back" onClick={() => send({ type: "command", name: "back" })}>
          ‹
        </button>
        <button className="icon" title="Forward" onClick={() => send({ type: "command", name: "forward" })}>
          ›
        </button>
        <button className="icon" title="Reload" onClick={() => send({ type: "command", name: "reload" })}>
          ⟳
        </button>
        <input
          className="address"
          value={url}
          spellCheck={false}
          onChange={(event) => setUrl(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") navigate();
          }}
          placeholder="Search or enter URL"
        />
        <button
          className={`agent ${agent ? "active" : ""}`}
          onClick={() => {
            const next = !agent;
            setAgent(next);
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
