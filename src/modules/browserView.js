// Grid cards + List rows — BOTH display visible image/video thumbnails + filenames + AI badges + video hover-scrub.

import { h } from "./dom.js";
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
      // Preload smoothly so there is zero white flicker during scrub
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

function makeThumbImage(entry, width, observeFn) {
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
    const ph = img.parentElement?.querySelector(".card-ph");
    if (ph) ph.style.display = "none";
  });
  observeFn(img);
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

function buildTopBadges(entry, badgeInfo) {
  const left = [];
  const right = [];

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
          title: badgeInfo.badge,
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

  if (!left.length && !right.length) return null;
  return h(
    "div",
    { class: "card-badges-top" },
    h("div", { style: { display: "flex", gap: "3px", flexWrap: "wrap" } }, ...left),
    h("div", { style: { display: "flex", gap: "3px" } }, ...right),
  );
}

function buildBottomBadges(entry, badgeInfo) {
  if (entry.isDir) return null;
  const left = [];
  const right = [];

  if (entry.kind === "video") {
    const dur = fmtDuration(badgeInfo?.durationSecs);
    right.push(h("span", { class: "pill pill-dark" }, dur ? `▶ ${dur}` : "▶ VID"));
  } else if (entry.kind === "audio") {
    const dur = fmtDuration(badgeInfo?.durationSecs);
    right.push(h("span", { class: "pill pill-dark" }, dur ? `♪ ${dur}` : "♪ AUD"));
  } else if (entry.kind === "model3d") {
    right.push(h("span", { class: "pill pill-dark" }, entry.ext.toUpperCase()));
  } else if (["exr", "dpx", "psd", "svg", "tiff", "tif", "gif", "heic", "jxl"].includes(entry.ext)) {
    right.push(h("span", { class: "pill pill-dark" }, entry.ext.toUpperCase()));
  }

  if (!left.length && !right.length) return null;
  return h(
    "div",
    { class: "card-badges-bottom" },
    h("div", {}, ...left),
    h("div", {}, ...right),
  );
}

export function buildGridCard(entry, { selected, badgeInfo, thumbWidth, observeImg, handlers }) {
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

  const topB = buildTopBadges(entry, badgeInfo);
  const botB = buildBottomBadges(entry, badgeInfo);
  if (topB) thumb.appendChild(topB);
  if (botB) thumb.appendChild(botB);

  const dims =
    badgeInfo?.width && badgeInfo?.height ? `${badgeInfo.width}×${badgeInfo.height}` : "";
  const subLeft = entry.isDir ? "Folder" : dims || entry.ext.toUpperCase();
  const subRight = entry.isDir ? "" : fmtBytes(entry.size);

  return h(
    "div",
    {
      class: `file-card${isSel ? " selected" : ""}`,
      "data-path": entry.path,
      title: entry.path,
      onclick: (e) => handlers.onSelect(entry, e),
      ondblclick: (e) => handlers.onOpen(entry, e),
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
      h(
        "div",
        { class: "card-sub" },
        h("span", {}, subLeft),
        h("span", {}, subRight),
      ),
    ),
  );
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

export function buildListRow(entry, { selected, badgeInfo, observeImg, handlers }) {
  const isSel = selected.has(entry.path);
  const thumbWrap = h("div", { class: "list-thumb" });
  if (!entry.isDir && (entry.kind === "image" || entry.kind === "video")) {
    const ph = h("span", { class: "card-ph", style: { fontSize: "16px" } }, placeholderIcon(entry));
    const img = makeThumbImage(entry, 120, observeImg);
    thumbWrap.append(ph, img);
  } else {
    thumbWrap.appendChild(h("span", { style: { fontSize: "18px" } }, placeholderIcon(entry)));
  }

  const badgeCell = h("div", { style: { display: "flex", gap: "3px", alignItems: "center", overflow: "hidden" } });
  if (badgeInfo?.hasWatermarkWarning) {
    badgeCell.appendChild(h("span", { class: "pill pill-wm" }, "⚠"));
  }
  if (badgeInfo?.badge) {
    badgeCell.appendChild(
      h("span", { class: `pill ${badgeClass(badgeInfo.badge, false)}` }, badgeInfo.badge),
    );
  } else if (badgeInfo?.hasC2pa) {
    badgeCell.appendChild(h("span", { class: "pill pill-c2pa" }, "C2PA"));
  }

  const dims =
    badgeInfo?.width && badgeInfo?.height ? `${badgeInfo.width}×${badgeInfo.height}` : "";
  const dur = fmtDuration(badgeInfo?.durationSecs);
  const subParts = [dims, dur, fmtDate(entry.modified)].filter(Boolean);

  return h(
    "div",
    {
      class: `list-row${isSel ? " selected" : ""}`,
      "data-path": entry.path,
      title: entry.path,
      onclick: (e) => handlers.onSelect(entry, e),
      ondblclick: (e) => handlers.onOpen(entry, e),
      oncontextmenu: (e) => {
        e.preventDefault();
        handlers.onContext(entry, e);
      },
    },
    thumbWrap,
    h(
      "div",
      { class: "list-name-col" },
      h("div", { class: "list-name" }, entry.name),
      subParts.length ? h("div", { class: "list-sub" }, subParts.join(" · ")) : null,
    ),
    badgeCell,
    h("div", { class: "list-cell" }, entry.isDir ? "DIR" : entry.ext.toUpperCase()),
    h("div", { class: "list-cell" }, entry.isDir ? "" : fmtBytes(entry.size)),
  );
}
