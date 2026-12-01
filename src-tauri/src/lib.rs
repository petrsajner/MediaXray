pub mod ffmpeg;
pub mod formats;
pub mod fs_ops;
pub mod metadata;
pub mod protocol;
pub mod state;
pub mod watcher;

use metadata::MetadataCacheState;
use tauri::{Emitter, Manager};
use watcher::FolderWatcherState;

#[tauri::command]
fn get_protocol_base() -> String {
    if cfg!(windows) {
        "http://mediaxray.localhost".to_string()
    } else {
        "mediaxray://localhost".to_string()
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(FolderWatcherState::new())
        .manage(MetadataCacheState::new())
        .register_asynchronous_uri_scheme_protocol("mediaxray", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            protocol::handle_media_protocol(app, request, responder);
        })
        .setup(|app| {
            // Forward OS folder/file drag-drop events to frontend cleanly
            if let Some(win) = app.get_webview_window("main") {
                let win_emit = win.clone();
                win.on_window_event(move |event| {
                    if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) =
                        event
                    {
                        let list: Vec<String> = paths
                            .iter()
                            .map(|p| p.to_string_lossy().to_string())
                            .collect();
                        let _ = win_emit.emit("os-drop", list);
                    }
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_protocol_base,
            state::load_app_state,
            state::save_app_state,
            fs_ops::list_drives,
            fs_ops::get_default_folders,
            fs_ops::list_dir,
            fs_ops::list_dir_recursive,
            fs_ops::pick_folder,
            fs_ops::pick_save_file,
            fs_ops::trash_files,
            fs_ops::rename_file,
            fs_ops::move_files,
            watcher::watch_folder,
            ffmpeg::get_tools_status,
            protocol::clear_media_cache,
            metadata::inspect_file,
            metadata::scan_badges,
            metadata::clean_metadata_batch,
            metadata::edit_file_metadata,
            metadata::export_metadata,
            metadata::save_text_file,
        ])
        .run(tauri::generate_context!())
        .expect("error while running MediaXray");
}

#[cfg(test)]
mod tests {
    use crate::metadata::ai_parsers::{analyze_provenance, parse_a1111_parameters, parse_comfyui, parse_xmp_ai};
    use crate::metadata::png::parse_png_bytes;
    use crate::metadata::writer::{clean_media_file, edit_media_file, CleanMode};
    use crate::metadata::xmp::{build_xmp_packet, parse_xmp_xml, EditableMetadata};
    use crate::metadata::inspect_file_sync;

    fn minimal_1x1_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([20, 120, 220, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn test_vividia_xmp_roundtrip_and_clean() {
        let dir = std::env::temp_dir().join("mediaxray_test_xmp");
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("sample.png");
        std::fs::write(&src, minimal_1x1_png()).unwrap();

        let editable = EditableMetadata {
            creator_tool: Some("Vividia".into()),
            ai_system: Some("FLUX 3 Pro".into()),
            ai_version: Some("v1.0".into()),
            prompt: Some("Cinematic alpine sunrise over glass lake".into()),
            negative_prompt: Some("blurry, watermark".into()),
            digital_source_type: Some("trainedAlgorithmicMedia".into()),
            description: None,
            author: None,
            custom_fields: vec![
                ("Style".into(), "Fairytale Cinema 3D (Full)".into()),
                ("Seed".into(), "4291823".into()),
                ("Steps".into(), "28".into()),
            ],
        };

        let edited = edit_media_file(src.to_str().unwrap(), &editable, false).unwrap();
        let meta = inspect_file_sync(&edited.output_path, false).unwrap();
        assert!(meta.ai.detected);
        assert_eq!(meta.ai.source.as_deref(), Some("Vividia"));
        assert_eq!(meta.ai.model.as_deref(), Some("FLUX 3 Pro"));
        assert_eq!(
            meta.ai.prompt.as_deref(),
            Some("Cinematic alpine sunrise over glass lake")
        );
        assert_eq!(meta.ai.negative_prompt.as_deref(), Some("blurry, watermark"));
        assert!(meta.ai.params.iter().any(|p| p.key == "Style" && p.value.contains("Full")));

        // Bare clean removes all XMP/text metadata losslessly
        let cleaned = clean_media_file(&edited.output_path, CleanMode::Bare, false, None).unwrap();
        let clean_meta = inspect_file_sync(&cleaned.output_path, false).unwrap();
        assert!(!clean_meta.ai.detected);
        assert!(clean_meta.xmp.is_none());
        assert_eq!(clean_meta.technical.width, Some(1));
        assert_eq!(clean_meta.technical.height, Some(1));

        // Verify PNG is still valid & decodable
        let raw_clean = std::fs::read(&cleaned.output_path).unwrap();
        assert!(parse_png_bytes(&raw_clean).is_some());
        assert!(image::load_from_memory(&raw_clean).is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_a1111_and_comfyui_and_synthid_parsers() {
        let a1111 = "golden hour portrait <lora:film_grain:0.65>\nNegative prompt: ugly, deformed\nSteps: 30, Sampler: DPM++ 2M Karras, CFG scale: 7, Seed: 123456, Size: 1024x1024, Model: juggernautXL";
        let ai = parse_a1111_parameters(a1111).unwrap();
        assert_eq!(ai.model.as_deref(), Some("juggernautXL"));
        assert_eq!(ai.negative_prompt.as_deref(), Some("ugly, deformed"));
        assert_eq!(ai.loras, vec!["film_grain (0.65)"]);

        let comfy = r#"{
            "3": { "class_type": "KSampler", "inputs": { "seed": 999, "steps": 24, "cfg": 5.5, "sampler_name": "euler", "scheduler": "normal", "positive": ["6", 0], "negative": ["7", 0] } },
            "4": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "flux1-dev.safetensors" } },
            "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "dramatic cyberpunk rain" } },
            "7": { "class_type": "CLIPTextEncode", "inputs": { "text": "lowres" } }
        }"#;
        let cai = parse_comfyui(Some(comfy), None).unwrap();
        assert_eq!(cai.source.as_deref(), Some("ComfyUI"));
        assert_eq!(cai.prompt.as_deref(), Some("dramatic cyberpunk rain"));
        assert_eq!(cai.negative_prompt.as_deref(), Some("lowres"));
        assert_eq!(cai.model.as_deref(), Some("flux1-dev.safetensors"));

        let prov = analyze_provenance(&[b"c2pa.actions SynthID log_id=abc123"], true);
        assert!(prov.has_c2pa);
        assert!(prov.declares_pixel_watermark);
        assert!(prov.watermark_markers.iter().any(|m| m == "SynthID"));
        assert!(prov.provider_leaks.iter().any(|m| m == "log_id"));

        // Verify XMP packet builder + XML parser
        let xmp = build_xmp_packet(&EditableMetadata {
            creator_tool: Some("GIS Studio".into()),
            ai_system: Some("Veo 3".into()),
            prompt: Some("Drone shot".into()),
            ..Default::default()
        });
        let px = parse_xmp_xml(&xmp);
        let xai = parse_xmp_ai(&px).unwrap();
        assert_eq!(xai.source.as_deref(), Some("GIS Studio"));
        assert_eq!(xai.model.as_deref(), Some("Veo 3"));
    }

    #[test]
    fn test_jpeg_webp_gif_svg_and_keep_xmp_sanitizer() {
        let dir = std::env::temp_dir().join("mediaxray_test_formats");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);

        let editable = EditableMetadata {
            creator_tool: Some("Vividia".into()),
            ai_system: Some("Kling 2.1".into()),
            prompt: Some("Neon skyline reflection".into()),
            digital_source_type: Some("trainedAlgorithmicMedia".into()),
            ..Default::default()
        };

        // 1. JPEG roundtrip + KeepXmp + Bare clean
        let jpg_path = dir.join("test.jpg");
        let img = image::RgbImage::from_pixel(4, 4, image::Rgb([120, 80, 200]));
        img.save_with_format(&jpg_path, image::ImageFormat::Jpeg).unwrap();
        let jpg_ed = edit_media_file(jpg_path.to_str().unwrap(), &editable, false).unwrap();
        let jpg_meta = inspect_file_sync(&jpg_ed.output_path, false).unwrap();
        assert_eq!(jpg_meta.ai.source.as_deref(), Some("Vividia"));
        assert_eq!(jpg_meta.ai.prompt.as_deref(), Some("Neon skyline reflection"));
        let jpg_keep = clean_media_file(
            &jpg_ed.output_path,
            CleanMode::KeepXmp,
            false,
            jpg_meta.xmp.as_ref().map(|x| x.raw_xml.as_str()),
        )
        .unwrap();
        let jpg_keep_meta = inspect_file_sync(&jpg_keep.output_path, false).unwrap();
        assert_eq!(jpg_keep_meta.ai.source.as_deref(), Some("Vividia"));
        let jpg_bare = clean_media_file(&jpg_ed.output_path, CleanMode::Bare, false, None).unwrap();
        let jpg_bare_meta = inspect_file_sync(&jpg_bare.output_path, false).unwrap();
        assert!(jpg_bare_meta.xmp.is_none());

        // 2. WebP roundtrip + Bare clean
        let webp_path = dir.join("test.webp");
        img.save_with_format(&webp_path, image::ImageFormat::WebP).unwrap();
        let webp_ed = edit_media_file(webp_path.to_str().unwrap(), &editable, false).unwrap();
        let webp_meta = inspect_file_sync(&webp_ed.output_path, false).unwrap();
        assert_eq!(webp_meta.ai.model.as_deref(), Some("Kling 2.1"));
        let webp_bare = clean_media_file(&webp_ed.output_path, CleanMode::Bare, false, None).unwrap();
        assert!(inspect_file_sync(&webp_bare.output_path, false).unwrap().xmp.is_none());

        // 3. GIF roundtrip + Bare clean
        let gif_path = dir.join("test.gif");
        image::DynamicImage::ImageRgb8(img.clone())
            .save_with_format(&gif_path, image::ImageFormat::Gif)
            .unwrap();
        let gif_ed = edit_media_file(gif_path.to_str().unwrap(), &editable, false).unwrap();
        assert_eq!(
            inspect_file_sync(&gif_ed.output_path, false).unwrap().ai.source.as_deref(),
            Some("Vividia")
        );
        let gif_bare = clean_media_file(&gif_ed.output_path, CleanMode::Bare, false, None).unwrap();
        assert!(inspect_file_sync(&gif_bare.output_path, false).unwrap().xmp.is_none());

        // 4. SVG roundtrip + Bare clean
        let svg_path = dir.join("test.svg");
        std::fs::write(
            &svg_path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="blue"/></svg>"#,
        )
        .unwrap();
        let svg_ed = edit_media_file(svg_path.to_str().unwrap(), &editable, false).unwrap();
        assert_eq!(
            inspect_file_sync(&svg_ed.output_path, false).unwrap().ai.prompt.as_deref(),
            Some("Neon skyline reflection")
        );
        let svg_bare = clean_media_file(&svg_ed.output_path, CleanMode::Bare, false, None).unwrap();
        assert!(inspect_file_sync(&svg_bare.output_path, false).unwrap().xmp.is_none());

        // 5. Real MP4 via FFmpeg (if ffmpeg installed): XMP embed -> inspect -> KeepXmp -> Bare clean
        if let Some(ff) = crate::ffmpeg::ffmpeg_path() {
            let mp4_path = dir.join("clip.mp4");
            let status = crate::ffmpeg::hidden_command(ff)
                .args([
                    "-y", "-hide_banner", "-loglevel", "error",
                    "-f", "lavfi", "-i", "color=c=blue:s=160x90:d=0.5",
                    "-c:v", "libx264", "-pix_fmt", "yuv420p",
                    mp4_path.to_str().unwrap(),
                ])
                .status()
                .unwrap();
            assert!(status.success());

            let mp4_ed = edit_media_file(mp4_path.to_str().unwrap(), &editable, false).unwrap();
            let mp4_meta = inspect_file_sync(&mp4_ed.output_path, true).unwrap();
            assert_eq!(mp4_meta.ai.source.as_deref(), Some("Vividia"));
            assert_eq!(mp4_meta.ai.model.as_deref(), Some("Kling 2.1"));
            assert_eq!(mp4_meta.technical.width, Some(160));
            assert_eq!(mp4_meta.technical.height, Some(90));

            let mp4_keep = clean_media_file(
                &mp4_ed.output_path,
                CleanMode::KeepXmp,
                false,
                mp4_meta.xmp.as_ref().map(|x| x.raw_xml.as_str()),
            )
            .unwrap();
            let mp4_keep_meta = inspect_file_sync(&mp4_keep.output_path, true).unwrap();
            assert_eq!(mp4_keep_meta.ai.source.as_deref(), Some("Vividia"));

            let mp4_bare = clean_media_file(&mp4_ed.output_path, CleanMode::Bare, false, None).unwrap();
            let mp4_bare_meta = inspect_file_sync(&mp4_bare.output_path, true).unwrap();
            assert!(mp4_bare_meta.xmp.is_none());
            assert_eq!(mp4_bare_meta.technical.width, Some(160));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
