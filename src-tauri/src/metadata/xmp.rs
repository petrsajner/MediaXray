use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Structured view of XMP properties, including full Vividia / GIS Studio / IPTC 2025.1 support.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedXmp {
    pub raw_xml: String,
    pub properties: BTreeMap<String, Vec<String>>,
    pub creator_tool: Option<String>,
    pub create_date: Option<String>,
    pub document_id: Option<String>,
    pub digital_source_type: Option<String>,
    pub ai_system_used: Option<String>,
    pub ai_system_version_used: Option<String>,
    pub ai_prompt_info: Option<String>,
    pub custom_params: Vec<(String, String)>,
}

fn clean_tag(raw: &str) -> String {
    raw.trim().to_string()
}

fn push_prop(map: &mut BTreeMap<String, Vec<String>>, key: String, val: String) {
    let trimmed = val.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    let entry = map.entry(key).or_default();
    if !entry.contains(&trimmed) {
        entry.push(trimmed);
    }
}

pub fn parse_xmp_xml(xml: &str) -> ParsedXmp {
    let mut parsed = ParsedXmp {
        raw_xml: xml.to_string(),
        ..Default::default()
    };

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut stack: Vec<String> = Vec::new();
    let mut text_buf = String::new();
    let mut current_prop: Option<String> = None;
    let mut in_li = false;
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                // Collect attributes on rdf:Description or other elements (skip xmlns/rdf:about)
                for attr in e.attributes().flatten() {
                    let k = String::from_utf8_lossy(attr.key.as_ref()).to_string();
                    if k.starts_with("xmlns") || k == "rdf:about" || k == "xml:lang" {
                        continue;
                    }
                    if let Ok(v) = attr.unescape_value() {
                        push_prop(&mut parsed.properties, k, v.to_string());
                    }
                }
                if name == "rdf:li" {
                    in_li = true;
                    text_buf.clear();
                } else if !matches!(
                    name.as_str(),
                    "x:xmpmeta" | "rdf:RDF" | "rdf:Description" | "rdf:Seq" | "rdf:Bag" | "rdf:Alt"
                ) {
                    current_prop = Some(clean_tag(&name));
                    text_buf.clear();
                }
                stack.push(name);
            }
            Ok(Event::Empty(ref e)) => {
                for attr in e.attributes().flatten() {
                    let k = String::from_utf8_lossy(attr.key.as_ref()).to_string();
                    if k.starts_with("xmlns") || k == "rdf:about" || k == "xml:lang" {
                        continue;
                    }
                    if let Ok(v) = attr.unescape_value() {
                        push_prop(&mut parsed.properties, k, v.to_string());
                    }
                }
            }
            Ok(Event::Text(ref e)) => {
                if let Ok(t) = e.unescape() {
                    text_buf.push_str(&t);
                }
            }
            Ok(Event::CData(ref e)) => {
                text_buf.push_str(&String::from_utf8_lossy(e.as_ref()));
            }
            Ok(Event::End(ref e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if name == "rdf:li" {
                    if let Some(ref prop) = current_prop {
                        push_prop(&mut parsed.properties, prop.clone(), text_buf.clone());
                    }
                    in_li = false;
                    text_buf.clear();
                } else if current_prop.as_deref() == Some(name.as_str()) {
                    if !in_li && !text_buf.trim().is_empty() {
                        push_prop(&mut parsed.properties, name.clone(), text_buf.clone());
                    }
                    current_prop = None;
                    text_buf.clear();
                }
                stack.pop();
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    let first_of = |keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(vals) = parsed.properties.get(*k) {
                if let Some(v) = vals.first() {
                    return Some(v.clone());
                }
            }
        }
        None
    };

    parsed.creator_tool = first_of(&["xmp:CreatorTool", "CreatorTool"]);
    parsed.create_date = first_of(&["xmp:CreateDate", "CreateDate", "exif:DateTimeOriginal"]);
    parsed.document_id = first_of(&["xmpMM:DocumentID", "DocumentID"]);
    parsed.digital_source_type = first_of(&[
        "Iptc4xmpExt:DigitalSourceType",
        "iptcExt:DigitalSourceType",
        "DigitalSourceType",
    ]);
    parsed.ai_system_used = first_of(&[
        "Iptc4xmpExt:AISystemUsed",
        "iptcExt:AISystemUsed",
        "AISystemUsed",
    ]);
    parsed.ai_system_version_used = first_of(&[
        "Iptc4xmpExt:AISystemVersionUsed",
        "iptcExt:AISystemVersionUsed",
        "AISystemVersionUsed",
    ]);
    parsed.ai_prompt_info = first_of(&[
        "Iptc4xmpExt:AIPromptInformation",
        "iptcExt:AIPromptInformation",
        "AIPromptInformation",
    ]);

    // Extract Vividia (`vividia:*`) and GIS Studio (`gis:*` / `gis-studio:*`) parameters
    for (k, vals) in &parsed.properties {
        if let Some(local) = k
            .strip_prefix("vividia:")
            .or_else(|| k.strip_prefix("gis:"))
            .or_else(|| k.strip_prefix("gisStudio:"))
        {
            parsed
                .custom_params
                .push((local.to_string(), vals.join(", ")));
        }
    }

    parsed
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{0000}'..='\u{0008}' | '\u{000B}' | '\u{000C}' | '\u{000E}'..='\u{001F}' => {}
            _ => out.push(ch),
        }
    }
    out
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditableMetadata {
    pub creator_tool: Option<String>,
    pub ai_system: Option<String>,
    pub ai_version: Option<String>,
    pub prompt: Option<String>,
    pub negative_prompt: Option<String>,
    pub digital_source_type: Option<String>,
    pub description: Option<String>,
    pub author: Option<String>,
    pub custom_fields: Vec<(String, String)>,
}

/// Build a standards-compliant IPTC 2025.1 + Adobe XMP packet (compatible with Vividia, GIS Studio, Lightroom, Bridge, ExifTool).
pub fn build_xmp_packet(meta: &EditableMetadata) -> String {
    let mut lines = Vec::new();
    let push_tag = |lines: &mut Vec<String>, tag: &str, val: &Option<String>| {
        if let Some(v) = val {
            let t = v.trim();
            if !t.is_empty() {
                lines.push(format!("   <{tag}>{}</{tag}>", escape_xml(t)));
            }
        }
    };

    push_tag(&mut lines, "xmp:CreatorTool", &meta.creator_tool);
    if let Some(dst) = &meta.digital_source_type {
        let t = dst.trim();
        if !t.is_empty() {
            let full = if t.starts_with("http://") || t.starts_with("https://") {
                t.to_string()
            } else {
                format!("http://cv.iptc.org/newscodes/digitalsourcetype/{t}")
            };
            lines.push(format!(
                "   <Iptc4xmpExt:DigitalSourceType>{}</Iptc4xmpExt:DigitalSourceType>",
                escape_xml(&full)
            ));
        }
    }
    push_tag(&mut lines, "Iptc4xmpExt:AISystemUsed", &meta.ai_system);
    push_tag(
        &mut lines,
        "Iptc4xmpExt:AISystemVersionUsed",
        &meta.ai_version,
    );

    let prompt_combined = match (
        meta.prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        meta.negative_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(p), Some(n)) => Some(format!("{p}\nNegative prompt: {n}")),
        (Some(p), None) => Some(p.to_string()),
        (None, Some(n)) => Some(format!("Negative prompt: {n}")),
        (None, None) => None,
    };
    push_tag(
        &mut lines,
        "Iptc4xmpExt:AIPromptInformation",
        &prompt_combined,
    );

    if let Some(desc) = &meta.description {
        let t = desc.trim();
        if !t.is_empty() {
            lines.push("   <dc:description>".to_string());
            lines.push("    <rdf:Alt>".to_string());
            lines.push(format!(
                "     <rdf:li xml:lang=\"x-default\">{}</rdf:li>",
                escape_xml(t)
            ));
            lines.push("    </rdf:Alt>".to_string());
            lines.push("   </dc:description>".to_string());
        }
    }
    if let Some(author) = &meta.author {
        let t = author.trim();
        if !t.is_empty() {
            lines.push("   <dc:creator>".to_string());
            lines.push("    <rdf:Seq>".to_string());
            lines.push(format!("     <rdf:li>{}</rdf:li>", escape_xml(t)));
            lines.push("    </rdf:Seq>".to_string());
            lines.push("   </dc:creator>".to_string());
        }
    }

    for (k, v) in &meta.custom_fields {
        let key: String = k
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let val = v.trim();
        if !key.is_empty() && !val.is_empty() && !key.starts_with(|c: char| c.is_ascii_digit()) {
            lines.push(format!("   <vividia:{key}>{}</vividia:{key}>", escape_xml(val)));
        }
    }

    format!(
        "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n\
    xmlns:xmpMM=\"http://ns.adobe.com/xap/1.0/mm/\"\n\
    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n\
    xmlns:Iptc4xmpExt=\"http://iptc.org/std/Iptc4xmpExt/2008-02-29/\"\n\
    xmlns:vividia=\"urn:vividia:xmp:1.0/\">\n\
{}\n\
  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>",
        lines.join("\n")
    )
}
