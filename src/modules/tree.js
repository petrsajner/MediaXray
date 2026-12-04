// Forge-style Folder Tree: Quick Access + Favorites + Drives (lazy-expanded subfolders).

import { attachPenTap, clear, h } from "./dom.js";
import { baseName, fmtBytes } from "./format.js";

function driveName(root) {
  return String(root || "").replace(/[\\/]+$/, "") || root;
}

export function renderFolderTree(el, model, handlers) {
  clear(el);

  if (model.quickAccess?.length) {
    el.appendChild(h("div", { class: "tree-section" }, "Quick Access"));
    for (const [label, path] of model.quickAccess) {
      el.appendChild(
        flatRow(path, label, "📌", samePath(model.selected, path), handlers),
      );
    }
  }

  el.appendChild(h("div", { class: "tree-section" }, "Favorites"));
  if (!model.favorites.length) {
    el.appendChild(
      h("div", { class: "tree-empty" }, "Right-click a folder → Add to Favorites"),
    );
  } else {
    for (const p of model.favorites) {
      el.appendChild(
        flatRow(p, baseName(p), "★", samePath(model.selected, p), handlers),
      );
    }
  }

  el.appendChild(h("div", { class: "tree-section" }, "Drives"));
  for (const d of model.drives) {
    const sub = d.freeBytes != null ? `${fmtBytes(d.freeBytes)} free` : "";
    for (const node of renderNode(d.root, d.label || driveName(d.root), 1, model, handlers, sub, "💾")) {
      el.appendChild(node);
    }
  }
}

function flatRow(path, label, icon, selected, handlers) {
  const row = h(
    "div",
    {
      class: `tree-item${selected ? " selected" : ""}`,
      role: "treeitem",
      "data-path": path,
      title: path,
      oncontextmenu: (e) => {
        e.preventDefault();
        handlers.onContext(path, e);
      },
    },
    h("span", { class: "tree-caret" }),
    h("span", { class: "tree-icon" }, icon),
    h("span", { class: "tree-name" }, label),
  );
  row.style.paddingLeft = "8px";
  attachPenTap(row, {
    group: "tree-flat",
    key: path,
    onTap: () => handlers.onSelect(path),
  });
  return row;
}

function renderNode(path, name, level, model, handlers, sub, icon = "📁") {
  const out = [];
  const expanded = model.expanded.has(path);
  const selected = samePath(model.selected, path);

  const row = h(
    "div",
    {
      class: `tree-item${selected ? " selected" : ""}`,
      role: "treeitem",
      "data-path": path,
      title: path,
      oncontextmenu: (e) => {
        e.preventDefault();
        handlers.onContext(path, e);
      },
    },
    h(
      "span",
      {
        class: "tree-caret",
        onclick: (e) => {
          e.stopPropagation();
          handlers.onToggle(path);
        },
      },
      expanded ? "▾" : "▸",
    ),
    h("span", { class: "tree-icon" }, icon),
    h("span", { class: "tree-name" }, name),
    sub ? h("span", { class: "tree-sub" }, sub) : null,
  );
  row.style.paddingLeft = `${6 + (level - 1) * 14}px`;
  attachPenTap(row, {
    group: "tree",
    key: path,
    ignoreSelector: ".tree-caret",
    onTap: () => handlers.onSelect(path),
    onDoubleTap: () => handlers.onToggle(path),
  });
  out.push(row);

  if (expanded) {
    const kids = model.childrenOf(path);
    if (kids === undefined || kids === "loading") {
      const info = h("div", { class: "tree-info" }, "Loading…");
      info.style.paddingLeft = `${20 + level * 14}px`;
      out.push(info);
    } else if (kids.length === 0) {
      const info = h("div", { class: "tree-info" }, "No subfolders");
      info.style.paddingLeft = `${20 + level * 14}px`;
      out.push(info);
    } else {
      for (const k of kids) {
        for (const n of renderNode(k.path, k.name, level + 1, model, handlers, "", "📁")) {
          out.push(n);
        }
      }
    }
  }

  return out;
}

export function samePath(a, b) {
  if (!a || !b) return false;
  return (
    String(a).replace(/[\\/]+$/, "").toLowerCase() ===
    String(b).replace(/[\\/]+$/, "").toLowerCase()
  );
}
