use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SortSpec {
    pub key: String,
    pub dir: String,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: "name".to_string(),
            dir: "asc".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppStateData {
    pub favorites: Vec<String>,
    pub expanded: Vec<String>,
    pub recent_folders: Vec<String>,
    pub cwd: Option<String>,
    pub theme: String,
    pub view: String,
    pub thumb_size: u32,
    pub sort: SortSpec,
    pub group_seq: bool,
    pub recursive: bool,
    pub media_only: bool,
    pub col_left_pct: f64,
    pub tree_height_px: f64,
    pub preview_height_pct: f64,
}

impl Default for AppStateData {
    fn default() -> Self {
        Self {
            favorites: Vec::new(),
            expanded: Vec::new(),
            recent_folders: Vec::new(),
            cwd: None,
            theme: "dark".to_string(),
            view: "grid".to_string(),
            thumb_size: 164,
            sort: SortSpec::default(),
            group_seq: false, // OFF by default so ComfyUI_00001_.png stays separate
            recursive: false,
            media_only: true,
            col_left_pct: 52.0,
            tree_height_px: 210.0,
            preview_height_pct: 42.0,
        }
    }
}

fn state_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Failed to resolve app_data_dir: {e}"))?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create app_data_dir: {e}"))?;
    Ok(dir.join("state.json"))
}

#[tauri::command]
pub fn load_app_state(app: AppHandle) -> Result<AppStateData, String> {
    let p = state_path(&app)?;
    if !p.exists() {
        return Ok(AppStateData::default());
    }
    let text = match std::fs::read_to_string(&p) {
        Ok(s) => s,
        Err(_) => return Ok(AppStateData::default()),
    };
    Ok(serde_json::from_str(&text).unwrap_or_default())
}

#[tauri::command]
pub fn save_app_state(app: AppHandle, state: AppStateData) -> Result<(), String> {
    let p = state_path(&app)?;
    let tmp = p.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(&state)
        .map_err(|e| format!("Failed to serialize state: {e}"))?;
    std::fs::write(&tmp, json).map_err(|e| format!("Failed to write state: {e}"))?;
    std::fs::rename(&tmp, &p).or_else(|_| {
        std::fs::copy(&tmp, &p)?;
        let _ = std::fs::remove_file(&tmp);
        Ok::<(), std::io::Error>(())
    }).map_err(|e| format!("Failed to commit state: {e}"))?;
    Ok(())
}
