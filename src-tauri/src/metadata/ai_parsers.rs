use crate::metadata::xmp::ParsedXmp;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

static LORA_RE: OnceLock<Regex> = OnceLock::new();

fn lora_regex() -> &'static Regex {
    LORA_RE.get_or_init(|| Regex::new(r"<lora:([^:>]+):([^>]+)>").expect("valid lora regex"))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParamItem {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvenanceReport {
    pub has_c2pa: bool,
    pub declares_pixel_watermark: bool,
    pub watermark_markers: Vec<String>,
    pub provider_leaks: Vec<String>,
    pub c2pa_summary: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSummary {
    pub detected: bool,
    pub source: Option<String>, // e.g. "Vividia", "GIS Studio", "ComfyUI", "Automatic1111", "InvokeAI", "NovelAI", "SwarmUI", "IPTC AI", "C2PA"
    pub prompt: Option<String>,
    pub negative_prompt: Option<String>,
    pub model: Option<String>,
    pub model_version: Option<String>,
    pub digital_source_type: Option<String>,
    pub document_id: Option<String>,
    pub params: Vec<ParamItem>,
    pub loras: Vec<String>,
    pub comfy_prompt_json: Option<Value>,
    pub comfy_workflow_json: Option<Value>,
}

const PIXEL_WM_MARKERS: &[&str] = &[
    "SynthID",
    "c2pa.watermarked.unbound",
    "watermarked.unbound",
];

const PROVIDER_LEAK_MARKERS: &[&str] = &[
    "log_id",
    "request_id",
    "hf-job-id",
    "Made with Google AI",
    "c2pa.actions",
    "c2pa.ingredient",
];

fn push_param(params: &mut Vec<ParamItem>, key: &str, value: impl Into<String>) {
    let val = value.into().trim().to_string();
    if val.is_empty() {
        return;
    }
    if !params.iter().any(|p| p.key.eq_ignore_ascii_case(key) && p.value == val) {
        params.push(ParamItem {
            key: key.to_string(),
            value: val,
        });
    }
}

/// Scan raw metadata blobs (C2PA, XMP, EXIF, text chunks) for pixel watermarks & provider leaks (matching Vividia's sanitize.mjs).
pub fn analyze_provenance(blobs: &[&[u8]], has_c2pa_box: bool) -> ProvenanceReport {
    let mut rep = ProvenanceReport {
        has_c2pa: has_c2pa_box,
        ..Default::default()
    };

    let mut seen_wm = std::collections::HashSet::new();
    let mut seen_leaks = std::collections::HashSet::new();
    let mut c2pa_hints = std::collections::HashSet::new();

    for blob in blobs {
        if blob.is_empty() {
            continue;
        }
        let slice = &blob[..blob.len().min(512 * 1024)];
        let text = String::from_utf8_lossy(slice);

        if text.contains("c2pa") || text.contains("jumb") || text.contains("c2ma") {
            rep.has_c2pa = true;
        }
        for &m in PIXEL_WM_MARKERS {
            if text.contains(m) && seen_wm.insert(m) {
                rep.declares_pixel_watermark = true;
                rep.watermark_markers.push(m.to_string());
            }
        }
        for &m in PROVIDER_LEAK_MARKERS {
            if text.contains(m) && seen_leaks.insert(m) {
                rep.provider_leaks.push(m.to_string());
            }
        }

        // Pull human-readable C2PA claim_generator / softwareAgent hints
        if rep.has_c2pa {
            for kw in [
                "Google",
                "OpenAI",
                "Adobe Firefly",
                "Midjourney",
                "Black Forest Labs",
                "ByteDance",
                "Seedance",
                "Runway",
                "Kling",
                "Veo",
                "Sora",
                "Imagen",
                "Gemini",
                "trainedAlgorithmicMedia",
                "compositeWithTrainedAlgorithmicMedia",
            ] {
                if text.contains(kw) && c2pa_hints.insert(kw) {
                    rep.c2pa_summary.push(kw.to_string());
                }
            }
        }
    }

    rep
}

/// Parse Automatic1111 / Forge / reForge / Fooocus `parameters` string.
pub fn parse_a1111_parameters(raw: &str) -> Option<AiSummary> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    // Check if it looks like A1111 parameters (contains Steps: or Negative prompt:)
    let looks_a1111 = text.contains("Steps:")
        || text.contains("Sampler:")
        || text.contains("CFG scale:")
        || text.contains("Negative prompt:");
    if !looks_a1111 {
        return None;
    }

    let mut ai = AiSummary {
        detected: true,
        source: Some("Automatic1111 / Forge".to_string()),
        ..Default::default()
    };

    // Split off the final settings line (typically starts with `Steps: `)
    let (body, settings_line) = if let Some(idx) = text.rfind("\nSteps:") {
        (&text[..idx], Some(text[idx + 1..].trim()))
    } else if text.starts_with("Steps:") {
        ("", Some(text))
    } else {
        (text, None)
    };

    if let Some(neg_idx) = body.find("Negative prompt:") {
        let pos = body[..neg_idx].trim();
        let neg = body[neg_idx + "Negative prompt:".len()..].trim();
        if !pos.is_empty() {
            ai.prompt = Some(pos.to_string());
        }
        if !neg.is_empty() {
            ai.negative_prompt = Some(neg.to_string());
        }
    } else if !body.trim().is_empty() {
        ai.prompt = Some(body.trim().to_string());
    }

    // Extract inline <lora:name:weight> tags from prompt
    if let Some(ref p) = ai.prompt {
        for cap in lora_regex().captures_iter(p) {
            ai.loras.push(format!("{} ({})", &cap[1], &cap[2]));
        }
    }

    if let Some(line) = settings_line {
        // Parse comma-separated `Key: Value` pairs (respecting quotes)
        let mut cur_key = String::new();
        let mut cur_val = String::new();
        let mut in_quotes = false;
        let mut reading_val = false;

        let flush = |k: &mut String, v: &mut String, ai: &mut AiSummary| {
            let kk = k.trim();
            let vv = v.trim().trim_matches('"');
            if !kk.is_empty() && !vv.is_empty() {
                if kk.eq_ignore_ascii_case("Model") {
                    ai.model = Some(vv.to_string());
                } else {
                    push_param(&mut ai.params, kk, vv);
                }
            }
            k.clear();
            v.clear();
        };

        for ch in line.chars() {
            match ch {
                '"' => {
                    in_quotes = !in_quotes;
                    if reading_val {
                        cur_val.push(ch);
                    }
                }
                ':' if !in_quotes && !reading_val => {
                    reading_val = true;
                }
                ',' if !in_quotes && reading_val => {
                    flush(&mut cur_key, &mut cur_val, &mut ai);
                    reading_val = false;
                }
                _ => {
                    if reading_val {
                        cur_val.push(ch);
                    } else {
                        cur_key.push(ch);
                    }
                }
            }
        }
        flush(&mut cur_key, &mut cur_val, &mut ai);
    }

    Some(ai)
}

/// Walk a ComfyUI execution `prompt` JSON graph (and optional `workflow`) to extract prompts, model, LoRAs, sampler params.
pub fn parse_comfyui(prompt_json: Option<&str>, workflow_json: Option<&str>) -> Option<AiSummary> {
    let p_val = prompt_json.and_then(|s| serde_json::from_str::<Value>(s).ok());
    let w_val = workflow_json.and_then(|s| serde_json::from_str::<Value>(s).ok());
    if p_val.is_none() && w_val.is_none() {
        return None;
    }

    let mut ai = AiSummary {
        detected: true,
        source: Some("ComfyUI".to_string()),
        comfy_prompt_json: p_val.clone(),
        comfy_workflow_json: w_val.clone(),
        ..Default::default()
    };

    if let Some(Value::Object(nodes)) = &p_val {
        let mut pos_ids: Vec<String> = Vec::new();
        let mut neg_ids: Vec<String> = Vec::new();
        let mut text_by_node: BTreeMap<String, String> = BTreeMap::new();

        // Pass 1: collect samplers, loaders, text encoders
        for (id, node) in nodes {
            let class_type = node
                .get("class_type")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let Some(inputs) = node.get("inputs").and_then(|v| v.as_object()) else {
                continue;
            };
            let ct_low = class_type.to_ascii_lowercase();

            // Capture any prompt-like string input (links are JSON arrays, so as_str() safely skips them)
            for key in [
                "text",
                "prompt",
                "positive",
                "negative",
                "text_positive",
                "text_negative",
                "text_g",
                "text_l",
                "clip_l",
                "t5xxl",
                "string",
            ] {
                if let Some(s) = inputs.get(key).and_then(|v| v.as_str()) {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        let entry = text_by_node.entry(id.clone()).or_default();
                        if entry.is_empty() {
                            *entry = trimmed.to_string();
                        } else if !entry.contains(trimmed) {
                            entry.push('\n');
                            entry.push_str(trimmed);
                        }
                    }
                }
            }

            // Sampler / Guider / Flux / Wan / LTX split-node parameters & links
            if ct_low.contains("sampler")
                || ct_low.contains("guider")
                || ct_low.contains("scheduler")
                || ct_low.contains("noise")
                || ct_low.contains("guidance")
            {
                for link_k in ["positive", "conditioning", "guider"] {
                    if let Some(arr) = inputs.get(link_k).and_then(|v| v.as_array()) {
                        if let Some(src_id) = arr.first().and_then(|v| v.as_str()) {
                            pos_ids.push(src_id.to_string());
                        }
                    }
                }
                if let Some(arr) = inputs.get("negative").and_then(|v| v.as_array()) {
                    if let Some(src_id) = arr.first().and_then(|v| v.as_str()) {
                        neg_ids.push(src_id.to_string());
                    }
                }
                for (k, label) in [
                    ("seed", "Seed"),
                    ("noise_seed", "Seed"),
                    ("steps", "Steps"),
                    ("cfg", "CFG"),
                    ("guidance", "Guidance"),
                    ("sampler_name", "Sampler"),
                    ("scheduler", "Scheduler"),
                    ("denoise", "Denoise"),
                ] {
                    if let Some(v) = inputs.get(k) {
                        if let Some(s) = value_to_scalar(v) {
                            push_param(&mut ai.params, label, s);
                        }
                    }
                }
            }

            // Models / Checkpoints / UNets / Diffusion models / GGUF
            for key in [
                "ckpt_name",
                "unet_name",
                "model_name",
                "diffusion_model",
                "gguf_name",
            ] {
                if let Some(m) = inputs.get(key).and_then(|v| v.as_str()) {
                    let clean = m.rsplit(['/', '\\']).next().unwrap_or(m);
                    if ai.model.is_none() {
                        ai.model = Some(clean.to_string());
                    } else {
                        push_param(&mut ai.params, "Model", clean);
                    }
                }
            }

            // Standard LoRA loaders
            for key in ["lora_name", "lora"] {
                if let Some(l) = inputs.get(key).and_then(|v| v.as_str()) {
                    let clean = l
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or(l)
                        .trim_end_matches(".safetensors");
                    let strength = inputs
                        .get("strength_model")
                        .or_else(|| inputs.get("strength"))
                        .and_then(value_to_scalar);
                    let entry = match strength {
                        Some(w) => format!("{clean} ({w})"),
                        None => clean.to_string(),
                    };
                    if !ai.loras.contains(&entry) {
                        ai.loras.push(entry);
                    }
                }
            }

            // Power Lora Loader (rgthree) format: lora_1: { on: true, lora: "foo.safetensors", strength: 0.8 }
            for (k, v) in inputs {
                if k.starts_with("lora_") {
                    if let Some(obj) = v.as_object() {
                        let enabled = obj.get("on").and_then(|b| b.as_bool()).unwrap_or(true);
                        if enabled {
                            if let Some(l) = obj.get("lora").and_then(|s| s.as_str()) {
                                if !l.is_empty() && !l.eq_ignore_ascii_case("None") {
                                    let clean = l
                                        .rsplit(['/', '\\'])
                                        .next()
                                        .unwrap_or(l)
                                        .trim_end_matches(".safetensors");
                                    let strength = obj.get("strength").and_then(value_to_scalar);
                                    let entry = match strength {
                                        Some(w) => format!("{clean} ({w})"),
                                        None => clean.to_string(),
                                    };
                                    if !ai.loras.contains(&entry) {
                                        ai.loras.push(entry);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Latent size / Video frame count / FPS
            if ct_low.contains("latent") || ct_low.contains("videocombine") || ct_low.contains("ltx") {
                if let (Some(w), Some(h)) = (
                    inputs.get("width").and_then(value_to_scalar),
                    inputs.get("height").and_then(value_to_scalar),
                ) {
                    push_param(&mut ai.params, "Latent Size", format!("{w}×{h}"));
                }
                if let Some(fr) = inputs
                    .get("length")
                    .or_else(|| inputs.get("frame_count"))
                    .and_then(value_to_scalar)
                {
                    push_param(&mut ai.params, "Frames", fr);
                }
                if let Some(fps) = inputs.get("frame_rate").and_then(value_to_scalar) {
                    push_param(&mut ai.params, "FPS", fps);
                }
            }
        }

        // Resolve positive & negative prompts following 1-2 hops if conditioning passes through FluxGuidance/etc.
        let resolve_text = |start_ids: &[String]| -> Option<String> {
            let mut visited = std::collections::HashSet::new();
            let mut queue: Vec<String> = start_ids.to_vec();
            let mut found = Vec::new();
            while let Some(nid) = queue.pop() {
                if !visited.insert(nid.clone()) {
                    continue;
                }
                if let Some(txt) = text_by_node.get(&nid) {
                    if !found.contains(txt) {
                        found.push(txt.clone());
                    }
                }
                if let Some(inputs) = nodes
                    .get(&nid)
                    .and_then(|n| n.get("inputs"))
                    .and_then(|v| v.as_object())
                {
                    for link_key in [
                        "guider",
                        "conditioning",
                        "conditioning_1",
                        "conditioning_2",
                        "text",
                        "prompt",
                        "positive",
                        "string",
                    ] {
                        if let Some(arr) = inputs.get(link_key).and_then(|v| v.as_array()) {
                            if let Some(parent_id) = arr.first().and_then(|v| v.as_str()) {
                                queue.push(parent_id.to_string());
                            }
                        }
                    }
                }
            }
            if found.is_empty() {
                None
            } else {
                Some(found.join("\n"))
            }
        };

        ai.prompt = resolve_text(&pos_ids);
        ai.negative_prompt = resolve_text(&neg_ids);

        // Fallback if graph used custom sampler names
        if ai.prompt.is_none() && !text_by_node.is_empty() {
            // Pick the longest descriptive text node as prompt
            let mut texts: Vec<(&String, &String)> = text_by_node.iter().collect();
            texts.sort_by_key(|b| std::cmp::Reverse(b.1.len()));
            if let Some((_, longest)) = texts.first() {
                ai.prompt = Some((*longest).clone());
            }
        }
    } else if let Some(nodes) = w_val
        .as_ref()
        .and_then(|w| w.get("nodes"))
        .and_then(|v| v.as_array())
    {
        // Workflow-only fallback (when PNG has `workflow` JSON without `prompt` graph)
        let mut texts: Vec<String> = Vec::new();
        for node in nodes {
            let ntype = node
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let Some(widgets) = node.get("widgets_values").and_then(|v| v.as_array()) else {
                continue;
            };
            if ntype.contains("cliptextencode") || ntype.contains("prompt") {
                for w in widgets {
                    if let Some(s) = w.as_str() {
                        let t = s.trim();
                        if !t.is_empty() && !texts.contains(&t.to_string()) {
                            texts.push(t.to_string());
                        }
                    }
                }
            } else if ntype.contains("checkpoint") || ntype.contains("unet") {
                if let Some(m) = widgets.first().and_then(|v| v.as_str()) {
                    let clean = m.rsplit(['/', '\\']).next().unwrap_or(m);
                    if ai.model.is_none() && !clean.is_empty() {
                        ai.model = Some(clean.to_string());
                    }
                }
            }
        }
        if !texts.is_empty() {
            texts.sort_by_key(|s| std::cmp::Reverse(s.len()));
            ai.prompt = Some(texts.remove(0));
            if !texts.is_empty() {
                ai.negative_prompt = Some(texts.remove(0));
            }
        }
    }

    Some(ai)
}

fn value_to_scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Extract structured AI summary from Vividia / GIS Studio / IPTC 2025.1 XMP.
pub fn parse_xmp_ai(xmp: &ParsedXmp) -> Option<AiSummary> {
    let tool = xmp.creator_tool.as_deref().unwrap_or("");
    let doc_id = xmp.document_id.as_deref().unwrap_or("");
    let is_vividia = tool.eq_ignore_ascii_case("Vividia") || doc_id.starts_with("vividia:");
    let is_gis = tool.eq_ignore_ascii_case("GIS Studio")
        || doc_id.starts_with("gis-studio:")
        || doc_id.starts_with("gis:");

    let has_ai_fields = is_vividia
        || is_gis
        || xmp.ai_system_used.is_some()
        || xmp.ai_prompt_info.is_some()
        || xmp
            .digital_source_type
            .as_deref()
            .map(|s| s.contains("Algorithmic") || s.contains("algorithmic"))
            .unwrap_or(false)
        || !xmp.custom_params.is_empty();

    if !has_ai_fields {
        return None;
    }

    let source = if is_vividia {
        "Vividia"
    } else if is_gis {
        "GIS Studio"
    } else if !tool.is_empty() {
        tool
    } else {
        "IPTC / XMP AI"
    };

    let mut ai = AiSummary {
        detected: true,
        source: Some(source.to_string()),
        model: xmp.ai_system_used.clone(),
        model_version: xmp.ai_system_version_used.clone(),
        digital_source_type: xmp.digital_source_type.as_ref().map(|s| {
            s.rsplit('/').next().unwrap_or(s).to_string()
        }),
        document_id: xmp.document_id.clone(),
        ..Default::default()
    };

    if let Some(ref pi) = xmp.ai_prompt_info {
        if let Some(neg_idx) = pi.find("Negative prompt:") {
            let pos = pi[..neg_idx].trim();
            let neg = pi[neg_idx + "Negative prompt:".len()..].trim();
            if !pos.is_empty() {
                ai.prompt = Some(pos.to_string());
            }
            if !neg.is_empty() {
                ai.negative_prompt = Some(neg.to_string());
            }
        } else if !pi.trim().is_empty() {
            ai.prompt = Some(pi.trim().to_string());
        }
    }

    if let Some(ref dt) = xmp.create_date {
        push_param(&mut ai.params, "Created", dt);
    }

    for (k, v) in &xmp.custom_params {
        if k.eq_ignore_ascii_case("LoRA") {
            for item in v.split(',') {
                let t = item.trim();
                if !t.is_empty() {
                    ai.loras.push(t.to_string());
                }
            }
        } else {
            push_param(&mut ai.params, k, v);
        }
    }

    Some(ai)
}

/// Try to parse SwarmUI, InvokeAI, NovelAI, or ComfyUI from raw text maps (PNG chunks, EXIF, FFprobe tags).
pub fn parse_all_ai_sources(
    xmp: Option<&ParsedXmp>,
    text_map: &BTreeMap<String, String>,
    exif_map: &BTreeMap<String, String>,
    ffprobe_tags: &BTreeMap<String, String>,
    provenance: &ProvenanceReport,
) -> AiSummary {
    // 1. Vividia / GIS Studio / IPTC 2025.1 XMP (highest priority for Petr's studio outputs!)
    if let Some(x) = xmp {
        if let Some(ai) = parse_xmp_ai(x) {
            return ai;
        }
    }

    // 2. ComfyUI in PNG chunks (`prompt`, `workflow`)
    let comfy_p = text_map.get("prompt").map(|s| s.as_str());
    let comfy_w = text_map.get("workflow").map(|s| s.as_str());
    if comfy_p.is_some() || comfy_w.is_some() {
        if let Some(ai) = parse_comfyui(comfy_p, comfy_w) {
            return ai;
        }
    }

    // 3. ComfyUI in WebP/JPEG EXIF (`Make: prompt:{...}`, `ImageDescription: workflow:{...}`)
    let mut exif_comfy_p: Option<String> = None;
    let mut exif_comfy_w: Option<String> = None;
    for val in exif_map.values() {
        let t = val.trim();
        if let Some(rest) = t.strip_prefix("prompt:") {
            exif_comfy_p = Some(rest.trim().to_string());
        } else if let Some(rest) = t.strip_prefix("workflow:") {
            exif_comfy_w = Some(rest.trim().to_string());
        }
    }
    if exif_comfy_p.is_some() || exif_comfy_w.is_some() {
        if let Some(ai) = parse_comfyui(exif_comfy_p.as_deref(), exif_comfy_w.as_deref()) {
            return ai;
        }
    }

    // 4. ComfyUI in Video / Audio FFprobe container tags (`comment` / `description` JSON containing `prompt` / `workflow`)
    for tag_key in ["comment", "description", "prompt", "workflow"] {
        if let Some(val) = ffprobe_tags.get(tag_key) {
            let trimmed = val.trim();
            if trimmed.starts_with('{') {
                if let Ok(json) = serde_json::from_str::<Value>(trimmed) {
                    let p_str = json.get("prompt").map(|v| v.to_string());
                    let w_str = json.get("workflow").map(|v| v.to_string());
                    if p_str.is_some() || w_str.is_some() {
                        if let Some(ai) = parse_comfyui(p_str.as_deref(), w_str.as_deref()) {
                            return ai;
                        }
                    } else if tag_key == "prompt" {
                        if let Some(ai) = parse_comfyui(Some(trimmed), None) {
                            return ai;
                        }
                    }
                }
            }
        }
    }

    // 5. SwarmUI (`sui_image_params` inside `parameters`)
    for cand in text_map
        .get("parameters")
        .into_iter()
        .chain(exif_map.get("UserComment"))
    {
        let t = cand.trim();
        if t.starts_with('{') && t.contains("sui_image_params") {
            if let Ok(json) = serde_json::from_str::<Value>(t) {
                if let Some(p) = json.get("sui_image_params").and_then(|v| v.as_object()) {
                    let mut ai = AiSummary {
                        detected: true,
                        source: Some("SwarmUI".to_string()),
                        prompt: p.get("prompt").and_then(|v| v.as_str()).map(String::from),
                        negative_prompt: p
                            .get("negativeprompt")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(String::from),
                        model: p.get("model").and_then(|v| v.as_str()).map(String::from),
                        ..Default::default()
                    };
                    for (k, v) in p {
                        if matches!(k.as_str(), "prompt" | "negativeprompt" | "model") {
                            continue;
                        }
                        if let Some(s) = value_to_scalar(v) {
                            push_param(&mut ai.params, k, s);
                        }
                    }
                    return ai;
                }
            }
        }
    }

    // 6. Automatic1111 / Forge / Fooocus (`parameters`, EXIF `UserComment`, `Comment`)
    for cand in text_map
        .get("parameters")
        .into_iter()
        .chain(exif_map.get("UserComment"))
        .chain(text_map.get("Comment"))
    {
        if let Some(ai) = parse_a1111_parameters(cand) {
            return ai;
        }
    }

    // 7. InvokeAI (`invokeai_metadata` or `sd-metadata`)
    if let Some(raw) = text_map
        .get("invokeai_metadata")
        .or_else(|| text_map.get("sd-metadata"))
    {
        if let Ok(json) = serde_json::from_str::<Value>(raw) {
            let mut ai = AiSummary {
                detected: true,
                source: Some("InvokeAI".to_string()),
                prompt: json
                    .get("positive_prompt")
                    .or_else(|| json.get("prompt"))
                    .and_then(|v| v.as_str())
                    .map(String::from),
                negative_prompt: json
                    .get("negative_prompt")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from),
                model: json
                    .get("model")
                    .and_then(|m| m.get("name").or(Some(m)))
                    .and_then(|v| v.as_str())
                    .map(String::from),
                ..Default::default()
            };
            for k in ["seed", "steps", "cfg_scale", "scheduler", "width", "height"] {
                if let Some(v) = json.get(k).and_then(value_to_scalar) {
                    push_param(&mut ai.params, k, v);
                }
            }
            return ai;
        }
    }

    // 8. NovelAI (`Software: NovelAI` + `Comment` JSON + `Description`)
    if text_map
        .get("Software")
        .map(|s| s.eq_ignore_ascii_case("NovelAI"))
        .unwrap_or(false)
    {
        let mut ai = AiSummary {
            detected: true,
            source: Some("NovelAI".to_string()),
            prompt: text_map.get("Description").cloned(),
            model: text_map.get("Source").cloned(),
            ..Default::default()
        };
        if let Some(c) = text_map.get("Comment") {
            if let Ok(json) = serde_json::from_str::<Value>(c) {
                if ai.prompt.is_none() {
                    ai.prompt = json.get("prompt").and_then(|v| v.as_str()).map(String::from);
                }
                ai.negative_prompt = json.get("uc").and_then(|v| v.as_str()).map(String::from);
                for k in ["steps", "sampler", "seed", "scale", "strength", "noise"] {
                    if let Some(v) = json.get(k).and_then(value_to_scalar) {
                        push_param(&mut ai.params, k, v);
                    }
                }
            }
        }
        return ai;
    }

    // 9. Midjourney (`Description` + `Author` or `Job ID` in PNG chunks)
    if let Some(desc) = text_map.get("Description") {
        if desc.contains("Job ID:") || text_map.contains_key("Creation Time") {
            return AiSummary {
                detected: true,
                source: Some("Midjourney / Web AI".to_string()),
                prompt: Some(desc.clone()),
                ..Default::default()
            };
        }
    }

    // 10. C2PA Content Credentials detected even without explicit prompt
    if provenance.has_c2pa || provenance.declares_pixel_watermark {
        let mut ai = AiSummary {
            detected: true,
            source: Some(if provenance.declares_pixel_watermark {
                "C2PA + Watermark".to_string()
            } else {
                "C2PA".to_string()
            }),
            ..Default::default()
        };
        if !provenance.c2pa_summary.is_empty() {
            push_param(
                &mut ai.params,
                "C2PA Signals",
                provenance.c2pa_summary.join(", "),
            );
        }
        return ai;
    }

    // 11. Generic embedded prompt/description in PNG text, EXIF, XMP dc:description, or FFprobe comment
    let generic_prompt = text_map
        .get("prompt")
        .or_else(|| text_map.get("Description"))
        .or_else(|| text_map.get("Comment"))
        .or_else(|| exif_map.get("UserComment"))
        .or_else(|| exif_map.get("ImageDescription"))
        .or_else(|| {
            xmp.and_then(|x| {
                x.properties
                    .get("dc:description")
                    .and_then(|v| v.first())
            })
        })
        .or_else(|| ffprobe_tags.get("comment"))
        .or_else(|| ffprobe_tags.get("description"));

    if let Some(gp) = generic_prompt {
        if !gp.trim().is_empty() {
            return AiSummary {
                detected: false,
                source: Some("Embedded Metadata".to_string()),
                prompt: Some(gp.trim().to_string()),
                ..Default::default()
            };
        }
    }

    AiSummary::default()
}
