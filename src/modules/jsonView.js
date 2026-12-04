// Interactive collapsible JSON tree renderer (zero innerHTML) for ComfyUI graphs, GLB & FFprobe.

import { h } from "./dom.js";

function matchesFilter(value, q) {
  if (!q) return true;
  if (value === null || value === undefined) return "null".includes(q);
  const t = typeof value;
  if (t === "string") return value.toLowerCase().includes(q);
  if (t === "number" || t === "boolean") return String(value).toLowerCase().includes(q);
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) {
      if (matchesFilter(value[i], q)) return true;
    }
    return false;
  }
  for (const [k, v] of Object.entries(value)) {
    if (k.toLowerCase().includes(q) || matchesFilter(v, q)) return true;
  }
  return false;
}

export function renderJsonTree(value, { filter = "", defaultExpandDepth = 2 } = {}) {
  const q = filter.trim().toLowerCase();
  const root = h("div", { class: "json-tree" });
  root.appendChild(buildNode(null, value, 0, q, defaultExpandDepth));
  return root;
}

function buildNode(key, value, depth, q, maxOpen) {
  const wrap = h("div", { class: depth === 0 ? "json-root" : "json-node" });

  if (value === null) {
    wrap.append(
      key !== null ? h("span", { class: "json-k" }, `${key}: `) : null,
      h("span", { class: "json-null" }, "null"),
    );
    return wrap;
  }

  const t = typeof value;
  if (t === "string") {
    const shown = value.length > 500 ? `${value.slice(0, 500)}… (${value.length} chars)` : value;
    wrap.append(
      key !== null ? h("span", { class: "json-k" }, `${key}: `) : null,
      h("span", { class: "json-str" }, JSON.stringify(shown)),
    );
    return wrap;
  }
  if (t === "number") {
    wrap.append(
      key !== null ? h("span", { class: "json-k" }, `${key}: `) : null,
      h("span", { class: "json-num" }, String(value)),
    );
    return wrap;
  }
  if (t === "boolean") {
    wrap.append(
      key !== null ? h("span", { class: "json-k" }, `${key}: `) : null,
      h("span", { class: "json-bool" }, String(value)),
    );
    return wrap;
  }

  const isArr = Array.isArray(value);
  const entries = isArr ? value.map((v, i) => [String(i), v]) : Object.entries(value);
  const filtered = q
    ? entries.filter(([k, v]) => k.toLowerCase().includes(q) || matchesFilter(v, q))
    : entries;

  let expanded = Boolean(q) || depth < maxOpen;
  const caret = h("span", { class: "json-caret" }, expanded ? "▾" : "▸");
  const summary = isArr ? `[${entries.length}]` : `{${entries.length}}`;
  const childrenBox = h("div", { style: { display: expanded ? "" : "none" } });
  let built = false;

  const ensureBuilt = () => {
    if (built) return;
    built = true;
    const limit = 250;
    const slice = filtered.slice(0, limit);
    for (const [k, v] of slice) {
      childrenBox.appendChild(buildNode(k, v, depth + 1, q, maxOpen));
    }
    if (filtered.length > limit) {
      childrenBox.appendChild(
        h(
          "div",
          { class: "json-node json-meta" },
          `… ${filtered.length - limit} more entries (use Copy JSON / Save JSON to view all)`,
        ),
      );
    }
  };

  if (expanded) ensureBuilt();

  const toggle = h(
    "span",
    {
      class: "json-toggle",
      onclick: () => {
        expanded = !expanded;
        caret.textContent = expanded ? "▾" : "▸";
        if (expanded) ensureBuilt();
        childrenBox.style.display = expanded ? "" : "none";
      },
    },
    caret,
    key !== null ? h("span", { class: "json-k" }, `${key}: `) : null,
    h("span", { class: "json-meta" }, summary),
  );

  wrap.append(toggle, childrenBox);
  return wrap;
}
