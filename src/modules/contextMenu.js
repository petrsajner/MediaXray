import { clear, h } from "./dom.js";

let dismissActive = null;

export function hideContextMenu() {
  if (dismissActive) {
    dismissActive();
    dismissActive = null;
  }
  const root = document.getElementById("menu-root");
  if (root) clear(root);
}

export function showContextMenu(x, y, items) {
  hideContextMenu();
  const root = document.getElementById("menu-root");
  if (!root || !items.length) return;

  const menu = h("div", { class: "ctx-menu", role: "menu" });
  for (const item of items) {
    if (item === "---" || item.sep) {
      menu.appendChild(h("div", { class: "ctx-sep" }));
      continue;
    }
    menu.appendChild(
      h(
        "button",
        {
          class: `ctx-item${item.danger ? " danger" : ""}`,
          type: "button",
          disabled: Boolean(item.disabled),
          onclick: () => {
            hideContextMenu();
            item.action?.();
          },
        },
        h("span", {}, item.label),
        item.kbd ? h("span", { class: "ctx-kbd" }, item.kbd) : null,
      ),
    );
  }

  root.appendChild(menu);

  // Clamp inside viewport
  const rect = menu.getBoundingClientRect();
  const left = Math.min(x, window.innerWidth - rect.width - 8);
  const top = Math.min(y, window.innerHeight - rect.height - 8);
  menu.style.left = `${Math.max(6, left)}px`;
  menu.style.top = `${Math.max(6, top)}px`;

  const onDown = (e) => {
    if (!menu.contains(e.target)) hideContextMenu();
  };
  const onKey = (e) => {
    if (e.key === "Escape") hideContextMenu();
  };
  window.addEventListener("mousedown", onDown, true);
  window.addEventListener("keydown", onKey, true);
  window.addEventListener("resize", hideContextMenu);

  dismissActive = () => {
    window.removeEventListener("mousedown", onDown, true);
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("resize", hideContextMenu);
  };
}
