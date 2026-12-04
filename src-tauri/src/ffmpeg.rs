use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    OnceLock,
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static FFMPEG_BIN: OnceLock<Option<PathBuf>> = OnceLock::new();
static FFPROBE_BIN: OnceLock<Option<PathBuf>> = OnceLock::new();
static PROXY_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn find_binary(name: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    // Check next to executable first (supports standalone bundled ffmpeg/ffprobe sidecars & resources!)
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            for candidate in [
                dir.join(&exe_name),
                dir.join("bin").join(&exe_name),
                dir.join("resources").join(&exe_name),
                dir.join("resources").join("bin").join(&exe_name),
            ] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    if let Ok(path_var) = std::env::var("PATH") {
        for part in std::env::split_paths(&path_var) {
            let cand = part.join(&exe_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    #[cfg(windows)]
    {
        for dir in [
            r"C:\Program Files\ffmpeg\bin",
            r"C:\ffmpeg\bin",
            r"C:\ProgramData\chocolatey\bin",
        ] {
            let cand = Path::new(dir).join(&exe_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    None
}

pub fn ffmpeg_path() -> Option<&'static PathBuf> {
    FFMPEG_BIN.get_or_init(|| find_binary("ffmpeg")).as_ref()
}

pub fn ffprobe_path() -> Option<&'static PathBuf> {
    FFPROBE_BIN.get_or_init(|| find_binary("ffprobe")).as_ref()
}

pub fn hidden_command(bin: &Path) -> Command {
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FfmpegToolsStatus {
    pub ffmpeg: Option<String>,
    pub ffprobe: Option<String>,
}

#[tauri::command]
pub fn get_tools_status() -> FfmpegToolsStatus {
    FfmpegToolsStatus {
        ffmpeg: ffmpeg_path().map(|p| p.to_string_lossy().to_string()),
        ffprobe: ffprobe_path().map(|p| p.to_string_lossy().to_string()),
    }
}

/// Run ffprobe and return parsed JSON value (`format`, `streams`, `chapters`).
pub fn ffprobe_json(path: &Path) -> Result<serde_json::Value, String> {
    let bin = ffprobe_path().ok_or_else(|| "ffprobe not found in PATH".to_string())?;
    let out = hidden_command(bin)
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-show_chapters",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("Failed to spawn ffprobe: {e}"))?;

    if !out.status.success() {
        return Err(format!("ffprobe exited with status {}", out.status));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("Invalid ffprobe JSON: {e}"))
}

/// Probe only duration in seconds quickly using ffprobe.
pub fn ffprobe_duration(path: &Path) -> Option<f64> {
    let bin = ffprobe_path()?;
    let out = hidden_command(bin)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0)
}

/// Extract a single frame (or decode any pro/AI image format: EXR, DPX, PSD, TIFF, HEIC, AVIF, JXL, WebP, ProRes, etc.)
/// as clean full-range JPEG bytes via FFmpeg.
pub fn extract_jpeg_frame(
    path: &Path,
    seek_secs: Option<f64>,
    max_dim: u32,
    is_exr_hdr: bool,
) -> Result<Vec<u8>, String> {
    let bin = ffmpeg_path().ok_or_else(|| "ffmpeg not found in PATH".to_string())?;
    let mut cmd = hidden_command(bin);
    cmd.args(["-hide_banner", "-loglevel", "error"]);
    if is_exr_hdr {
        // Apply sRGB gamma transfer for scene-linear EXR so HDR renders display cleanly instead of dark
        cmd.args(["-apply_trc", "iec61966_2_1"]);
    }
    if let Some(t) = seek_secs {
        if t > 0.01 {
            cmd.args(["-ss", &format!("{t:.3}")]);
        }
    }
    cmd.arg("-i").arg(path);
    // Explicitly convert to yuvj420p so 10/12/16-bit, float32 EXR, ProRes 4444, RGBA, CMYK, and odd dimensions all encode reliably to MJPEG
    let vf = format!(
        "scale='min({max_dim},iw)':'min({max_dim},ih)':force_original_aspect_ratio=decrease,format=yuvj420p"
    );
    cmd.args([
        "-map",
        "0:v:0",
        "-frames:v",
        "1",
        "-vf",
        &vf,
        "-strict",
        "-1",
        "-q:v",
        "4",
        "-f",
        "image2pipe",
        "-vcodec",
        "mjpeg",
        "pipe:1",
    ]);

    let out = cmd
        .output()
        .map_err(|e| format!("Failed to run ffmpeg: {e}"))?;

    if !out.status.success() || out.stdout.is_empty() {
        if seek_secs.unwrap_or(0.0) > 0.01 || is_exr_hdr {
            return extract_jpeg_frame(path, None, max_dim, false);
        }
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("ffmpeg decode failed: {}", err.trim()));
    }
    Ok(out.stdout)
}

/// Fast on-demand H.264/MP4 playback proxy for pro codecs WebView2 cannot decode natively
/// (Apple ProRes 422/4444, DNxHR/DNxHD, 10-bit HEVC, MKV, AVI, etc.).
pub fn build_playback_proxy(src: &Path, dst: &Path) -> Result<(), String> {
    let bin = ffmpeg_path().ok_or_else(|| "ffmpeg not found in PATH".to_string())?;
    let seq = PROXY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dst.with_extension(format!("mp4.{}.{}.tmp", std::process::id(), seq));
    let vf = "scale='min(1920,iw)':'min(1920,ih)':force_original_aspect_ratio=decrease,pad=ceil(iw/2)*2:ceil(ih/2)*2,format=yuv420p";

    let out = hidden_command(bin)
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(src)
        .args([
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-vf",
            vf,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "20",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(&tmp)
        .output()
        .map_err(|e| format!("Failed to spawn ffmpeg for playback proxy: {e}"))?;

    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "Playback proxy transcode failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    if dst.exists() {
        let _ = std::fs::remove_file(dst);
    }
    std::fs::rename(&tmp, dst).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Failed to finalize playback proxy: {e}")
    })
}
