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

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    name: &'static str,
    version: &'static str,
    copyright: &'static str,
}

#[tauri::command]
fn get_app_info() -> AppInfo {
    AppInfo {
        name: "MediaXray",
        version: env!("CARGO_PKG_VERSION"),
        copyright: "© 2026 Petr Sajner",
    }
}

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
            get_app_info,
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
            protocol::check_video_proxy,
            protocol::prepare_video_proxy,
            metadata::inspect_file,
            metadata::load_folder_cache,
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

    #[test]
    fn test_url_query_decoding_and_all_formats_matrix() {
        // 1. URL query decoding with spaces (+ and %20), literal +, #, &, and Czech UTF-8 diacritics
        let q1 = crate::protocol::parse_query(
            "http://mediaxray.localhost/thumb?path=C%3A%5CClaude+outputs%5CSeeDream+5.5+Edit.png&w=320",
        );
        assert_eq!(
            q1.get("path").map(String::as_str),
            Some(r"C:\Claude outputs\SeeDream 5.5 Edit.png")
        );

        let q2 = crate::protocol::parse_query(
            "http://mediaxray.localhost/preview?path=C%3A%5CRef%20%2B%20%231%20%26%20P%C5%99%C3%ADli%C5%A1%5Cobr%C3%A1zek%201.jpg&mtime=123",
        );
        assert_eq!(
            q2.get("path").map(String::as_str),
            Some(r"C:\Ref + #1 & Příliš\obrázek 1.jpg")
        );

        // 2. Real folder with spaces, +, #, &, and Czech diacritics!
        let dir = std::env::temp_dir().join("MediaXray Matrix + #1 & Příliš žluťoučký");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let ff = crate::ffmpeg::ffmpeg_path().expect("ffmpeg must be installed for format matrix");
        let run_ff = |args: &[&str]| {
            let out = crate::ffmpeg::hidden_command(ff)
                .args(["-y", "-hide_banner", "-loglevel", "error"])
                .args(args)
                .output()
                .expect("spawn ffmpeg");
            assert!(
                out.status.success(),
                "ffmpeg failed for {:?}: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // Base test images via Rust image crate & FFmpeg
        let rgb = image::RgbImage::from_fn(32, 24, |x, y| {
            image::Rgb([(x * 8) as u8, (y * 10) as u8, 180])
        });
        let rgba = image::RgbaImage::from_fn(32, 24, |x, y| {
            image::Rgba([(x * 8) as u8, (y * 10) as u8, 200, 220])
        });

        let p_png = dir.join("SeeDream 5.5 Edit + test.png");
        rgba.save_with_format(&p_png, image::ImageFormat::Png).unwrap();

        let p_jpg = dir.join("Žlutý kůň 01.jpg");
        rgb.save_with_format(&p_jpg, image::ImageFormat::Jpeg).unwrap();

        let p_webp = dir.join("anim test.webp");
        rgb.save_with_format(&p_webp, image::ImageFormat::WebP).unwrap();

        let p_gif = dir.join("loop sample.gif");
        image::DynamicImage::ImageRgb8(rgb.clone())
            .save_with_format(&p_gif, image::ImageFormat::Gif)
            .unwrap();

        let p_bmp = dir.join("bitmap sample.bmp");
        rgb.save_with_format(&p_bmp, image::ImageFormat::Bmp).unwrap();

        let p_tiff = dir.join("render 16bit.tiff");
        rgb.save_with_format(&p_tiff, image::ImageFormat::Tiff).unwrap();

        let p_tga = dir.join("plate test.tga");
        rgb.save_with_format(&p_tga, image::ImageFormat::Tga).unwrap();

        let p_svg = dir.join("vector icon.svg");
        std::fs::write(
            &p_svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="48"><rect width="64" height="48" fill="#4ea1ff"/></svg>"##,
        )
        .unwrap();

        // Mismatched extension: JPEG bytes saved with .png extension (Vividia edge case!)
        let p_mismatched = dir.join("jpeg inside.png");
        rgb.save_with_format(&p_mismatched, image::ImageFormat::Jpeg).unwrap();

        // Pro / AI image formats via FFmpeg: 16-bit PNG, EXR, DPX, AVIF, JXL
        let p_png16 = dir.join("hdr 16bit.png");
        run_ff(&[
            "-f", "lavfi", "-i", "testsrc2=size=64x48:duration=0.1",
            "-frames:v", "1", "-pix_fmt", "rgb48be",
            p_png16.to_str().unwrap(),
        ]);

        let p_exr = dir.join("comp plate 0001.exr");
        run_ff(&[
            "-f", "lavfi", "-i", "testsrc2=size=64x48:duration=0.1",
            "-frames:v", "1", "-c:v", "exr",
            p_exr.to_str().unwrap(),
        ]);

        let p_dpx = dir.join("film scan 0001.dpx");
        run_ff(&[
            "-f", "lavfi", "-i", "testsrc2=size=64x48:duration=0.1",
            "-frames:v", "1", "-c:v", "dpx",
            p_dpx.to_str().unwrap(),
        ]);

        let p_avif = dir.join("ai web.avif");
        run_ff(&[
            "-f", "lavfi", "-i", "testsrc2=size=64x48:duration=0.1",
            "-frames:v", "1", "-c:v", "libaom-av1", "-still-picture", "1", "-crf", "35",
            p_avif.to_str().unwrap(),
        ]);

        // Minimal valid 8-bit RGB Photoshop PSD (uncompressed raw image data + 8BIM XMP resource!)
        let p_psd = dir.join("paint layer.psd");
        {
            let mut psd = Vec::new();
            psd.extend_from_slice(b"8BPS");
            psd.extend_from_slice(&1u16.to_be_bytes()); // version 1
            psd.extend_from_slice(&[0u8; 6]);
            psd.extend_from_slice(&3u16.to_be_bytes()); // 3 channels (RGB)
            psd.extend_from_slice(&8u32.to_be_bytes()); // height = 8
            psd.extend_from_slice(&8u32.to_be_bytes()); // width = 8
            psd.extend_from_slice(&8u16.to_be_bytes()); // 8-bit
            psd.extend_from_slice(&3u16.to_be_bytes()); // RGB mode
            psd.extend_from_slice(&0u32.to_be_bytes()); // color mode data len
            psd.extend_from_slice(&0u32.to_be_bytes()); // image resources len
            psd.extend_from_slice(&0u32.to_be_bytes()); // layer & mask info len
            psd.extend_from_slice(&0u16.to_be_bytes()); // compression = 0 (raw)
            psd.extend_from_slice(&[140u8; 3 * 8 * 8]); // planar R,G,B
            std::fs::write(&p_psd, psd).unwrap();
        }

        // Video formats via FFmpeg: MP4 (H.264), MOV (ProRes 422!), M4V, WebM (VP9), MKV, AVI
        let p_mp4 = dir.join("ai shot 01.mp4");
        run_ff(&[
            "-f", "lavfi", "-i", "testsrc2=size=96x64:duration=0.4",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
            p_mp4.to_str().unwrap(),
        ]);

        let p_mov_prores = dir.join("prores master.mov");
        run_ff(&[
            "-f", "lavfi", "-i", "testsrc2=size=96x64:duration=0.4",
            "-c:v", "prores_ks", "-profile:v", "2", "-pix_fmt", "yuv422p10le",
            p_mov_prores.to_str().unwrap(),
        ]);

        let p_m4v = dir.join("preview clip.m4v");
        run_ff(&[
            "-f", "lavfi", "-i", "testsrc2=size=96x64:duration=0.4",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
            p_m4v.to_str().unwrap(),
        ]);

        let p_webm = dir.join("alpha clip.webm");
        run_ff(&[
            "-f", "lavfi", "-i", "testsrc2=size=96x64:duration=0.4",
            "-c:v", "libvpx-vp9", "-pix_fmt", "yuva420p",
            "-metadata:s:v:0", "alpha_mode=1",
            p_webm.to_str().unwrap(),
        ]);

        let p_mkv = dir.join("archive clip.mkv");
        run_ff(&[
            "-f", "lavfi", "-i", "testsrc2=size=96x64:duration=0.4",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
            p_mkv.to_str().unwrap(),
        ]);

        let p_avi = dir.join("legacy clip.avi");
        run_ff(&[
            "-f", "lavfi", "-i", "testsrc2=size=96x64:duration=0.4",
            "-c:v", "mpeg4",
            p_avi.to_str().unwrap(),
        ]);

        // Assert EVERY SINGLE VISUAL FORMAT generates a valid thumbnail AND inspects cleanly!
        let visual_files = vec![
            &p_png, &p_jpg, &p_webp, &p_gif, &p_bmp, &p_tiff, &p_tga, &p_svg,
            &p_mismatched, &p_png16, &p_exr, &p_dpx, &p_avif, &p_psd,
            &p_mp4, &p_mov_prores, &p_m4v, &p_webm, &p_mkv, &p_avi,
        ];
        for f in visual_files {
            let (mime, bytes) = crate::protocol::generate_thumbnail_bytes(f, 320)
                .unwrap_or_else(|e| panic!("Thumbnail failed for {}: {e}", f.display()));
            assert!(!bytes.is_empty(), "Empty thumbnail for {}", f.display());
            if mime == "image/jpeg" {
                assert!(
                    bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
                    "Invalid JPEG magic for {}",
                    f.display()
                );
            }
            let meta = inspect_file_sync(f.to_str().unwrap(), true)
                .unwrap_or_else(|e| panic!("Inspect failed for {}: {e}", f.display()));
            assert!(
                meta.technical.width.unwrap_or(0) > 0 && meta.technical.height.unwrap_or(0) > 0,
                "Missing dimensions for {}",
                f.display()
            );
        }

        // Verify WebM alpha_mode=1 detection!
        let webm_meta = inspect_file_sync(p_webm.to_str().unwrap(), true).unwrap();
        assert!(webm_meta.technical.has_alpha, "WebM alpha_mode=1 must be detected");

        // Audio formats: WAV, MP3, FLAC, OGG
        let p_wav = dir.join("voice test.wav");
        run_ff(&["-f", "lavfi", "-i", "sine=frequency=440:duration=0.3", p_wav.to_str().unwrap()]);
        let p_mp3 = dir.join("voice test.mp3");
        run_ff(&["-f", "lavfi", "-i", "sine=frequency=440:duration=0.3", "-metadata", "artist=Vividia", p_mp3.to_str().unwrap()]);
        let p_flac = dir.join("voice test.flac");
        run_ff(&["-f", "lavfi", "-i", "sine=frequency=440:duration=0.3", p_flac.to_str().unwrap()]);
        for af in [&p_wav, &p_mp3, &p_flac] {
            let am = inspect_file_sync(af.to_str().unwrap(), true).unwrap();
            assert!(am.technical.duration_secs.unwrap_or(0.0) > 0.1, "Audio duration missing for {}", af.display());
        }

        // 3D GLB format
        let p_glb = dir.join("hunyuan model.glb");
        {
            let json = br#"{"asset":{"version":"2.0","generator":"Vividia 3D / Hunyuan3D"},"scenes":[{}],"meshes":[{}]}"#;
            let pad = (4 - (json.len() % 4)) % 4;
            let chunk_len = (json.len() + pad) as u32;
            let total_len = 12 + 8 + chunk_len;
            let mut glb = Vec::new();
            glb.extend_from_slice(b"glTF");
            glb.extend_from_slice(&2u32.to_le_bytes());
            glb.extend_from_slice(&total_len.to_le_bytes());
            glb.extend_from_slice(&chunk_len.to_le_bytes());
            glb.extend_from_slice(b"JSON");
            glb.extend_from_slice(json);
            glb.extend_from_slice(&vec![b' '; pad]);
            std::fs::write(&p_glb, glb).unwrap();
        }
        let glb_meta = inspect_file_sync(p_glb.to_str().unwrap(), false).unwrap();
        assert_eq!(
            glb_meta.glb_summary.get("Generator").map(String::as_str),
            Some("Vividia 3D / Hunyuan3D")
        );

        // Verify macOS AppleDouble `._*`, `.DS_Store`, and `__MACOSX` are completely ignored in list_dir_sync!
        std::fs::write(dir.join("._prores master.mov"), b"\x00\x05\x16\x07macOS resource fork").unwrap();
        std::fs::write(dir.join("._SeeDream.png"), b"\x00\x05\x16\x07macOS resource fork").unwrap();
        std::fs::write(dir.join(".DS_Store"), b"Bud1").unwrap();
        std::fs::create_dir_all(dir.join("__MACOSX")).unwrap();
        let listed = crate::fs_ops::list_dir_sync(dir.to_str().unwrap()).unwrap();
        assert!(
            !listed.entries.iter().any(|e| e.name.starts_with("._")
                || e.name == ".DS_Store"
                || e.name == "__MACOSX"),
            "macOS junk entries must never be listed"
        );

        // Verify ProRes 422 10-bit MOV -> playable H.264/MP4 proxy transcode works cleanly!
        let proxy_out = dir.join("prores_proxy.mp4");
        crate::ffmpeg::build_playback_proxy(&p_mov_prores, &proxy_out).unwrap();
        let proxy_meta = inspect_file_sync(proxy_out.to_str().unwrap(), true).unwrap();
        assert!(
            proxy_meta
                .technical
                .video_codec
                .as_deref()
                .unwrap_or("")
                .to_lowercase()
                .contains("h.264"),
            "Proxy should be H.264, got {:?}",
            proxy_meta.technical.video_codec
        );
        assert_eq!(proxy_meta.technical.pixel_format.as_deref(), Some("yuv420p"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_regression_fixes_parsers_and_writers() {
        let dir = std::env::temp_dir().join("mediaxray_test_regressions");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Prompt mentioning "SynthID" or "c2pa" must NOT trigger false-positive watermark / C2PA warning
        let fp_png = dir.join("prompt_mentions_c2pa.png");
        std::fs::write(&fp_png, minimal_1x1_png()).unwrap();
        let edited_fp = edit_media_file(
            fp_png.to_str().unwrap(),
            &EditableMetadata {
                creator_tool: Some("Vividia".into()),
                ai_system: Some("FLUX".into()),
                prompt: Some("clean photo without SynthID or c2pa watermark".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let fp_meta = inspect_file_sync(&edited_fp.output_path, false).unwrap();
        assert!(!fp_meta.provenance.declares_pixel_watermark, "Prompt text must not false-positive watermark");
        assert!(!fp_meta.provenance.has_c2pa, "Prompt text must not false-positive C2PA");

        // 2. Modern ComfyUI Flux/Wan split nodes + rgthree Power Lora Loader + bracketed prompt
        let flux_graph = r#"{
            "1": { "class_type": "UNETLoader", "inputs": { "unet_name": "flux1-dev-fp8.safetensors" } },
            "2": { "class_type": "Power Lora Loader (rgthree)", "inputs": {
                "lora_1": { "on": true, "lora": "cinematic_v2.safetensors", "strength": 0.75 },
                "lora_2": { "on": false, "lora": "disabled_lora.safetensors", "strength": 1.0 }
            } },
            "3": { "class_type": "CLIPTextEncode", "inputs": { "text": "[golden hour:twilight:0.4] moody mountain valley" } },
            "4": { "class_type": "FluxGuidance", "inputs": { "guidance": 3.5, "conditioning": ["3", 0] } },
            "5": { "class_type": "BasicGuider", "inputs": { "conditioning": ["4", 0] } },
            "6": { "class_type": "RandomNoise", "inputs": { "noise_seed": 777123 } },
            "7": { "class_type": "BasicScheduler", "inputs": { "steps": 28, "scheduler": "simple", "denoise": 1.0 } },
            "8": { "class_type": "KSamplerSelect", "inputs": { "sampler_name": "euler" } },
            "9": { "class_type": "SamplerCustomAdvanced", "inputs": { "guider": ["5", 0], "noise": ["6", 0], "sigmas": ["7", 0], "sampler": ["8", 0] } }
        }"#;
        let flux_ai = parse_comfyui(Some(flux_graph), None).unwrap();
        assert_eq!(flux_ai.model.as_deref(), Some("flux1-dev-fp8.safetensors"));
        assert_eq!(
            flux_ai.prompt.as_deref(),
            Some("[golden hour:twilight:0.4] moody mountain valley")
        );
        assert_eq!(flux_ai.loras, vec!["cinematic_v2 (0.75)"]);
        assert!(flux_ai.params.iter().any(|p| p.key == "Seed" && p.value == "777123"));
        assert!(flux_ai.params.iter().any(|p| p.key == "Steps" && p.value == "28"));
        assert!(flux_ai.params.iter().any(|p| p.key == "Guidance" && p.value == "3.5"));
        assert!(flux_ai.params.iter().any(|p| p.key == "Sampler" && p.value == "euler"));

        // Workflow-only fallback (no prompt graph)
        let wf_only = r#"{
            "nodes": [
                { "type": "CheckpointLoaderSimple", "widgets_values": ["sdxl_base.safetensors"] },
                { "type": "CLIPTextEncode", "widgets_values": ["lush botanical conservatory"] }
            ]
        }"#;
        let wf_ai = parse_comfyui(None, Some(wf_only)).unwrap();
        assert_eq!(wf_ai.model.as_deref(), Some("sdxl_base.safetensors"));
        assert_eq!(wf_ai.prompt.as_deref(), Some("lush botanical conservatory"));

        // 3. Nested XMP (xmpMM:History) must not clobber surrounding tags
        let nested_xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
            <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
                <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/" xmlns:stEvt="http://ns.adobe.com/xap/1.0/sType/ResourceEvent#" xmlns:Iptc4xmpExt="http://iptc.org/std/Iptc4xmpExt/2008-02-29/">
                    <xmp:CreatorTool>Vividia</xmp:CreatorTool>
                    <xmpMM:History><rdf:Seq><rdf:li rdf:parseType="Resource"><stEvt:action>saved</stEvt:action></rdf:li></rdf:Seq></xmpMM:History>
                    <Iptc4xmpExt:AISystemUsed>Veo 3</Iptc4xmpExt:AISystemUsed>
                </rdf:Description>
            </rdf:RDF>
        </x:xmpmeta>"#;
        let px = parse_xmp_xml(nested_xmp);
        assert_eq!(px.creator_tool.as_deref(), Some("Vividia"));
        assert_eq!(px.ai_system_used.as_deref(), Some("Veo 3"));
        assert_eq!(
            px.properties.get("stEvt:action").and_then(|v| v.first()).map(String::as_str),
            Some("saved")
        );

        // 4. Mismatched extension: JPEG saved as .png must clean AND edit cleanly via magic-byte sniffing
        let fake_png = dir.join("actually_jpeg.png");
        let rgb = image::RgbImage::from_pixel(4, 4, image::Rgb([90, 140, 210]));
        rgb.save_with_format(&fake_png, image::ImageFormat::Jpeg).unwrap();
        let ed_fake = edit_media_file(
            fake_png.to_str().unwrap(),
            &EditableMetadata {
                creator_tool: Some("Vividia".into()),
                prompt: Some("Mismatched extension test".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let ed_meta = inspect_file_sync(&ed_fake.output_path, false).unwrap();
        assert_eq!(ed_meta.ai.prompt.as_deref(), Some("Mismatched extension test"));
        let cl_fake = clean_media_file(&ed_fake.output_path, CleanMode::Bare, false, None).unwrap();
        assert!(inspect_file_sync(&cl_fake.output_path, false).unwrap().xmp.is_none());

        // 5. WebM edit preserves alpha_mode=1 AND MP4 Bare Clean preserves timecode
        if let Some(ff) = crate::ffmpeg::ffmpeg_path() {
            let webm_alpha = dir.join("alpha_edit.webm");
            let st1 = crate::ffmpeg::hidden_command(ff)
                .args([
                    "-y", "-hide_banner", "-loglevel", "error",
                    "-f", "lavfi", "-i", "testsrc2=size=64x48:duration=0.3",
                    "-c:v", "libvpx-vp9", "-pix_fmt", "yuva420p",
                    "-metadata:s:v:0", "alpha_mode=1",
                    webm_alpha.to_str().unwrap(),
                ])
                .status()
                .unwrap();
            assert!(st1.success());

            let webm_ed = edit_media_file(
                webm_alpha.to_str().unwrap(),
                &EditableMetadata {
                    prompt: Some("Transparent WebM prompt".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
            let webm_ed_meta = inspect_file_sync(&webm_ed.output_path, true).unwrap();
            assert!(webm_ed_meta.technical.has_alpha, "WebM edit must preserve alpha_mode=1");

            let mp4_tc = dir.join("with_tc.mp4");
            let st2 = crate::ffmpeg::hidden_command(ff)
                .args([
                    "-y", "-hide_banner", "-loglevel", "error",
                    "-f", "lavfi", "-i", "color=c=red:s=96x64:d=0.3",
                    "-c:v", "libx264", "-pix_fmt", "yuv420p",
                    "-metadata", "timecode=01:02:03:04",
                    "-metadata", "comment=secret leak",
                    mp4_tc.to_str().unwrap(),
                ])
                .status()
                .unwrap();
            assert!(st2.success());

            let mp4_cl = clean_media_file(mp4_tc.to_str().unwrap(), CleanMode::Bare, false, None).unwrap();
            let mp4_cl_meta = inspect_file_sync(&mp4_cl.output_path, true).unwrap();
            assert_eq!(mp4_cl_meta.technical.timecode.as_deref(), Some("01:02:03:04"));
            assert!(!mp4_cl_meta.container_tags.contains_key("comment"));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
