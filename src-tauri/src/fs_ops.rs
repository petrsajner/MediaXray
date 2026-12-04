use crate::formats::{classify_ext, ext_lower, MediaKind};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveInfo {
    pub root: String,
    pub label: String,
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirEntryItem {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_media: bool,
    pub kind: MediaKind,
    pub ext: String,
    pub size: u64,
    pub modified: u64,
    pub has_caption_sidecar: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirListing {
    pub path: String,
    pub entries: Vec<DirEntryItem>,
    pub hidden_skipped: usize,
    pub read_errors: usize,
    pub first_read_error: Option<String>,
    #[serde(default)]
    pub truncated: bool,
}

#[cfg(windows)]
fn is_os_protected(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
    let attrs = meta.file_attributes();
    (attrs & FILE_ATTRIBUTE_HIDDEN) != 0 && (attrs & FILE_ATTRIBUTE_SYSTEM) != 0
}

#[cfg(not(windows))]
fn is_os_protected(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Filter out macOS AppleDouble resource forks (`._*`), Finder metadata, and Windows thumbnail caches.
fn is_os_junk_entry(name: &str, is_dir: bool) -> bool {
    if name.starts_with("._") {
        return true;
    }
    if is_dir {
        return name.eq_ignore_ascii_case("__MACOSX");
    }
    name.eq_ignore_ascii_case(".DS_Store")
        || name.eq_ignore_ascii_case("Thumbs.db")
        || name.eq_ignore_ascii_case("desktop.ini")
}

fn modified_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(windows)]
fn enumerate_windows_drives() -> Vec<DriveInfo> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };

    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_RAMDISK: u32 = 6;
    const DRIVE_CDROM: u32 = 5;

    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if (mask & (1 << i)) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let wide: Vec<u16> = OsStr::new(&root).encode_wide().chain(Some(0)).collect();
        let dtype = unsafe { GetDriveTypeW(wide.as_ptr()) };
        // Skip probing free space on optical/network drives so empty DVD drives or offline NAS shares never stall startup
        let probe_fast = matches!(dtype, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK);
        let (free_bytes, total_bytes) = if probe_fast {
            let mut free_avail = 0u64;
            let mut total = 0u64;
            let mut total_free = 0u64;
            let ok = unsafe {
                GetDiskFreeSpaceExW(
                    wide.as_ptr(),
                    &mut free_avail,
                    &mut total,
                    &mut total_free,
                )
            };
            if ok != 0 {
                (Some(free_avail), Some(total))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

        let mut label = format!("{letter}:");
        if probe_fast && dtype != DRIVE_CDROM {
            let mut vol_buf = [0u16; 128];
            let ok_vol = unsafe {
                GetVolumeInformationW(
                    wide.as_ptr(),
                    vol_buf.as_mut_ptr(),
                    vol_buf.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                )
            };
            if ok_vol != 0 {
                let end = vol_buf.iter().position(|&c| c == 0).unwrap_or(vol_buf.len());
                let vol_name = String::from_utf16_lossy(&vol_buf[..end]).trim().to_string();
                if !vol_name.is_empty() {
                    label = format!("{letter}: ({vol_name})");
                }
            }
        }

        out.push(DriveInfo {
            root,
            label,
            free_bytes,
            total_bytes,
        });
    }
    out
}

#[cfg(not(windows))]
fn enumerate_windows_drives() -> Vec<DriveInfo> {
    vec![DriveInfo {
        root: "/".to_string(),
        label: "/".to_string(),
        free_bytes: None,
        total_bytes: None,
    }]
}

#[tauri::command]
pub async fn list_drives() -> Result<Vec<DriveInfo>, String> {
    tauri::async_runtime::spawn_blocking(enumerate_windows_drives)
        .await
        .map_err(|e| format!("list_drives failed: {e}"))
}

#[tauri::command]
pub fn get_default_folders() -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let base = PathBuf::from(&profile);
        for (label, sub) in [
            ("Desktop", "Desktop"),
            ("Documents", "Documents"),
            ("Downloads", "Downloads"),
            ("Pictures", "Pictures"),
            ("Videos", "Videos"),
        ] {
            let p = base.join(sub);
            if p.is_dir() {
                out.push((label.to_string(), p.to_string_lossy().to_string()));
            }
        }
    }
    out
}

pub fn list_dir_sync(path_str: &str) -> Result<DirListing, String> {
    let dir_path = Path::new(path_str);
    let rd = std::fs::read_dir(dir_path)
        .map_err(|e| format!("Cannot open folder '{}': {e}", dir_path.display()))?;

    let mut raw_entries = Vec::new();
    let mut txt_stems = std::collections::HashSet::new();
    let mut hidden_skipped = 0usize;
    let mut read_errors = 0usize;
    let mut first_read_error = None;

    for item in rd {
        let entry = match item {
            Ok(e) => e,
            Err(e) => {
                read_errors += 1;
                if first_read_error.is_none() {
                    first_read_error = Some(e.to_string());
                }
                continue;
            }
        };
        let p = entry.path();
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) => {
                read_errors += 1;
                if first_read_error.is_none() {
                    first_read_error = Some(e.to_string());
                }
                continue;
            }
        };
        if is_os_protected(&meta) {
            hidden_skipped += 1;
            continue;
        }
        let is_dir = meta.is_dir();
        if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
            if is_os_junk_entry(fname, is_dir) {
                hidden_skipped += 1;
                continue;
            }
        }
        let ext = if is_dir { String::new() } else { ext_lower(&p) };
        if !is_dir && ext == "txt" {
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                txt_stems.insert(stem.to_ascii_lowercase());
            }
        }
        raw_entries.push((p, meta, is_dir, ext));
    }

    let mut entries = Vec::with_capacity(raw_entries.len());
    for (p, meta, is_dir, ext) in raw_entries {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| p.to_string_lossy().to_string());
        let kind = if is_dir {
            MediaKind::Other
        } else {
            classify_ext(&ext)
        };
        let is_media = !is_dir && kind != MediaKind::Other;
        let has_caption_sidecar = is_media
            && p.file_stem()
                .and_then(|s| s.to_str())
                .map(|s| txt_stems.contains(&s.to_ascii_lowercase()))
                .unwrap_or(false);

        entries.push(DirEntryItem {
            name,
            path: p.to_string_lossy().to_string(),
            is_dir,
            is_media,
            kind,
            ext,
            size: if is_dir { 0 } else { meta.len() },
            modified: modified_ms(&meta),
            has_caption_sidecar,
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    Ok(DirListing {
        path: dir_path.to_string_lossy().to_string(),
        entries,
        hidden_skipped,
        read_errors,
        first_read_error,
        truncated: false,
    })
}

#[tauri::command]
pub async fn list_dir(path: String) -> Result<DirListing, String> {
    tauri::async_runtime::spawn_blocking(move || list_dir_sync(&path))
        .await
        .map_err(|e| format!("list_dir task failed: {e}"))?
}

#[tauri::command]
pub async fn list_dir_recursive(path: String, max_files: Option<usize>) -> Result<DirListing, String> {
    let limit = max_files.unwrap_or(8000);
    tauri::async_runtime::spawn_blocking(move || {
        let root = PathBuf::from(&path);
        if !root.is_dir() {
            return Err(format!("Folder does not exist: {path}"));
        }
        let mut entries = Vec::new();
        let mut txt_keys = std::collections::HashSet::<String>::new();
        let mut hidden_skipped = 0usize;
        let mut read_errors = 0usize;
        let mut first_read_error = None;
        let mut truncated = false;

        for item in WalkDir::new(&root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 {
                    return true;
                }
                let is_dir = e.file_type().is_dir();
                e.file_name()
                    .to_str()
                    .map(|n| !is_os_junk_entry(n, is_dir))
                    .unwrap_or(true)
            })
        {
            let entry = match item {
                Ok(e) => e,
                Err(e) => {
                    read_errors += 1;
                    if first_read_error.is_none() {
                        first_read_error = Some(e.to_string());
                    }
                    continue;
                }
            };
            if entry.depth() == 0 {
                continue;
            }
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if is_os_protected(&meta) {
                hidden_skipped += 1;
                continue;
            }
            if meta.is_dir() {
                continue;
            }
            let p = entry.path();
            let ext = ext_lower(p);
            if ext == "txt" {
                txt_keys.insert(p.to_string_lossy().to_ascii_lowercase());
                continue;
            }
            let kind = classify_ext(&ext);
            if kind == MediaKind::Other {
                continue;
            }
            if entries.len() >= limit {
                truncated = true;
                break;
            }
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            entries.push(DirEntryItem {
                name,
                path: p.to_string_lossy().to_string(),
                is_dir: false,
                is_media: true,
                kind,
                ext,
                size: meta.len(),
                modified: modified_ms(&meta),
                has_caption_sidecar: false,
            });
        }

        if !txt_keys.is_empty() {
            for e in &mut entries {
                let txt = Path::new(&e.path)
                    .with_extension("txt")
                    .to_string_lossy()
                    .to_ascii_lowercase();
                if txt_keys.contains(&txt) {
                    e.has_caption_sidecar = true;
                }
            }
        }

        entries.sort_by_key(|a| a.name.to_ascii_lowercase());

        Ok(DirListing {
            path,
            entries,
            hidden_skipped,
            read_errors,
            first_read_error,
            truncated,
        })
    })
    .await
    .map_err(|e| format!("list_dir_recursive task failed: {e}"))?
}

#[tauri::command]
pub async fn pick_folder(initial: Option<String>, title: Option<String>) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut dlg = rfd::FileDialog::new();
        if let Some(t) = title {
            dlg = dlg.set_title(&t);
        }
        if let Some(init) = initial {
            let p = PathBuf::from(init);
            if p.is_dir() {
                dlg = dlg.set_directory(p);
            }
        }
        Ok(dlg.pick_folder().map(|p| p.to_string_lossy().to_string()))
    })
    .await
    .map_err(|e| format!("pick_folder failed: {e}"))?
}

#[tauri::command]
pub async fn pick_save_file(
    default_name: String,
    initial_dir: Option<String>,
    filter_name: String,
    filter_exts: Vec<String>,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut dlg = rfd::FileDialog::new().set_file_name(&default_name);
        if let Some(dir) = initial_dir {
            let p = PathBuf::from(dir);
            if p.is_dir() {
                dlg = dlg.set_directory(p);
            }
        }
        if !filter_exts.is_empty() {
            let refs: Vec<&str> = filter_exts.iter().map(|s| s.as_str()).collect();
            dlg = dlg.add_filter(&filter_name, &refs);
        }
        Ok(dlg.save_file().map(|p| p.to_string_lossy().to_string()))
    })
    .await
    .map_err(|e| format!("pick_save_file failed: {e}"))?
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchOpResult {
    pub succeeded: Vec<String>,
    pub failed: Vec<(String, String)>,
}

#[tauri::command]
pub async fn trash_files(paths: Vec<String>) -> Result<BatchOpResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut succeeded = Vec::new();
        let mut failed = Vec::new();
        for p in paths {
            match trash::delete(&p) {
                Ok(_) => succeeded.push(p),
                Err(e) => failed.push((p, e.to_string())),
            }
        }
        BatchOpResult { succeeded, failed }
    })
    .await
    .map_err(|e| format!("trash_files failed: {e}"))
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

#[tauri::command]
pub async fn rename_file(path: String, new_name: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let clean = new_name.trim().trim_end_matches(['.', ' ']);
        if clean.is_empty()
            || clean == "."
            || clean == ".."
            || clean.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
            || is_windows_reserved_name(clean)
        {
            return Err("Invalid file name.".to_string());
        }
        let src = PathBuf::from(&path);
        let parent = src
            .parent()
            .ok_or_else(|| "Cannot determine parent directory".to_string())?;
        let dst = parent.join(clean);
        if dst == src {
            return Ok(path);
        }
        if dst.exists() && !src.to_string_lossy().eq_ignore_ascii_case(&dst.to_string_lossy()) {
            return Err(format!("A file named '{clean}' already exists."));
        }
        std::fs::rename(&src, &dst).map_err(|e| format!("Rename failed: {e}"))?;
        Ok(dst.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| format!("rename_file task failed: {e}"))?
}

#[tauri::command]
pub async fn move_files(paths: Vec<String>, target_dir: String) -> Result<BatchOpResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let target = PathBuf::from(&target_dir);
        if !target.is_dir() {
            return Err(format!("Target folder does not exist: {target_dir}"));
        }
        let mut succeeded = Vec::new();
        let mut failed = Vec::new();
        for p in paths {
            let src = PathBuf::from(&p);
            let Some(name) = src.file_name() else {
                failed.push((p, "Invalid source path".to_string()));
                continue;
            };
            let mut dst = target.join(name);
            if dst == src {
                succeeded.push(p);
                continue;
            }
            if dst.exists() {
                // Find unique name rather than overwriting silently
                let stem = src
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file");
                let ext = src.extension().and_then(|s| s.to_str()).unwrap_or("");
                let mut idx = 1u32;
                loop {
                    let cand = if ext.is_empty() {
                        format!("{stem}_{idx}")
                    } else {
                        format!("{stem}_{idx}.{ext}")
                    };
                    let try_dst = target.join(cand);
                    if !try_dst.exists() {
                        dst = try_dst;
                        break;
                    }
                    idx += 1;
                }
            }
            match std::fs::rename(&src, &dst) {
                Ok(_) => succeeded.push(dst.to_string_lossy().to_string()),
                Err(_) => {
                    // Cross-volume move: copy + remove (clean up dst if remove fails so no duplicate remains)
                    match std::fs::copy(&src, &dst) {
                        Ok(_) => match std::fs::remove_file(&src) {
                            Ok(_) => succeeded.push(dst.to_string_lossy().to_string()),
                            Err(e) => {
                                let _ = std::fs::remove_file(&dst);
                                failed.push((p, e.to_string()));
                            }
                        },
                        Err(e) => failed.push((p, e.to_string())),
                    }
                }
            }
        }
        Ok(BatchOpResult { succeeded, failed })
    })
    .await
    .map_err(|e| format!("move_files task failed: {e}"))?
}
