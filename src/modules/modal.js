import { clear, h } from "./dom.js";

export function showToast(message, kind = "info", durationMs = 3200) {
  const root = document.getElementById("toast-root");
  if (!root) return;
  const el = h("div", { class: `toast ${kind}` }, message);
  root.appendChild(el);
  setTimeout(() => {
    el.remove();
  }, durationMs);
}

export function showConfirmModal({ title, message, confirmLabel = "Confirm", danger = false }) {
  return new Promise((resolve) => {
    const root = document.getElementById("modal-root");
    clear(root);

    const close = (val) => {
      document.removeEventListener("keydown", onKey);
      clear(root);
      resolve(val);
    };
    const onKey = (e) => {
      if (e.key === "Escape") close(false);
      if (e.key === "Enter") close(true);
    };
    document.addEventListener("keydown", onKey);

    const card = h(
      "div",
      { class: "modal-card", onclick: (e) => e.stopPropagation() },
      h("div", { class: "modal-head" }, title),
      h("div", { class: "modal-body" }, h("div", {}, message)),
      h(
        "div",
        { class: "modal-foot" },
        h("button", { class: "btn", type: "button", onclick: () => close(false) }, "Cancel"),
        h(
          "button",
          {
            class: danger ? "btn btn-danger" : "btn btn-primary",
            type: "button",
            onclick: () => close(true),
          },
          confirmLabel,
        ),
      ),
    );
    const backdrop = h("div", { class: "modal-backdrop", onclick: () => close(false) }, card);
    root.appendChild(backdrop);
  });
}

export function showPromptModal({ title, label, initialValue = "", confirmLabel = "Save" }) {
  return new Promise((resolve) => {
    const root = document.getElementById("modal-root");
    clear(root);

    const input = h("input", { class: "form-input", type: "text", value: initialValue });

    const close = (val) => {
      document.removeEventListener("keydown", onKey);
      clear(root);
      resolve(val);
    };
    const submit = () => {
      const v = input.value.trim();
      if (v) close(v);
    };
    const onKey = (e) => {
      if (e.key === "Escape") close(null);
      if (e.key === "Enter") {
        e.preventDefault();
        submit();
      }
    };
    document.addEventListener("keydown", onKey);

    const card = h(
      "div",
      { class: "modal-card", onclick: (e) => e.stopPropagation() },
      h("div", { class: "modal-head" }, title),
      h(
        "div",
        { class: "modal-body" },
        h("label", { class: "form-label" }, label),
        input,
      ),
      h(
        "div",
        { class: "modal-foot" },
        h("button", { class: "btn", type: "button", onclick: () => close(null) }, "Cancel"),
        h("button", { class: "btn btn-primary", type: "button", onclick: submit }, confirmLabel),
      ),
    );
    const backdrop = h("div", { class: "modal-backdrop", onclick: () => close(null) }, card);
    root.appendChild(backdrop);

    // Focus and select stem (before file extension) for super fast renaming
    requestAnimationFrame(() => {
      input.focus();
      const dot = initialValue.lastIndexOf(".");
      if (dot > 0) input.setSelectionRange(0, dot);
      else input.select();
    });
  });
}

export function showShortcutsModal(appInfo = { version: "0.2.0", copyright: "© 2026 Petr Sajner" }) {
  const root = document.getElementById("modal-root");
  clear(root);
  const close = () => {
    document.removeEventListener("keydown", onKey);
    clear(root);
  };
  const onKey = (e) => {
    if (e.key === "Escape") close();
  };
  document.addEventListener("keydown", onKey);

  const rows = [
    ["↑ / ↓ / ← / →", "Navigate media thumbnails rapidly"],
    ["Space", "Play / pause selected video or audio"],
    ["Enter / Double-click", "Open folder or Fullscreen Lightbox"],
    ["Backspace", "Go up one folder level"],
    ["Ctrl + C", "Copy prompt (when no text is highlighted)"],
    ["Ctrl + F", "Focus search (filenames & metadata)"],
    ["F2", "Rename selected file"],
    ["Delete", "Move selected file(s) to Windows Recycle Bin"],
    ["Ctrl + A", "Select all visible media in folder"],
    ["F5", "Refresh current folder"],
    ["Escape", "Close Lightbox / Modal / Clear search"],
  ];

  const table = h(
    "table",
    { class: "shortcut-table" },
    ...rows.map(([k, desc]) =>
      h("tr", {}, h("td", {}, h("span", { class: "kbd" }, k)), h("td", {}, desc)),
    ),
  );

  const card = h(
    "div",
    { class: "modal-card", onclick: (e) => e.stopPropagation() },
    h("div", { class: "modal-head" }, `MediaXray v${appInfo.version} — Shortcuts & About`),
    h(
      "div",
      { class: "modal-body" },
      table,
      h(
        "div",
        { class: "modal-about" },
        h("span", {}, `Version ${appInfo.version}`),
        h("span", {}, appInfo.copyright),
      ),
    ),
    h(
      "div",
      { class: "modal-foot" },
      h("button", { class: "btn btn-primary", type: "button", onclick: close }, "Close"),
    ),
  );
  root.appendChild(h("div", { class: "modal-backdrop", onclick: close }, card));
}
