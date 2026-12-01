// Formatting & path helpers + optional VFX image sequence grouping.

export function fmtBytes(b) {
  if (b == null || Number.isNaN(b)) return "";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  let n = Number(b);
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n.toFixed(n >= 10 || i === 0 ? 0 : 1)} ${units[i]}`;
}

export function fmtDuration(secs) {
  if (secs == null || !Number.isFinite(secs) || secs <= 0) return "";
  const total = Math.round(secs);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  return `${m}:${String(s).padStart(2, "0")}`;
}

export function fmtDate(ms) {
  if (!ms) return "";
  const d = new Date(ms);
  if (Number.isNaN(d.getTime())) return "";
  const y = d.getFullYear();
  const mo = String(d.getMonth() + 1).padStart(2, "0");
  const da = String(d.getDate()).padStart(2, "0");
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${y}-${mo}-${da} ${hh}:${mm}`;
}

export function baseName(p) {
  const clean = String(p || "").replace(/[\\/]+$/, "");
  const parts = clean.split(/[\\/]/);
  return parts[parts.length - 1] || p || "";
}

export function parentDir(p) {
  const clean = String(p || "").replace(/[\\/]+$/, "");
  if (/^[A-Za-z]:$/.test(clean)) return null;
  const idx = Math.max(clean.lastIndexOf("\\"), clean.lastIndexOf("/"));
  if (idx < 0) return null;
  const up = clean.slice(0, idx);
  if (/^[A-Za-z]:$/.test(up)) return up + "\\";
  return up || null;
}

export function splitBreadcrumbs(p) {
  if (!p) return [];
  const norm = String(p).replace(/\//g, "\\").replace(/\\+$/, "");
  const parts = norm.split("\\").filter(Boolean);
  const out = [];
  let acc = "";
  for (let i = 0; i < parts.length; i++) {
    const seg = parts[i];
    if (i === 0 && /^[A-Za-z]:$/.test(seg)) {
      acc = seg + "\\";
      out.push({ label: seg, path: acc });
    } else {
      acc = acc.endsWith("\\") ? acc + seg : `${acc}\\${seg}`;
      out.push({ label: seg, path: acc });
    }
  }
  return out;
}

export function badgeClass(badge, hasWatermark) {
  if (hasWatermark) return "pill-wm";
  const s = String(badge || "").toLowerCase();
  if (s.includes("vividia") || s.includes("gis")) return "pill-vividia";
  if (s.includes("comfy")) return "pill-comfy";
  if (s.includes("a1111") || s.includes("forge") || s.includes("swarm")) return "pill-a1111";
  if (s.includes("c2pa") || s.includes("watermark")) return "pill-c2pa";
  return "pill-meta";
}

const SEQ_EXTS = new Set(["exr", "dpx", "png", "tif", "tiff", "jpg", "jpeg", "tga", "webp"]);
const SEQ_RE = /^(.*?)(\d{3,8})(\.[^.]+)$/;

/** Optional VFX image sequence folding (OFF by default so ComfyUI_00001_.png stays separate). */
export function foldSequences(entries) {
  const groups = new Map();
  const passthrough = [];

  for (const e of entries) {
    if (e.isDir || !SEQ_EXTS.has(e.ext)) {
      passthrough.push(e);
      continue;
    }
    const m = e.name.match(SEQ_RE);
    if (!m) {
      passthrough.push(e);
      continue;
    }
    const dir = parentDir(e.path) || "";
    const key = `${dir}|${m[1]}|${m[2].length}|${m[3].toLowerCase()}`;
    let arr = groups.get(key);
    if (!arr) {
      arr = [];
      groups.set(key, arr);
    }
    arr.push({ entry: e, num: Number(m[2]), prefix: m[1], pad: m[2].length, suffix: m[3] });
  }

  const out = [...passthrough];
  for (const arr of groups.values()) {
    if (arr.length < 3) {
      for (const item of arr) out.push(item.entry);
      continue;
    }
    arr.sort((a, b) => a.num - b.num);
    const first = arr[0];
    const last = arr[arr.length - 1];
    const totalSize = arr.reduce((s, x) => s + (x.entry.size || 0), 0);
    const latestMod = arr.reduce((m, x) => Math.max(m, x.entry.modified || 0), 0);
    const range = `${String(first.num).padStart(first.pad, "0")}-${String(last.num).padStart(first.pad, "0")}`;
    out.push({
      ...first.entry,
      name: `${first.prefix}[${range}]${first.suffix}`,
      size: totalSize,
      modified: latestMod,
      isSeq: true,
      seqCount: arr.length,
      seqMembers: arr.map((x) => x.entry.path),
    });
  }
  return out;
}
