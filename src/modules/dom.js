// Safe DOM helpers — zero innerHTML anywhere in MediaXray (same discipline as Forge).

export function clear(el) {
  while (el && el.firstChild) el.removeChild(el.firstChild);
}

export function h(tag, attrs = null, ...children) {
  const el = document.createElement(tag);
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      if (v === undefined || v === null || v === false) continue;
      if (k === "class") {
        el.className = v;
      } else if (k === "style" && typeof v === "object") {
        Object.assign(el.style, v);
      } else if (k.startsWith("on") && typeof v === "function") {
        el.addEventListener(k.slice(2).toLowerCase(), v);
      } else if (k === "value" && (tag === "input" || tag === "textarea" || tag === "select")) {
        el.value = String(v);
      } else if (k === "checked" && tag === "input") {
        el.checked = Boolean(v);
      } else if (k === "disabled" || k === "open" || k === "selected" || k === "controls" || k === "muted" || k === "loop") {
        el[k] = Boolean(v);
      } else {
        el.setAttribute(k, v === true ? "" : String(v));
      }
    }
  }
  appendChildren(el, children);
  return el;
}

function appendChildren(parent, list) {
  for (const child of list) {
    if (child === null || child === undefined || child === false) continue;
    if (Array.isArray(child)) {
      appendChildren(parent, child);
    } else if (child instanceof Node) {
      parent.appendChild(child);
    } else {
      parent.appendChild(document.createTextNode(String(child)));
    }
  }
}

export async function copyToClipboard(text) {
  const str = String(text ?? "");
  if (navigator.clipboard && navigator.clipboard.writeText) {
    try {
      await navigator.clipboard.writeText(str);
      return true;
    } catch {
      // fall through
    }
  }
  const ta = document.createElement("textarea");
  ta.value = str;
  ta.style.position = "fixed";
  ta.style.opacity = "0";
  document.body.appendChild(ta);
  ta.select();
  let ok = false;
  try {
    ok = document.execCommand("copy");
  } finally {
    document.body.removeChild(ta);
  }
  return ok;
}

/**
 * Wacom-pen & touch friendly tap / double-tap helper.
 * Native Chromium `dblclick` drops pen double-taps whenever the stylus drifts >4px between taps
 * or jitters slightly during press. Here:
 * - Press jitter tolerance: 28px for pen/touch, 10px for mouse.
 * - Double-tap: 2 taps on the same key within 800ms ANYWHERE inside the target element (zero 4px drift limit).
 */
const _lastTapByGroup = new Map();

export function attachPenTap(el, { group = "default", key, onTap, onDoubleTap, doubleTapMs = 800, ignoreSelector = "button, input, select, textarea, a" }) {
  el.addEventListener("pointerdown", (downEv) => {
    if (downEv.button !== 0) return;
    if (ignoreSelector && downEv.target?.closest?.(ignoreSelector)) return;
    const pointerId = downEv.pointerId;
    const startX = downEv.clientX;
    const startY = downEv.clientY;
    const pointerType = downEv.pointerType || "mouse";
    const slop = pointerType === "mouse" ? 10 : 28;

    const cleanup = () => {
      window.removeEventListener("pointerup", onUp, true);
      window.removeEventListener("pointercancel", onCancel, true);
    };
    const onCancel = (ev) => {
      if (ev.pointerId === pointerId) cleanup();
    };
    const onUp = (upEv) => {
      if (upEv.pointerId !== pointerId) return;
      cleanup();
      if (upEv.button !== 0) return;
      if (Math.hypot(upEv.clientX - startX, upEv.clientY - startY) > slop) return;

      const now = performance.now();
      const last = _lastTapByGroup.get(group);
      const isDouble =
        Boolean(onDoubleTap) &&
        !upEv.ctrlKey &&
        !upEv.metaKey &&
        !upEv.shiftKey &&
        last &&
        last.key === key &&
        now - last.at <= doubleTapMs;

      if (isDouble) {
        _lastTapByGroup.delete(group);
        onDoubleTap(upEv);
      } else {
        _lastTapByGroup.set(group, { key, at: now });
        onTap?.(upEv);
      }
    };

    window.addEventListener("pointerup", onUp, true);
    window.addEventListener("pointercancel", onCancel, true);
  });
}

