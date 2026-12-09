//! Structured page observation and user-like actions over CDP.
//!
//! The page-side script assigns `data-mk-ref` to visible interactive elements
//! and returns a compact observation. Actions use real CDP input events where
//! possible, then wait for the DOM to settle and diff the before/after state.

use std::time::Duration;

use mk_page::{Action, Observation, Verdict};
use mk_proto::{ElementRef, Rect};
use serde_json::{json, Value};

use crate::{CdpError, CdpSession};

const OBSERVE_JS: &str = r#"
(() => {
  const MAX = 400;
  const TEXT_LIMIT = 20000;
  const out = [];
  const selector = 'a,button,input,textarea,select,[role="button"],[role="link"],[role="textbox"],[role="checkbox"],[role="combobox"],[contenteditable="true"]';
  let index = 0;
  for (const el of document.querySelectorAll(selector)) {
    if (out.length >= MAX) break;
    const r = el.getBoundingClientRect();
    const style = getComputedStyle(el);
    const visible = r.width > 0 && r.height > 0
      && style.visibility !== 'hidden'
      && style.display !== 'none'
      && parseFloat(style.opacity || '1') > 0;
    if (!visible) continue;

    const ref = 'e' + (++index);
    el.setAttribute('data-mk-ref', ref);
    const rawName = el.getAttribute('aria-label')
      || el.innerText
      || el.getAttribute('placeholder')
      || (typeof el.value === 'string' ? el.value : '')
      || el.getAttribute('title')
      || '';
    const name = String(rawName).trim().replace(/\s+/g, ' ').slice(0, 200);

    out.push({
      ref,
      role: el.getAttribute('role') || el.tagName.toLowerCase(),
      name,
      tag: el.tagName.toLowerCase(),
      bbox: { x: r.x + scrollX, y: r.y + scrollY, width: r.width, height: r.height },
      enabled: !el.disabled,
      visible: true,
      value: ('value' in el) ? String(el.value) : null
    });
  }

  return {
    epoch: Number(window.__mankongEpoch || 1),
    url: location.href,
    title: document.title,
    ready_state: document.readyState,
    elements: out,
    text: (document.body ? document.body.innerText : '').slice(0, TEXT_LIMIT)
  };
})()
"#;

/// Read the current page into a compact structured observation.
pub async fn observe(session: &CdpSession) -> Result<Observation, CdpError> {
    let value = eval(session, OBSERVE_JS).await?;
    serde_json::from_value(value)
        .map_err(|error| CdpError::Page(format!("decode observation: {error}")))
}

/// Execute an action as a user would, then verify that the page changed.
pub async fn act(session: &CdpSession, action: Action) -> Result<Verdict, CdpError> {
    let before = observe(session).await?;

    if let Some(reference) = action_reference(&action) {
        if before.find(reference).is_none() {
            return Ok(Verdict::StaleRef {
                element: reference.clone(),
                epoch: before.epoch,
            });
        }
    }

    match &action {
        Action::Click { element } => click(session, element).await?,
        Action::Type { element, text } => type_text(session, element, text, false).await?,
        Action::Fill { element, text } => type_text(session, element, text, true).await?,
        Action::Select { element, value } => select(session, element, value).await?,
        Action::Hover { element } => hover(session, element).await?,
        Action::Scroll { dy } => scroll(session, *dy).await?,
        Action::PressKey { key } => press_key(session, key).await?,
    }

    wait_stable(session).await?;
    let after = observe(session).await?;
    Ok(verify(&before, &after))
}

fn action_reference(action: &Action) -> Option<&ElementRef> {
    match action {
        Action::Click { element }
        | Action::Type { element, .. }
        | Action::Fill { element, .. }
        | Action::Select { element, .. }
        | Action::Hover { element } => Some(element),
        Action::Scroll { .. } | Action::PressKey { .. } => None,
    }
}

async fn eval(session: &CdpSession, expression: &str) -> Result<Value, CdpError> {
    let response = session
        .send(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true,
                "userGesture": true,
            }),
        )
        .await?;

    if let Some(details) = response.get("exceptionDetails") {
        return Err(CdpError::Page(format!("JavaScript exception: {details}")));
    }

    Ok(response
        .get("result")
        .and_then(|result| result.get("value"))
        .cloned()
        .unwrap_or(Value::Null))
}

async fn click(session: &CdpSession, element: &ElementRef) -> Result<(), CdpError> {
    let rect = element_rect(session, element)
        .await?
        .ok_or_else(|| CdpError::Page("element is no longer present".to_string()))?;

    let x = rect.x + rect.width / 2.0;
    let y = rect.y + rect.height / 2.0;

    for event in [
        json!({ "type": "mouseMoved", "x": x, "y": y }),
        json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
        json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
    ] {
        session.send("Input.dispatchMouseEvent", event).await?;
    }

    Ok(())
}

async fn hover(session: &CdpSession, element: &ElementRef) -> Result<(), CdpError> {
    let rect = element_rect(session, element)
        .await?
        .ok_or_else(|| CdpError::Page("element is no longer present".to_string()))?;

    session
        .send(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseMoved",
                "x": rect.x + rect.width / 2.0,
                "y": rect.y + rect.height / 2.0,
            }),
        )
        .await?;
    Ok(())
}

async fn type_text(
    session: &CdpSession,
    element: &ElementRef,
    text: &str,
    clear: bool,
) -> Result<(), CdpError> {
    let reference = validate_ref(element)?;
    let clear_js = if clear { "el.value = '';" } else { "" };
    let expression = format!(
        r#"(() => {{
          const el = document.querySelector('[data-mk-ref="{reference}"]');
          if (!el) return false;
          el.scrollIntoView({{ block: 'center', inline: 'center' }});
          el.focus();
          {clear_js}
          if (typeof el.setSelectionRange === 'function') {{
            const end = el.value ? el.value.length : 0;
            el.setSelectionRange(end, end);
          }}
          return true;
        }})()"#
    );

    let value = eval(session, &expression).await?;
    if value != Value::Bool(true) {
        return Err(CdpError::Page("element is no longer present".to_string()));
    }

    session
        .send("Input.insertText", json!({ "text": text }))
        .await?;
    Ok(())
}

async fn select(session: &CdpSession, element: &ElementRef, value: &str) -> Result<(), CdpError> {
    let reference = validate_ref(element)?;
    let value = serde_json::to_string(value)
        .map_err(|error| CdpError::Page(format!("encode select value: {error}")))?;
    let expression = format!(
        r#"(() => {{
          const el = document.querySelector('[data-mk-ref="{reference}"]');
          if (!el) return false;
          el.value = {value};
          el.dispatchEvent(new Event('input', {{ bubbles: true }}));
          el.dispatchEvent(new Event('change', {{ bubbles: true }}));
          return true;
        }})()"#
    );

    let result = eval(session, &expression).await?;
    if result != Value::Bool(true) {
        return Err(CdpError::Page("element is no longer present".to_string()));
    }
    Ok(())
}

async fn scroll(session: &CdpSession, dy: i32) -> Result<(), CdpError> {
    let expression = format!("window.scrollBy(0, {dy}); true");
    let _ = eval(session, &expression).await?;
    Ok(())
}

async fn press_key(session: &CdpSession, key: &str) -> Result<(), CdpError> {
    let (code, key_code) = match key {
        "Enter" => ("Enter", 13),
        "Escape" => ("Escape", 27),
        "Tab" => ("Tab", 9),
        "Backspace" => ("Backspace", 8),
        "ArrowUp" => ("ArrowUp", 38),
        "ArrowDown" => ("ArrowDown", 40),
        "ArrowLeft" => ("ArrowLeft", 37),
        "ArrowRight" => ("ArrowRight", 39),
        other => {
            return Err(CdpError::Page(format!(
                "unsupported key: {other}; extend PressKey mapping"
            )))
        }
    };

    for event_type in ["keyDown", "keyUp"] {
        session
            .send(
                "Input.dispatchKeyEvent",
                json!({
                    "type": event_type,
                    "key": key,
                    "code": code,
                    "windowsVirtualKeyCode": key_code,
                }),
            )
            .await?;
    }
    Ok(())
}

async fn element_rect(
    session: &CdpSession,
    element: &ElementRef,
) -> Result<Option<Rect>, CdpError> {
    let reference = validate_ref(element)?;
    let expression = format!(
        r#"(async () => {{
          const el = document.querySelector('[data-mk-ref="{reference}"]');
          if (!el) return null;
          el.scrollIntoView({{ block: 'center', inline: 'center' }});
          await new Promise(resolve => requestAnimationFrame(() => resolve()));
          const r = el.getBoundingClientRect();
          const style = getComputedStyle(el);
          if (r.width <= 0 || r.height <= 0 || style.visibility === 'hidden' || style.display === 'none') {{
            return null;
          }}
          return {{ x: r.x, y: r.y, width: r.width, height: r.height }};
        }})()"#
    );

    let value = eval(session, &expression).await?;
    if value.is_null() {
        return Ok(None);
    }
    serde_json::from_value(value)
        .map(Some)
        .map_err(|error| CdpError::Page(format!("decode element rect: {error}")))
}

fn validate_ref(element: &ElementRef) -> Result<&str, CdpError> {
    let value = element.0.as_str();
    if value.is_empty() || !value.chars().all(|ch| ch.is_ascii_alphanumeric()) {
        return Err(CdpError::Page(format!("invalid element ref: {value}")));
    }
    Ok(value)
}

async fn wait_stable(session: &CdpSession) -> Result<(), CdpError> {
    let signature_js = r#"JSON.stringify({
      url: location.href,
      title: document.title,
      ready: document.readyState,
      text: document.body ? document.body.innerText.length : 0,
      nodes: document.querySelectorAll('*').length
    })"#;

    let mut previous = String::new();
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let value = eval(session, signature_js).await?;
        let current = value.as_str().unwrap_or_default().to_string();
        if !previous.is_empty() && current == previous {
            return Ok(());
        }
        previous = current;
    }
    Ok(())
}

fn verify(before: &Observation, after: &Observation) -> Verdict {
    let mut changes = Vec::new();

    if before.url != after.url {
        changes.push("url".to_string());
    }
    if before.title != after.title {
        changes.push("title".to_string());
    }
    if before.elements.len() != after.elements.len() {
        changes.push("elements".to_string());
    }
    if before.text != after.text {
        changes.push("text".to_string());
    }

    if changes.is_empty() {
        Verdict::Unchanged
    } else {
        Verdict::Verified { changes }
    }
}
