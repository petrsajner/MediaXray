// Grid cards + List rows — BOTH display visible image/video thumbnails + filenames + AI badges + video hover-scrub.
// Supports surgical IN-PLACE badge patching so background metadata updates NEVER tear down DOM or break double-clicks!

import { attachPenTap, clear, h } from "./dom.js";
import { badgeClass, fmtBytes, fmtDate, fmtDuration } from "./format.js";
import { mediaUrl } from "./ipc.js";

const SCRUB_SLOTS = 8;

function attachVideoHoverScrub(thumbEl, imgEl, entry) {
  const fill = h("div", { class: "scrub-fill" });
  const bar = h("div", { class: "scrub-bar" }, fill);
  thumbEl.appendChild(bar);

  let baseSrc = "";
  let lastSlot = -1;
  let timer = 0;

  thumbEl.addEventListener("mouseenter", () => {
    baseSrc = imgEl.dataset.baseSrc || imgEl.src || "";
  });

  thumbEl.addEventListener("mousemove", (e) => {
    const rect = thumbEl.getBoundingClientRect();
    if (rect.width <= 0) return;
    const ratio = Math.max(0, Math.min(0.999, (e.clientX - rect.left) / rect.width));
    const slot = Math.floor(ratio * SCRUB_SLOTS);
    thumbEl.classList.add("scrubbing");
    fill.style.width = `${((slot + 1) / SCRUB_SLOTS) * 100}%`;
    if (slot === lastSlot) return;
    lastSlot = slot;
    clearTimeout(timer);
    timer = setTimeout(() => {
      const scrubUrl = mediaUrl("scrub", {
        path: entry.path,
        mtime: entry.modified || 0,
        slot,
        total: SCRUB_SLOTS,
      });
      const pre = new Image();
      pre.onload = () => {
        if (thumbEl.classList.contains("scrubbing") && lastSlot === slot) {
          imgEl.src = scrubUrl;
        }
      };
      pre.src = scrubUrl;
    }, 35);
  });

  thumbEl.addEventListener("mouseleave", () => {
    clearTimeout(timer);
    lastSlot = -1;
    thumbEl.classList.remove("scrubbing");
    fill.style.width = "0%";
    if (baseSrc) imgEl.src = baseSrc;
  });
}

function makeThumbImage(entry, width, observeImg) {
  const url = mediaUrl("thumb", {
    path: entry.path,
    mtime: entry.modified || 0,
    w: width,
  });
  const img = h("img", {
    alt: entry.name,
    decoding: "async",
    draggable: "false",
  });
  img.dataset.baseSrc = url;
  img.dataset.lazySrc = url;
  img.addEventListener("error", () => {
    img.style.display = "none";
    const ph = img.parentElement?.querySelector(".card-ph");
    if (ph) ph.style.display = "";
  });
  img.addEventListener("load", () => {
    img.style.display = "";
    const ph = img.parentElement?.querySelector(".card-ph");
    if (ph) ph.style.display = "none";
  });
  observeImg(img);
  return img;
}

function placeholderIcon(entry) {
  if (entry.isDir) return "📁";
  if (entry.kind === "video") return "🎬";
  if (entry.kind === "audio") return "🎵";
  if (entry.kind === "model3d") return "🧊";
  if (entry.kind === "image") return "🖼";
  return "📄";
}

function fillTopBadges(slotEl, entry, badgeInfo, isMetaMatch) {
  clear(slotEl);
  const left = [];
  const right = [];

  if (isMetaMatch) {
    left.push(
      h(
        "span",
        {
          class: "pill pill-match",
          title: badgeInfo?.metaSnippet || "Matched in embedded metadata",
        },
        "Meta",
      ),
    );
  }
  if (badgeInfo?.hasWatermarkWarning) {
    left.push(
      h(
        "span",
        {
          class: "pill pill-wm",
          title: "Provider declares a pixel watermark (e.g. SynthID)",
        },
        "⚠ WM",
      ),
    );
  }
  if (badgeInfo?.badge) {
    left.push(
      h(
        "span",
        {
          class: `pill ${badgeClass(badgeInfo.badge, false)}`,
          title: badgeInfo.metaSnippet || badgeInfo.badge,
        },
        badgeInfo.badge,
      ),
    );
  } else if (badgeInfo?.hasC2pa) {
    left.push(h("span", { class: "pill pill-c2pa" }, "C2PA"));
  }

  if (entry.isSeq) {
    right.push(h("span", { class: "pill pill-dark" }, `▦ ${entry.seqCount}`));
  } else if (entry.hasCaptionSidecar) {
    right.push(
      h("span", { class: "pill pill-dark", title: "Has .txt caption sidecar" }, "TXT"),
    );
  }

  slotEl.append(
    h("div", { style: { display: "flex", gap: "3px", flexWrap: "wrap" } }, ...left),
    h("div", { style: { display: "flex", gap: "3px" } }, ...right),
  );
}

function fillBottomBadges(slotEl, entry, badgeInfo) {
  clear(slotEl);
  if (entry.isDir) return;
  const right = [];
  if (entry.kind === "video") {
    const dur = fmtDuration(badgeInfo?.durationSecs);
    right.push(h("span", { class: "pill pill-dark" }, dur ? `▶ ${dur}` : "▶ VID"));
  } else if (entry.kind === "audio") {
    const dur = fmtDuration(badgeInfo?.durationSecs);
    right.push(h("span", { class: "pill pill-dark" }, dur ? `♪ ${dur}` : "♪ AUD"));
  } else if (entry.kind === "model3d") {
    right.push(h("span", { class: "pill pill-dark" }, entry.ext.toUpperCase()));
  } else if (["exr", "dpx", "psd", "svg", "tiff", "tif", "gif", "heic", "heif", "jxl", "avif"].includes(entry.ext)) {
    right.push(h("span", { class: "pill pill-dark" }, entry.ext.toUpperCase()));
  }
  slotEl.append(h("div", {}), h("div", {}, ...right));
}

export function buildParentCard(parentPath, onGoUp) {
  const card = h(
    "div",
    {
      class: "file-card parent-card",
      title: `Go up to ${parentPath}`,
    },
    h("div", { class: "card-thumb" }, h("span", { class: "card-folder-icon" }, "⬆")),
    h(
      "div",
      { class: "card-body" },
      h("div", { class: "card-label" }, ".. (Up one level)"),
      h("div", { class: "card-sub" }, h("span", {}, "Parent folder"), h("span", {}, "")),
    ),
  );
  attachPenTap(card, { group: "parent", key: parentPath, onTap: () => onGoUp() });
  return card;
}

export function buildParentRow(parentPath, onGoUp) {
  const row = h(
    "div",
    {
      class: "list-row",
      title: `Go up to ${parentPath}`,
    },
    h("div", { class: "list-thumb" }, h("span", { style: { fontSize: "17px", color: "var(--accent-text)" } }, "⬆")),
    h(
      "div",
      { class: "list-name-col" },
      h("div", { class: "list-name" }, ".. (Up one level)"),
      h("div", { class: "list-sub" }, parentPath),
    ),
    h("div", {}),
    h("div", { class: "list-cell" }, "UP"),
    h("div", { class: "list-cell" }, ""),
  );
  attachPenTap(row, { group: "parent", key: parentPath, onTap: () => onGoUp() });
  return row;
}

export function buildGridCard(entry, { selected, badgeInfo, isMetaMatch, thumbWidth, observeImg, handlers }) {
  const isSel = selected.has(entry.path);
  const thumb = h("div", {
    class: `card-thumb${entry.ext === "svg" ? " is-svg" : ""}`,
  });

  if (entry.isDir) {
    thumb.appendChild(h("span", { class: "card-folder-icon" }, "📁"));
  } else if (entry.kind === "image" || entry.kind === "video") {
    const ph = h("span", { class: "card-ph" }, placeholderIcon(entry));
    const img = makeThumbImage(entry, thumbWidth, observeImg);
    thumb.append(ph, img);
    if (entry.kind === "video") {
      attachVideoHoverScrub(thumb, img, entry);
    }
  } else {
    thumb.appendChild(h("span", { class: "card-ph" }, placeholderIcon(entry)));
  }

  const topSlot = h("div", { class: "card-badges-top" });
  const botSlot = h("div", { class: "card-badges-bottom" });
  fillTopBadges(topSlot, entry, badgeInfo, isMetaMatch);
  fillBottomBadges(botSlot, entry, badgeInfo);
  thumb.append(topSlot, botSlot);

  const dims =
    badgeInfo?.width && badgeInfo?.height ? `${badgeInfo.width}×${badgeInfo.height}` : "";
  const subLeftEl = h("span", { class: "card-sub-left" }, entry.isDir ? "Folder" : dims || entry.ext.toUpperCase());
  const subRightEl = h("span", {}, entry.isDir ? "" : fmtBytes(entry.size));

  const card = h(
    "div",
    {
      class: `file-card${isSel ? " selected" : ""}`,
      "data-path": entry.path,
      title: badgeInfo?.metaSnippet ? `${entry.name}\n${badgeInfo.metaSnippet}` : entry.path,
      oncontextmenu: (e) => {
        e.preventDefault();
        handlers.onContext(entry, e);
      },
    },
    thumb,
    h(
      "div",
      { class: "card-body" },
      h("div", { class: "card-label" }, entry.name),
      h("div", { class: "card-sub" }, subLeftEl, subRightEl),
    ),
  );
  attachPenTap(card, {
    group: "files",
    key: entry.path,
    onTap: (e) => handlers.onSelect(entry, e),
    onDoubleTap: (e) => handlers.onOpen(entry, e),
  });
  return card;
}

export function buildListHead() {
  return h(
    "div",
    { class: "list-head" },
    h("span", {}, "Thumb"),
    h("span", {}, "Name"),
    h("span", {}, "Metadata"),
    h("span", {}, "Type"),
    h("span", {}, "Size"),
  );
}

function fillListMetaCell(cellEl, badgeInfo, isMetaMatch) {
  clear(cellEl);
  if (isMetaMatch) {
    cellEl.appendChild(h("span", { class: "pill pill-match" }, "Meta"));
  }
  if (badgeInfo?.hasWatermarkWarning) {
    cellEl.appendChild(h("span", { class: "pill pill-wm" }, "⚠"));
  }
  if (badgeInfo?.badge) {
    cellEl.appendChild(
      h("span", { class: `pill ${badgeClass(badgeInfo.badge, false)}` }, badgeInfo.badge),
    );
  } else if (badgeInfo?.hasC2pa) {
    cellEl.appendChild(h("span", { class: "pill pill-c2pa" }, "C2PA"));
  }
}

function listSubText(entry, badgeInfo) {
  const dims =
    badgeInfo?.width && badgeInfo?.height ? `${badgeInfo.width}×${badgeInfo.height}` : "";
  const dur = fmtDuration(badgeInfo?.durationSecs);
  return [dims, dur, fmtDate(entry.modified)].filter(Boolean).join(" · ");
}

export function buildListRow(entry, { selected, badgeInfo, isMetaMatch, observeImg, handlers }) {
  const isSel = selected.has(entry.path);
  const thumbWrap = h("div", { class: "list-thumb" });
  if (!entry.isDir && (entry.kind === "image" || entry.kind === "video")) {
    const ph = h("span", { class: "card-ph", style: { fontSize: "16px" } }, placeholderIcon(entry));
    const img = makeThumbImage(entry, 120, observeImg);
    thumbWrap.append(ph, img);
  } else {
    thumbWrap.appendChild(h("span", { style: { fontSize: "18px" } }, placeholderIcon(entry)));
  }

  const badgeCell = h("div", {
    class: "list-meta-cell",
    style: { display: "flex", gap: "3px", alignItems: "center", overflow: "hidden" },
  });
  fillListMetaCell(badgeCell, badgeInfo, isMetaMatch);

  const subEl = h("div", { class: "list-sub" }, listSubText(entry, badgeInfo));

  const row = h(
    "div",
    {
      class: `list-row${isSel ? " selected" : ""}`,
      "data-path": entry.path,
      title: badgeInfo?.metaSnippet ? `${entry.name}\n${badgeInfo.metaSnippet}` : entry.path,
      oncontextmenu: (e) => {
        e.preventDefault();
        handlers.onContext(entry, e);
      },
    },
    thumbWrap,
    h("div", { class: "list-name-col" }, h("div", { class: "list-name" }, entry.name), subEl),
    badgeCell,
    h("div", { class: "list-cell" }, entry.isDir ? "DIR" : entry.ext.toUpperCase()),
    h("div", { class: "list-cell" }, entry.isDir ? "" : fmtBytes(entry.size)),
  );
  attachPenTap(row, {
    group: "files",
    key: entry.path,
    onTap: (e) => handlers.onSelect(entry, e),
    onDoubleTap: (e) => handlers.onOpen(entry, e),
  });
  return row;
}

/** Surgical IN-PLACE DOM update when a file's metadata finishes loading — zero flicker, never breaks dblclick! */
export function patchEntryElement(el, entry, badgeInfo, { isMetaMatch = false } = {}) {
  if (!el) return;
  if (badgeInfo?.metaSnippet) {
    el.title = `${entry.name}\n${badgeInfo.metaSnippet}`;
  }
  if (el.classList.contains("file-card")) {
    const topSlot = el.querySelector(".card-badges-top");
    const botSlot = el.querySelector(".card-badges-bottom");
    const subLeft = el.querySelector(".card-sub-left");
    if (topSlot) fillTopBadges(topSlot, entry, badgeInfo, isMetaMatch);
    if (botSlot) fillBottomBadges(botSlot, entry, badgeInfo);
    if (subLeft && !entry.isDir) {
      const dims =
        badgeInfo?.width && badgeInfo?.height ? `${badgeInfo.width}×${badgeInfo.height}` : "";
      subLeft.textContent = dims || entry.ext.toUpperCase();
    }
  } else if (el.classList.contains("list-row")) {
    const metaCell = el.querySelector(".list-meta-cell");
    const subEl = el.querySelector(".list-sub");
    if (metaCell) fillListMetaCell(metaCell, badgeInfo, isMetaMatch);
    if (subEl) subEl.textContent = listSubText(entry, badgeInfo);
  }
}
