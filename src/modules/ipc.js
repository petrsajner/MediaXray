// Thin wrapper around window.__TAURI__ (Tauri 2 withGlobalTauri: true).

let protocolBase = "http://mediaxray.localhost";

function tauriCore() {
  return window.__TAURI__?.core;
}

export async function initIpc() {
  try {
    const base = await invoke("get_protocol_base");
    if (base) protocolBase = base;
  } catch {
    // fallback already set for Windows
  }
}

export function invoke(cmd, args = {}) {
  const core = tauriCore();
  if (!core?.invoke) {
    return Promise.reject(new Error("Tauri IPC is not available"));
  }
  return core.invoke(cmd, args);
}

export async function listen(event, handler) {
  const ev = window.__TAURI__?.event;
  if (!ev?.listen) return () => {};
  return ev.listen(event, handler);
}

export async function revealInExplorer(path) {
  const opener = window.__TAURI__?.opener;
  if (opener?.revealItemInDir) {
    return opener.revealItemInDir(path);
  }
  try {
    await invoke("plugin:opener|reveal_item_in_dir", { paths: [path] });
  } catch {
    await invoke("plugin:opener|reveal_item_in_dir", { path });
  }
}

export async function openExternal(path) {
  const opener = window.__TAURI__?.opener;
  if (opener?.openPath) {
    return opener.openPath(path);
  }
  await invoke("plugin:opener|open_path", { path });
}

export function mediaUrl(endpoint, params) {
  // Use RFC 3986 encodeURIComponent (%20 for spaces, %2B for +, %23 for #, UTF-8 diacritics safe)
  const pairs = [];
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== null) {
      pairs.push(`${encodeURIComponent(k)}=${encodeURIComponent(String(v))}`);
    }
  }
  return `${protocolBase}/${endpoint}?${pairs.join("&")}`;
}
